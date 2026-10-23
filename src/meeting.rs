//! Transcrição de reuniões: grava o microfone ("Você") e o som do PC ("Participantes")
//! separados, transcreve em trechos durante a reunião e gera um resumo no final.
//! Funciona com qualquer app de chamada, sem bot entrando na reunião.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use crossbeam_channel::{Sender, unbounded};
use parking_lot::Mutex;

use crate::audio::{self, TARGET_RATE};
use crate::overlay::Overlay;
use crate::providers::{self, AsrInput};
use crate::settings::{LlmProvider, data_dir};

const RATE: usize = TARGET_RATE as usize;
/// Trechos têm entre 12 e 30 s, cortados numa pausa da fala.
const MIN_CHUNK: usize = 12 * RATE;
const MAX_CHUNK: usize = 30 * RATE;
const FRAME: usize = RATE / 10;
const SILENCE_RMS: f32 = 0.01;
/// Transcrições maiores que isto são resumidas em partes (o modelo local usa contexto de 8k tokens).
const SUMMARY_PART_CHARS: usize = 12_000;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Who {
    Me,
    Others,
}

impl Who {
    pub fn label(self) -> &'static str {
        match self {
            Who::Me => "Você",
            Who::Others => "Participantes",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Line {
    /// Segundos desde o início da reunião.
    pub at: u64,
    pub who: Who,
    pub text: String,
}

#[derive(Default)]
pub struct Live {
    pub started: Option<DateTime<Local>>,
    pub recording: bool,
    /// Etapa após parar ("Transcrevendo o final…", "Gerando resumo…").
    pub busy: Option<String>,
    pub lines: Vec<Line>,
    pub error: Option<String>,
    pub saved: Option<PathBuf>,
    stop: Arc<AtomicBool>,
}

impl Live {
    pub fn active(&self) -> bool {
        self.recording || self.busy.is_some()
    }
}

pub type Session = Arc<Mutex<Live>>;

pub fn dir() -> PathBuf {
    data_dir().join("meetings")
}

pub fn start(session: &Session, overlay: Overlay, repaint: eframe::egui::Context) {
    let stop = Arc::new(AtomicBool::new(false));
    let started = Local::now();
    {
        let mut l = session.lock();
        if l.active() {
            return;
        }
        *l = Live { started: Some(started), recording: true, stop: stop.clone(), ..Default::default() };
    }
    overlay.notice("Gravando reunião");
    let path = dir().join(format!("{}.md", started.format("%Y-%m-%d %Hh%M")));
    let (tx, rx) = unbounded::<(Who, usize, Vec<f32>)>();

    // Captura: os streams do cpal não são Send, então vivem nesta thread.
    let s = session.clone();
    let r = repaint.clone();
    std::thread::Builder::new()
        .name("meeting-capture".into())
        .spawn(move || {
            if let Err(e) = capture(&stop, &tx) {
                log::error!("reunião: {e:#}");
                let mut l = s.lock();
                l.error = Some(format!("{e:#}"));
                l.recording = false;
                r.request_repaint();
            }
        })
        .expect("thread de captura da reunião");

    let s = session.clone();
    std::thread::Builder::new()
        .name("meeting-asr".into())
        .spawn(move || {
            for (who, start, samples) in rx {
                transcribe_chunk(&s, who, start, &samples);
                let _ = save(&path, &s.lock(), None);
                repaint.request_repaint();
            }
            finish(&s, &path, &overlay);
            repaint.request_repaint();
        })
        .expect("thread de transcrição da reunião");
}

pub fn stop(session: &Session) {
    let mut l = session.lock();
    if l.recording {
        l.stop.store(true, Ordering::SeqCst);
        l.recording = false;
        l.busy = Some("Transcrevendo o final…".into());
    }
}

fn capture(stop: &AtomicBool, tx: &Sender<(Who, usize, Vec<f32>)>) -> anyhow::Result<()> {
    let mic_name = crate::settings::global().read().microphone.clone();
    let (_mic, mut mic) = audio::open_capture(false, mic_name.as_deref())?;
    let (_pc, mut pc) = audio::open_capture(true, None)?;
    let mut sources = [(Who::Me, Chunker::default()), (Who::Others, Chunker::default())];
    let t0 = Instant::now();
    loop {
        let stopping = stop.load(Ordering::SeqCst);
        let expected = (t0.elapsed().as_secs_f64() * RATE as f64) as usize;
        for ((who, chunker), drain) in sources.iter_mut().zip([&mut mic, &mut pc]) {
            let mut new = drain.read();
            // O Windows não entrega nada quando nenhum som toca: completa com silêncio
            // para manter os horários alinhados e permitir cortar o trecho.
            let behind = expected.saturating_sub(chunker.total + new.len());
            if behind > RATE / 2 {
                new.resize(new.len() + behind, 0.0);
            }
            let mut out = chunker.push(&new);
            if stopping {
                out.extend(chunker.flush());
            }
            for (start, chunk) in out {
                if has_speech(&chunk) {
                    let _ = tx.send((*who, start, chunk));
                }
            }
        }
        if stopping {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn transcribe_chunk(session: &Session, who: Who, start: usize, samples: &[f32]) {
    let settings = crate::settings::global().read().clone();
    let wav = audio::Recording { samples: samples.to_vec(), duration_ms: 0, peak: 0.0 }.to_wav();
    let language = (settings.language != "auto").then_some(settings.language.as_str());
    let hint = settings.dictionary.join(", ");
    match providers::transcribe(&settings, &AsrInput { wav: &wav, language, prompt: &hint }) {
        Ok(text) if !text.trim().is_empty() => {
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let line = Line { at: (start / RATE) as u64, who, text };
            add_line(&mut session.lock().lines, line);
        }
        Ok(_) => {}
        Err(e) => {
            log::warn!("reunião: falha ao transcrever trecho: {e:#}");
            session.lock().error = Some(format!("Um trecho não foi transcrito: {e:#}"));
        }
    }
}

/// Insere na ordem do horário, descartando o eco: sem fone, o microfone também capta
/// as outras pessoas, e o mesmo texto chegaria duas vezes.
fn add_line(lines: &mut Vec<Line>, line: Line) {
    let near = |l: &Line| l.who != line.who && l.at.abs_diff(line.at) <= 45 && is_echo(&l.text, &line.text);
    if line.who == Who::Me && lines.iter().any(near) {
        return;
    }
    if line.who == Who::Others {
        lines.retain(|l| !near(l));
    }
    let pos = lines.partition_point(|l| l.at <= line.at);
    lines.insert(pos, line);
}

fn words(s: &str) -> std::collections::HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3).map(str::to_lowercase).collect()
}

fn is_echo(a: &str, b: &str) -> bool {
    let (a, b) = (words(a), words(b));
    let small = a.len().min(b.len());
    small >= 3 && a.intersection(&b).count() * 10 >= small * 6
}

fn finish(session: &Session, path: &PathBuf, overlay: &Overlay) {
    let settings = crate::settings::global().read().clone();
    let transcript = transcript(&session.lock().lines);
    let mut summary = None;
    if !transcript.is_empty() && settings.llm_provider != LlmProvider::None {
        session.lock().busy = Some("Gerando resumo…".into());
        summary = Some(summarize(&settings, &transcript).unwrap_or_else(|e| {
            log::warn!("reunião: resumo falhou: {e:#}");
            format!("_Não foi possível gerar o resumo: {e:#}_")
        }));
    }
    let mut l = session.lock();
    l.busy = None;
    if l.lines.is_empty() {
        l.error.get_or_insert_with(|| "Nenhuma fala foi detectada na reunião.".into());
        return;
    }
    match save(path, &l, summary.as_deref()) {
        Ok(()) => {
            l.saved = Some(path.clone());
            overlay.notice("Reunião salva");
        }
        Err(e) => l.error = Some(format!("não foi possível salvar a reunião: {e:#}")),
    }
}

fn stamp(at: u64) -> String {
    format!("{:02}:{:02}", at / 60, at % 60)
}

fn transcript(lines: &[Line]) -> String {
    lines.iter().map(|l| format!("[{}] {}: {}\n", stamp(l.at), l.who.label(), l.text)).collect()
}

fn summarize(settings: &crate::settings::Settings, transcript: &str) -> anyhow::Result<String> {
    const SYSTEM: &str = "Você recebe a transcrição de uma reunião. \"Você\" é o usuário; \"Participantes\" são as demais pessoas. \
Escreva em Markdown, no idioma da transcrição, com as seções \"## Resumo\" (3 a 6 frases), \"## Decisões\" e \
\"## Próximos passos\" (listas; cite o responsável quando for mencionado). Omita seções vazias. \
Use só o que está na transcrição, sem inventar.";
    const NOTES: &str = "Você recebe uma parte da transcrição de uma reunião. Liste em tópicos curtos os assuntos, \
decisões, tarefas e responsáveis citados. Use só o que está no texto, sem inventar.";
    let mut parts = vec![String::new()];
    for line in transcript.lines() {
        let last = parts.last_mut().unwrap();
        if !last.is_empty() && last.len() + line.len() > SUMMARY_PART_CHARS {
            parts.push(String::new());
        }
        let last = parts.last_mut().unwrap();
        last.push_str(line);
        last.push('\n');
    }
    let input = if parts.len() == 1 {
        parts.remove(0)
    } else {
        let notes: anyhow::Result<Vec<String>> = parts.iter().map(|p| providers::complete(settings, NOTES, p)).collect();
        notes?.join("\n\n")
    };
    Ok(providers::complete(settings, SYSTEM, &input)?.trim().to_string())
}

fn save(path: &PathBuf, live: &Live, summary: Option<&str>) -> anyhow::Result<()> {
    if live.lines.is_empty() {
        return Ok(());
    }
    let started = live.started.unwrap_or_else(Local::now);
    let minutes = live.lines.last().map_or(0, |l| l.at / 60 + 1);
    let mut md = format!("# Reunião de {} ({minutes} min)\n\n", started.format("%d/%m/%Y %H:%M"));
    if let Some(s) = summary {
        md.push_str(s);
        md.push_str("\n\n");
    }
    md.push_str("## Transcrição\n\n");
    for l in &live.lines {
        md.push_str(&format!("**[{}] {}:** {}\n\n", stamp(l.at), l.who.label(), l.text));
    }
    std::fs::create_dir_all(dir())?;
    std::fs::write(path, md)?;
    Ok(())
}

/// Divide o áudio contínuo em trechos que terminam numa pausa.
#[derive(Default)]
struct Chunker {
    buf: Vec<f32>,
    /// Amostras recebidas desde o início.
    total: usize,
}

impl Chunker {
    /// Devolve os trechos prontos como (amostra inicial, áudio).
    fn push(&mut self, samples: &[f32]) -> Vec<(usize, Vec<f32>)> {
        self.buf.extend_from_slice(samples);
        self.total += samples.len();
        let mut out = Vec::new();
        loop {
            let cut = if self.buf.len() >= MAX_CHUNK {
                // Sem pausa clara: corta no trecho mais silencioso entre 12 e 30 s.
                (MIN_CHUNK / FRAME..MAX_CHUNK / FRAME)
                    .min_by(|&a, &b| rms(&self.buf[a * FRAME..][..FRAME]).total_cmp(&rms(&self.buf[b * FRAME..][..FRAME])))
                    .map(|f| (f + 1) * FRAME)
            } else if self.buf.len() >= MIN_CHUNK && rms(&self.buf[self.buf.len() - 4 * FRAME..]) < SILENCE_RMS {
                Some(self.buf.len())
            } else {
                None
            };
            let Some(cut) = cut else { break };
            let start = self.total - self.buf.len();
            out.push((start, self.buf.drain(..cut).collect()));
        }
        out
    }

    fn flush(&mut self) -> Option<(usize, Vec<f32>)> {
        let start = self.total - self.buf.len();
        (!self.buf.is_empty()).then(|| (start, std::mem::take(&mut self.buf)))
    }
}

fn rms(s: &[f32]) -> f32 {
    (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt()
}

/// Pelo menos 0,5 s de som acima do silêncio (evita que o Whisper "invente" texto no silêncio).
fn has_speech(s: &[f32]) -> bool {
    s.chunks(FRAME).filter(|f| rms(f) >= SILENCE_RMS).count() >= 5
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(secs: f32) -> Vec<f32> {
        (0..(secs * RATE as f32) as usize).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect()
    }

    #[test]
    fn chunks_cut_at_pauses() {
        let mut c = Chunker::default();
        // 14 s de fala sem pausa: ainda não corta.
        assert!(c.push(&tone(14.0)).is_empty());
        // Pausa de 0,5 s: corta tudo.
        let out = c.push(&vec![0.0; RATE / 2]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, 0);
        // Fala longa sem pausa: corta no máximo em 30 s, no ponto mais silencioso.
        let mut long = tone(40.0);
        long[20 * RATE..20 * RATE + FRAME].fill(0.0);
        let out = c.push(&long);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, 14 * RATE + RATE / 2);
        assert_eq!(out[0].1.len(), 20 * RATE + FRAME);
        let (start, rest) = c.flush().unwrap();
        assert_eq!(start + rest.len(), c.total);
        assert!(has_speech(&rest) && !has_speech(&vec![0.0; 10 * RATE]));
    }

    #[test]
    fn drops_mic_echo_of_participants() {
        let mut lines = Vec::new();
        let me = |at, t: &str| Line { at, who: Who::Me, text: t.into() };
        let others = |at, t: &str| Line { at, who: Who::Others, text: t.into() };
        add_line(&mut lines, me(10, "Vamos marcar a reunião de planejamento para sexta-feira"));
        add_line(&mut lines, others(12, "Vamos marcar a reunião de planejamento para sexta-feira às três"));
        add_line(&mut lines, me(14, "a reunião de planejamento para sexta"));
        add_line(&mut lines, me(30, "Combinado, eu mando o convite hoje"));
        add_line(&mut lines, others(5, "Bom dia a todos"));
        let got: Vec<_> = lines.iter().map(|l| (l.at, l.who)).collect();
        assert_eq!(got, [(5, Who::Others), (12, Who::Others), (30, Who::Me)]);
    }
}

#[cfg(test)]
mod hw_tests {
    /// Abre o microfone e o som do PC de verdade por 3 s: `cargo test capture_devices -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn capture_devices() {
        let (_m, mut mic) = crate::audio::open_capture(false, None).unwrap();
        let (_p, mut pc) = crate::audio::open_capture(true, None).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(3));
        let (a, b) = (mic.read(), pc.read());
        println!("microfone: {} amostras, rms {:.4}; som do PC: {} amostras, rms {:.4}", a.len(), super::rms(&a), b.len(), super::rms(&b));
    }

    /// Fluxo completo com as configurações reais (ASR + LLM), a partir de dois WAVs:
    /// `WISPER_MEET_DIR=<pasta com others.wav e me.wav> cargo test meeting_pipeline -- --ignored --nocapture`.
    /// O microfone recebe também um eco do som do PC, como sem fone de ouvido.
    #[test]
    #[ignore]
    fn meeting_pipeline() {
        use super::*;
        let dir = PathBuf::from(std::env::var("WISPER_MEET_DIR").unwrap());
        let others = crate::audio::read_wav_16k(&dir.join("others.wav")).unwrap();
        let me = crate::audio::read_wav_16k(&dir.join("me.wav")).unwrap();
        let mut mic: Vec<f32> = others.iter().map(|x| x * 0.4).collect();
        mic.extend(vec![0.0; RATE]);
        mic.extend(&me);
        let mut pc = others.clone();
        pc.resize(mic.len(), 0.0);
        let session = Session::default();
        session.lock().started = Some(Local::now());
        for (who, track) in [(Who::Others, &pc), (Who::Me, &mic)] {
            let mut c = Chunker::default();
            let mut out = Vec::new();
            for block in track.chunks(RATE / 4) {
                out.extend(c.push(block));
            }
            out.extend(c.flush());
            for (start, chunk) in out.into_iter().filter(|(_, c)| has_speech(c)) {
                transcribe_chunk(&session, who, start, &chunk);
            }
        }
        let t = transcript(&session.lock().lines);
        println!("{t}");
        let settings = crate::settings::global().read().clone();
        println!("{}", summarize(&settings, &t).unwrap());
        assert!(session.lock().lines.iter().all(|l| l.who == Who::Others || !l.text.contains("Bom dia")));
    }
}
