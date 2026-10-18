//! Formatação durante a fala: em ditados longos transcritos em trechos, cada trecho já
//! passa pelo modelo de linguagem enquanto o usuário continua falando. Ao soltar a tecla
//! só falta formatar o último trecho, em vez do ditado inteiro.
//!
//! Os trechos se juntam em grupos (≥ 20 palavras, terminando em fim de frase), formatados
//! assim que ficam prontos. Se o trecho seguinte começar com uma autocorreção ("não, quer
//! dizer…", "na verdade…"), o resultado é descartado e o grupo é refeito junto com ele.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;

use crate::context::AppContext;
use crate::settings::Settings;

pub struct LiveFormatter {
    worker: Option<JoinHandle<Option<Done>>>,
    abandoned: Arc<AtomicBool>,
}

struct Done {
    /// Transcrição de todos os trechos, na ordem.
    raw: String,
    text: String,
    groups: usize,
    finished_at: Instant,
}

impl LiveFormatter {
    /// `segments` recebe o texto de cada trecho transcrito; o canal fecha no fim da fala.
    pub fn start(settings: Settings, ctx: Receiver<AppContext>, segments: Receiver<String>) -> Option<Self> {
        let abandoned = Arc::new(AtomicBool::new(false));
        let flag = abandoned.clone();
        let worker = std::thread::Builder::new()
            .name("live-format".into())
            .spawn(move || run(&settings, ctx, segments, &flag))
            .ok()?;
        Some(Self { worker: Some(worker), abandoned })
    }

    /// Texto formatado, se cobrir exatamente a transcrição `raw` do streaming.
    /// `None` quando algo falhou: o motor formata o ditado inteiro como sempre.
    pub fn finish(mut self, raw: &str) -> Option<String> {
        let done = self.worker.take()?.join().ok()??;
        if normalize(&done.raw) != normalize(raw) {
            log::warn!("formatação durante a fala descartada: trechos não batem com a transcrição");
            return None;
        }
        log::info!(
            "formatação durante a fala: {} grupo(s); pronta havia {} ms",
            done.groups,
            done.finished_at.elapsed().as_millis()
        );
        Some(done.text)
    }
}

impl Drop for LiveFormatter {
    fn drop(&mut self) {
        // Gravação cancelada ou streaming falhou: não formata o que ainda falta.
        self.abandoned.store(true, Ordering::SeqCst);
    }
}

fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Um grupo só é formatado sozinho com pelo menos isso de palavras: trechos curtos sem
/// contexto saem picotados (frases quebradas, pontos no meio de uma ideia).
const MIN_GROUP_WORDS: usize = 20;

fn is_list_item(line: &str) -> bool {
    let l = line.trim_start();
    l.starts_with("- ")
        || l.starts_with("• ")
        || l.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn ends_sentence(text: &str) -> bool {
    text.trim_end().ends_with(['.', '!', '?', '…'])
}

/// A saída cobre o grupo sem repetir nem perder trechos?
fn plausible(raw: &str, out: &str) -> bool {
    let (r, o) = (raw.split_whitespace().count(), out.split_whitespace().count());
    o <= r + r / 3 + 3 && (r < 6 || o * 2 >= r)
}

fn run(settings: &Settings, ctx: Receiver<AppContext>, segments: Receiver<String>, abandoned: &AtomicBool) -> Option<Done> {
    let mut ctx_value: Option<AppContext> = None;
    let mut get_ctx = || -> AppContext {
        ctx_value.get_or_insert_with(|| ctx.recv_timeout(Duration::from_secs(3)).unwrap_or_default()).clone()
    };
    let mut raws: Vec<String> = Vec::new();
    let mut formatted: Vec<String> = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    let format = |group: &[String], first: bool, ctx: AppContext| -> Option<String> {
        if abandoned.load(Ordering::SeqCst) {
            return None;
        }
        let raw = group.join(" ");
        // Só o primeiro grupo encosta no texto que já estava no campo; os seguintes são
        // formatados como frases novas. (Passar o ditado anterior como contexto faz modelos
        // pequenos repeti-lo na resposta.) O acabamento final acerta as maiúsculas no todo.
        let ctx = if first { AppContext { after: String::new(), ..ctx } } else { AppContext { app: ctx.app, title: ctx.title, ..Default::default() } };
        let style = settings.style_for(&ctx.app, &ctx.title);
        let t0 = Instant::now();
        let out = crate::engine::format_dictation(settings, &ctx, style, &raw, None).ok()?;
        log::info!("grupo de {} palavras formatado em {} ms", raw.split_whitespace().count(), t0.elapsed().as_millis());
        if !plausible(&raw, &out) {
            log::warn!("grupo formatado com tamanho estranho; formatando o ditado inteiro no fim");
            return None;
        }
        Some(out)
    };
    // O grupo pendente é formatado assim que fica pronto, enquanto o usuário ainda fala.
    // Se o trecho seguinte corrigir algo dele, o resultado é descartado e o grupo cresce.
    let eligible = |pending: &[String]| {
        pending.iter().map(|t| t.split_whitespace().count()).sum::<usize>() >= MIN_GROUP_WORDS
            && pending.last().is_some_and(|t| ends_sentence(t))
    };
    let mut speculative: Option<String> = None;
    for text in segments.iter() {
        if let Some(out) = speculative.take() {
            if crate::textfix::starts_with_correction(&text) {
                log::info!("o trecho novo corrige o anterior; os dois serão formatados juntos");
            } else {
                formatted.push(out);
                pending.clear();
            }
        }
        raws.push(text.clone());
        pending.push(text);
        if eligible(&pending) {
            speculative = Some(format(&pending, formatted.is_empty(), get_ctx())?);
        }
    }
    if !pending.is_empty() {
        let out = match speculative.take() {
            Some(out) => out,
            None => format(&pending, formatted.is_empty(), get_ctx())?,
        };
        formatted.push(out);
    }
    let groups = formatted.len();
    let mut text = String::new();
    for part in formatted {
        if !text.is_empty() {
            // Listas continuam em linha nova; texto corrido, na mesma linha.
            let prev_list = text.lines().last().is_some_and(is_list_item);
            let next_list = part.contains('\n') && part.lines().next().is_some_and(is_list_item);
            text.push_str(if text.ends_with(':') || prev_list || next_list { "\n" } else { " " });
        }
        text.push_str(&part);
    }
    Some(Done { raw: raws.join(" "), text, groups, finished_at: Instant::now() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plausible_sizes() {
        let raw = "eu estou testando agora o gemma para transcrever o texto e corrigir ver se fica bom";
        assert!(plausible(raw, "Eu estou testando agora o Gemma para transcrever o texto e corrigir, ver se fica bom."));
        // Repetiu o ditado anterior junto.
        assert!(!plausible("e corrigir ver se fica bom", "Estou testando agora o Gemma 4 E2B. E corrigir, ver se fica bom. Ele é leve."));
        assert!(!plausible(raw, "Eu estou testando."));
        assert!(plausible("amanhã não quer dizer sexta", "Sexta."));
    }
}
