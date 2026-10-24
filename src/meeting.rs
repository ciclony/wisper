//! Transcrição de reuniões: grava o microfone e o som do PC separados, cancela no microfone
//! o eco do que sai pelas caixas de som, transcreve em trechos durante a reunião, identifica
//! quem fala pela voz e, no final, descobre os nomes e gera o resumo.
//! Funciona com qualquer app de chamada, sem bot entrando na reunião.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use crossbeam_channel::{Sender, unbounded};
use parking_lot::Mutex;
use serde_json::Value;

use crate::audio::{self, TARGET_RATE};
use crate::overlay::Overlay;
use crate::providers::{self, AsrInput};
use crate::settings::{AsrProvider, LlmProvider, Settings, data_dir};
use crate::speakers::{self, Extractor};

const RATE: usize = TARGET_RATE as usize;
/// Quadro do detector de voz: 256 amostras (16 ms).
const FRAME: usize = 256;
const fn frames(ms: usize) -> usize {
    ms * RATE / 1000 / FRAME
}
/// Trechos têm entre 12 e 30 s, cortados numa pausa da fala.
const MIN_CHUNK: usize = frames(12_000);
const MAX_CHUNK: usize = frames(30_000);
/// Pausa que fecha um trecho; também a fala mínima para transcrever um trecho.
const PAUSE: usize = frames(500);
/// Pausas menores que isto não separam duas falas dentro do trecho.
const GAP: usize = frames(300);
/// Quando o corte cai no meio da fala, o trecho seguinte repete o último 1 s do anterior
/// (a palavra cortada sai inteira num deles; o texto repetido é tirado depois).
const OVERLAP: usize = frames(1_000);
/// Quadro do cancelamento de eco: 10 ms.
const AEC_FRAME: usize = RATE / 100;
/// Transcrições maiores que isto são processadas em partes (o modelo local usa contexto de 8k tokens).
const PART_CHARS: usize = 12_000;

/// Canal de onde veio a fala.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Who {
    Me,
    Others,
}

impl Who {
    /// Rótulo quando não há como saber quem falou (modelo de vozes indisponível).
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
    /// Pessoa (índice em `Live::speakers`).
    pub speaker: Option<usize>,
    /// Impressão de voz da fala (só em falas longas o bastante).
    voice: Option<Vec<f32>>,
    secs: f32,
}

#[cfg(test)]
impl Line {
    pub fn new(at: u64, who: Who, speaker: Option<usize>, text: &str) -> Self {
        Self { at, who, text: text.into(), speaker, voice: None, secs: 3.0 }
    }
}

#[derive(Clone, Debug)]
pub struct Speaker {
    pub name: String,
    /// O usuário (quem mais fala no microfone).
    pub me: bool,
    /// O nome veio de uma voz conhecida.
    pub known: bool,
    centroid: Vec<f32>,
    secs: f32,
}

#[cfg(test)]
impl Speaker {
    pub fn named(name: &str, me: bool) -> Self {
        Self { name: name.into(), me, known: false, centroid: Vec::new(), secs: 0.0 }
    }
}

#[derive(Default)]
pub struct Live {
    pub started: Option<DateTime<Local>>,
    pub recording: bool,
    /// Etapa após parar ("Transcrevendo o final…", "Gerando resumo…").
    pub busy: Option<String>,
    pub lines: Vec<Line>,
    pub speakers: Vec<Speaker>,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub saved: Option<PathBuf>,
    path: Option<PathBuf>,
    stop: Arc<AtomicBool>,
}

impl Live {
    pub fn active(&self) -> bool {
        self.recording || self.busy.is_some()
    }

    pub fn name(&self, line: &Line) -> &str {
        line.speaker.and_then(|s| self.speakers.get(s)).map_or(line.who.label(), |s| s.name.as_str())
    }
}

pub type Session = Arc<Mutex<Live>>;

pub fn dir() -> PathBuf {
    data_dir().join("meetings")
}

/// Reuniões salvas que contêm o texto (sem diferenciar maiúsculas), com a linha encontrada.
pub fn search(files: &[PathBuf], query: &str) -> Vec<(PathBuf, String)> {
    let q = query.to_lowercase();
    files
        .iter()
        .filter_map(|f| {
            let text = std::fs::read_to_string(f).ok()?;
            let line = text.lines().find(|l| l.to_lowercase().contains(&q))?;
            let line = line.trim().trim_start_matches(['#', '-', ' ']).replace("**", "");
            let short: String = line.chars().take(140).collect();
            Some((f.clone(), if short.len() < line.len() { format!("{short}…") } else { short }))
        })
        .collect()
}

/// Configurações para transcrever a reunião: o modelo local das reuniões, se escolhido e baixado.
fn asr_settings() -> Settings {
    let mut s = crate::settings::global().read().clone();
    if s.asr_provider == AsrProvider::Local && !s.meeting_whisper_model.is_empty() {
        let m = crate::local::whisper_model(&s.meeting_whisper_model);
        if crate::local::manager().model_installed(m) {
            s.local_whisper_model = m.id.to_string();
        }
    }
    s
}

pub fn start(session: &Session, overlay: Overlay, repaint: eframe::egui::Context) {
    let stop = Arc::new(AtomicBool::new(false));
    let started = Local::now();
    let path = dir().join(format!("{}.md", started.format("%Y-%m-%d %Hh%M")));
    {
        let mut l = session.lock();
        if l.active() {
            return;
        }
        *l = Live { started: Some(started), recording: true, path: Some(path.clone()), stop: stop.clone(), ..Default::default() };
    }
    overlay.notice("Gravando reunião");
    let (tx, rx) = unbounded::<(Who, Chunk)>();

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
            // O áudio fica na fila enquanto o modelo de vozes carrega (ou baixa, na 1ª vez).
            let extractor = Extractor::load()
                .inspect_err(|e| {
                    log::warn!("reunião sem identificação de quem fala: {e:#}");
                    s.lock().error = Some(format!("Não dá para identificar quem fala: {e:#}"));
                })
                .ok();
            let mut context = Context::default();
            for (who, chunk) in rx {
                transcribe_chunk(&s, &mut context, extractor.as_ref(), who, &chunk);
                let _ = save(&path, &s.lock());
                repaint.request_repaint();
            }
            finish(&s, &path, &overlay, &repaint);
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

fn capture(stop: &AtomicBool, tx: &Sender<(Who, Chunk)>) -> anyhow::Result<()> {
    use aec3::nodes::audio::AudioFormat;
    let mic_name = crate::settings::global().read().microphone.clone();
    let (_mic, mut mic) = audio::open_capture(false, mic_name.as_deref())?;
    let (_pc, mut pc) = audio::open_capture(true, None)?;
    // Cancelamento de eco (AEC3 do WebRTC): o som do PC é a referência do que o microfone
    // capta das caixas de som. Sem ele, o microfone repete as falas dos outros.
    let format = AudioFormat::ten_ms(TARGET_RATE, 1);
    let mut aec = aec3::pipelines::linear::builder(format, format)
        .enable_noise_suppression(false)
        .enable_gain_controller2(false)
        .build()
        .inspect_err(|e| log::warn!("reunião sem cancelamento de eco: {e}"))
        .ok();
    let mut chunkers = [(Who::Me, Chunker::new(true)), (Who::Others, Chunker::new(true))];
    let mut pending = [Vec::new(), Vec::new()];
    let mut received = [0usize; 2];
    let t0 = Instant::now();
    loop {
        let stopping = stop.load(Ordering::SeqCst);
        let expected = (t0.elapsed().as_secs_f64() * RATE as f64) as usize;
        for (i, drain) in [&mut mic, &mut pc].into_iter().enumerate() {
            let mut new = drain.read();
            // O Windows não entrega nada quando nenhum som toca: completa com silêncio
            // para manter os horários e os dois canais alinhados.
            let behind = expected.saturating_sub(received[i] + new.len());
            if behind > RATE / 2 {
                new.resize(new.len() + behind, 0.0);
            }
            received[i] += new.len();
            pending[i].extend(new);
        }
        let [m, p] = &mut pending;
        if stopping {
            let n = m.len().max(p.len()).next_multiple_of(AEC_FRAME);
            m.resize(n, 0.0);
            p.resize(n, 0.0);
        }
        let n = m.len().min(p.len()) / AEC_FRAME * AEC_FRAME;
        let mut clean = Vec::with_capacity(n);
        for (mf, pf) in m[..n].as_chunks::<AEC_FRAME>().0.iter().zip(p[..n].as_chunks::<AEC_FRAME>().0) {
            let mut out = [0.0; AEC_FRAME];
            let done = aec.as_mut().is_some_and(|a| {
                a.handle_render_frame(pf).is_ok() && a.process_capture_frame(mf, &mut out).unwrap_or(false)
            });
            clean.extend_from_slice(if done { &out } else { mf });
        }
        m.drain(..n);
        let pc_part: Vec<f32> = p.drain(..n).collect();
        for ((who, chunker), samples) in chunkers.iter_mut().zip([&clean, &pc_part]) {
            let mut out = chunker.push(samples);
            if stopping {
                out.extend(chunker.flush());
            }
            for chunk in out.into_iter().filter(Chunk::has_speech) {
                let _ = tx.send((*who, chunk));
            }
        }
        if stopping {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Texto recente de cada canal, passado ao reconhecedor como contexto do próximo trecho.
#[derive(Default)]
struct Context {
    me: Vec<String>,
    others: Vec<String>,
}

/// Uma fala de uma pessoa dentro do trecho (amostras de/até).
struct Turn {
    from: usize,
    to: usize,
    voice: Option<Vec<f32>>,
    secs: f32,
}

fn transcribe_chunk(session: &Session, context: &mut Context, extractor: Option<&Extractor>, who: Who, chunk: &Chunk) {
    let settings = asr_settings();
    let language = (settings.language != "auto").then_some(settings.language.as_str());
    let base = settings.dictionary.join(", ");
    let turns = turns(chunk, extractor);
    let history = if who == Who::Me { &mut context.me } else { &mut context.others };
    for t in &turns {
        // Um único trecho de uma pessoa vai inteiro (com as pausas); trocas de pessoa vão em partes.
        let samples = if turns.len() == 1 { &chunk.samples[..] } else { &chunk.samples[t.from..t.to] };
        let wav = audio::Recording { samples: samples.to_vec(), duration_ms: 0, peak: 0.0 }.to_wav();
        let hint = crate::stream::chunk_hint(&base, history);
        match providers::transcribe(&settings, &AsrInput { wav: &wav, language, prompt: &hint }) {
            Ok(text) => {
                let text = match history.last() {
                    Some(prev) if chunk.overlap > 0 && t.from < chunk.overlap => drop_repeat(prev, &text),
                    _ => text,
                };
                let Some(text) = clean_text(&text) else { continue };
                history.push(text.clone());
                if history.len() > 3 {
                    history.remove(0);
                }
                let at = ((chunk.start + if turns.len() == 1 { 0 } else { t.from }) / RATE) as u64;
                let line = Line { at, who, text, speaker: None, voice: t.voice.clone(), secs: t.secs };
                let mut l = session.lock();
                add_line(&mut l.lines, line);
                relabel(&mut l);
            }
            Err(e) => {
                log::warn!("reunião: falha ao transcrever trecho: {e:#}");
                session.lock().error = Some(format!("Um trecho não foi transcrito: {e:#}"));
            }
        }
    }
}

/// Divide o trecho em falas de pessoas diferentes, pela voz de cada fala entre pausas.
fn turns(chunk: &Chunk, extractor: Option<&Extractor>) -> Vec<Turn> {
    let pad = frames(100) * FRAME;
    let utts: Vec<Turn> = utterances(&chunk.speech)
        .into_iter()
        .map(|(f0, f1)| {
            let from = (f0 * FRAME).saturating_sub(pad);
            let to = (f1 * FRAME + pad).min(chunk.samples.len());
            let secs = (to - from) as f32 / RATE as f32;
            let voice = extractor.filter(|_| secs >= speakers::MIN_SECS).and_then(|x| x.embed(&chunk.samples[from..to]));
            Turn { from, to, voice, secs }
        })
        .collect();
    // Fala curta demais para ter voz ("Combinado."): fica com a fala mais próxima no tempo.
    let gap = |a: &Turn, b: &Turn| b.from.saturating_sub(a.to).max(a.from.saturating_sub(b.to));
    let rep: Vec<Option<&Vec<f32>>> = utts
        .iter()
        .map(|u| u.voice.as_ref().or_else(|| utts.iter().filter(|o| o.voice.is_some()).min_by_key(|o| gap(u, o))?.voice.as_ref()))
        .collect();
    let mut out: Vec<Turn> = Vec::new();
    let mut current: Option<&Vec<f32>> = None;
    for (u, rep) in utts.iter().zip(rep) {
        let same = match (out.last().and(current), rep) {
            (Some(a), Some(b)) => speakers::cos(a, b) >= speakers::SAME,
            _ => !out.is_empty(),
        };
        if !same {
            out.push(Turn { from: u.from, to: u.to, voice: u.voice.clone(), secs: u.secs });
            current = rep;
            continue;
        }
        let t = out.last_mut().unwrap();
        if let (Some(a), Some(b)) = (&t.voice, &u.voice) {
            t.voice = Some(speakers::mix(a, t.secs, b, u.secs));
        } else if t.voice.is_none() {
            t.voice = u.voice.clone();
        }
        t.to = u.to;
        t.secs += u.secs;
        current = current.or(rep);
    }
    if out.is_empty() {
        out.push(Turn { from: 0, to: chunk.samples.len(), voice: None, secs: chunk.samples.len() as f32 / RATE as f32 });
    }
    out
}

/// Intervalos de fala (em quadros), juntando os separados por pausas curtas.
fn utterances(speech: &[bool]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (i, &s) in speech.iter().enumerate() {
        if !s {
            continue;
        }
        match out.last_mut() {
            Some(u) if i - u.1 <= GAP => u.1 = i + 1,
            _ => out.push((i, i + 1)),
        }
    }
    out
}

/// Frases que o Whisper costuma "ouvir" em ruído ou música (vêm de legendas de vídeos).
const HALLUCINATIONS: &[&str] = &[
    "legendas pela comunidade amara org",
    "legendado pela comunidade amara org",
    "obrigado por assistir",
    "obrigada por assistir",
    "obrigado por assistirem",
    "inscreva se no canal",
    "se inscreva no canal",
    "ative o sininho",
    "legendas em português",
    "transcrição e legendas",
    "thank you for watching",
    "thanks for watching",
    "please subscribe",
    "subtitles by the amara org community",
    "subtítulos realizados por la comunidad de amara org",
    "gracias por ver el video",
];

fn normalize(s: &str) -> String {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Limpa o texto do reconhecedor: espaços, frases inventadas e repetições em laço.
fn clean_text(text: &str) -> Option<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let keys: Vec<String> = words.iter().map(|w| normalize(w)).collect();
    let mut out: Vec<&str> = Vec::new();
    let mut i = 0;
    'outer: while i < words.len() {
        // A mesma sequência de 1 a 8 palavras repetida 3+ vezes seguidas vira uma só.
        for n in 1..=8 {
            let same = |k: usize| i + (k + 1) * n <= words.len() && keys[i + k * n..i + (k + 1) * n] == keys[i..i + n];
            let mut reps = 1;
            while same(reps) {
                reps += 1;
            }
            if reps >= 3 && !keys[i].is_empty() {
                out.extend(&words[i..i + n]);
                i += reps * n;
                continue 'outer;
            }
        }
        out.push(words[i]);
        i += 1;
    }
    let text = out.join(" ");
    let key = normalize(&text);
    if key.is_empty() || HALLUCINATIONS.iter().any(|h| key == *h || (key.contains(h) && key.len() < h.len() + 15)) {
        return None;
    }
    Some(text)
}

/// Tira do começo de `text` as palavras que repetem o fim de `prev` (o trecho sobreposto).
/// A última palavra de `prev` pode estar cortada ("reuni"), então o casamento pode terminar
/// uma palavra antes do fim.
fn drop_repeat(prev: &str, text: &str) -> String {
    let p: Vec<String> = prev.split_whitespace().map(normalize).collect();
    let words: Vec<&str> = text.split_whitespace().collect();
    let t: Vec<String> = words.iter().map(|w| normalize(w)).collect();
    for k in (2..=t.len().min(15)).rev() {
        for end in [p.len(), p.len().saturating_sub(1)] {
            if end >= k && p[end - k..end] == t[..k] {
                return words[k..].join(" ");
            }
        }
    }
    text.to_string()
}

/// Insere na ordem do horário, descartando o eco que o cancelamento não tirou: o mesmo
/// texto chegaria pelos dois canais.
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

/// Agrupa as falas por pessoa e dá nome a cada uma: voz conhecida, "Você" (quem mais fala
/// no microfone) ou "Pessoa N".
fn relabel(l: &mut Live) {
    let items: Vec<_> = l.lines.iter().map(|x| (x.voice.as_deref(), x.secs)).collect();
    let (assign, groups) = speakers::cluster(&items);
    for (line, g) in l.lines.iter_mut().zip(&assign) {
        line.speaker = *g;
    }
    // Falas curtas: a mesma pessoa da fala anterior no mesmo canal (ou da seguinte).
    for pass in 0..2 {
        let mut last = [None, None];
        let order: Vec<usize> = if pass == 0 { (0..l.lines.len()).collect() } else { (0..l.lines.len()).rev().collect() };
        for i in order {
            let c = l.lines[i].who as usize;
            if l.lines[i].speaker.is_none() {
                l.lines[i].speaker = last[c];
            }
            last[c] = l.lines[i].speaker;
        }
    }
    let mut mic = vec![0.0f32; groups.len()];
    let mut pc = vec![0.0f32; groups.len()];
    for line in &l.lines {
        if let Some(g) = line.speaker {
            if line.who == Who::Me { mic[g] += line.secs } else { pc[g] += line.secs }
        }
    }
    let me = (0..groups.len()).filter(|&g| mic[g] > pc[g]).max_by(|&a, &b| mic[a].total_cmp(&mic[b]));
    let voices = speakers::known();
    let mut n = 0;
    l.speakers = groups
        .into_iter()
        .enumerate()
        .map(|(g, c)| {
            let known = speakers::identify(&voices, &c.centroid);
            let name = known.clone().unwrap_or_else(|| {
                if Some(g) == me {
                    "Você".into()
                } else {
                    n += 1;
                    format!("Pessoa {n}")
                }
            });
            Speaker { name, me: Some(g) == me, known: known.is_some(), centroid: c.centroid, secs: c.secs }
        })
        .collect();
}

/// Dá (ou corrige) o nome de uma pessoa: a voz fica guardada para as próximas reuniões.
pub fn rename(session: &Session, index: usize, name: &str) {
    let name = name.trim();
    let mut l = session.lock();
    let Some(s) = l.speakers.get(index).cloned() else { return };
    if name.is_empty() || name == s.name {
        return;
    }
    speakers::remember(name, &s.centroid, s.secs, s.known.then_some(s.name.as_str()));
    if let Some(summary) = &mut l.summary {
        *summary = summary.replace(&s.name, name);
    }
    relabel(&mut l);
    if let Some(path) = l.path.clone()
        && let Err(e) = save(&path, &l)
    {
        l.error = Some(format!("não foi possível salvar a reunião: {e:#}"));
    }
}

fn finish(session: &Session, path: &PathBuf, overlay: &Overlay, repaint: &eframe::egui::Context) {
    let settings = crate::settings::global().read().clone();
    let meeting_model = asr_settings().local_whisper().id;
    if settings.asr_provider == AsrProvider::Local && meeting_model != settings.local_whisper().id {
        // Libera a memória da placa: o ditado usa outro modelo.
        crate::local::manager().unload_whisper(crate::local::whisper_model(meeting_model));
    }
    if session.lock().lines.is_empty() {
        let mut l = session.lock();
        l.busy = None;
        l.error.get_or_insert_with(|| "Nenhuma fala foi detectada na reunião.".into());
        return;
    }
    if settings.llm_provider != LlmProvider::None {
        let step = |text: &str| {
            session.lock().busy = Some(text.into());
            repaint.request_repaint();
        };
        if settings.meeting_cleanup {
            step("Revisando o texto…");
            let texts: Vec<String> = session.lock().lines.iter().map(|l| l.text.clone()).collect();
            match revise(&settings, &texts) {
                Ok(fixed) => {
                    for (line, text) in session.lock().lines.iter_mut().zip(fixed) {
                        line.text = text;
                    }
                }
                Err(e) => log::warn!("reunião: revisão falhou: {e:#}"),
            }
        }
        step("Identificando os participantes…");
        if let Err(e) = name_speakers(&settings, session) {
            log::warn!("reunião: nomes falharam: {e:#}");
        }
        step("Gerando resumo…");
        let transcript = transcript(&session.lock());
        let summary = summarize(&settings, &transcript).unwrap_or_else(|e| {
            log::warn!("reunião: resumo falhou: {e:#}");
            format!("_Não foi possível gerar o resumo: {e:#}_")
        });
        session.lock().summary = Some(summary);
    }
    let mut l = session.lock();
    l.busy = None;
    match save(path, &l) {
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

fn transcript(l: &Live) -> String {
    l.lines.iter().map(|x| format!("[{}] {}: {}\n", stamp(x.at), l.name(x), x.text)).collect()
}

/// Divide um texto em partes de até `PART_CHARS`, sem quebrar linhas.
fn parts(text: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    for line in text.lines() {
        if !parts.last().unwrap().is_empty() && parts.last().unwrap().len() + line.len() > PART_CHARS {
            parts.push(String::new());
        }
        let last = parts.last_mut().unwrap();
        last.push_str(line);
        last.push('\n');
    }
    parts
}

/// O primeiro valor JSON (objeto ou lista) da resposta do modelo.
fn json_in(text: &str, open: char, close: char) -> Option<Value> {
    let (a, b) = (text.find(open)?, text.rfind(close)?);
    serde_json::from_str(text.get(a..=b)?).ok()
}

/// Descobre pelo contexto (apresentações, alguém chamando pelo nome) o nome de quem ainda é
/// "Pessoa N", e guarda a voz com esse nome.
fn name_speakers(settings: &Settings, session: &Session) -> anyhow::Result<()> {
    const SYSTEM: &str = "Você recebe a transcrição de uma reunião em que cada fala tem o rótulo de quem falou. \
Descubra o nome real das pessoas com rótulo \"Pessoa N\" só quando a transcrição deixar claro: a pessoa se apresenta \
(\"aqui é a Ana\", \"eu sou o João\") ou alguém a chama pelo nome e ela responde logo em seguida. \
Responda só com um objeto JSON como {\"Pessoa 1\": \"Ana\"}, sem quem não der para identificar com segurança. \
Se não houver nenhum, responda {}.";
    let (labels, text) = {
        let l = session.lock();
        let labels: Vec<String> = l.speakers.iter().filter(|s| !s.me && !s.known).map(|s| s.name.clone()).collect();
        (labels, transcript(&l))
    };
    if labels.is_empty() {
        return Ok(());
    }
    let mut found: Vec<(String, String)> = Vec::new();
    for part in parts(&text) {
        let reply = providers::complete(settings, SYSTEM, &part)?;
        let Some(Value::Object(map)) = json_in(&reply, '{', '}') else { continue };
        for (label, name) in map {
            let Some(name) = name.as_str().map(str::trim) else { continue };
            let valid = labels.contains(&label) && !name.is_empty() && name.chars().count() <= 40 && !name.starts_with("Pessoa") && name != "Você";
            if valid && !found.iter().any(|(l, _)| *l == label) {
                found.push((label, name.to_string()));
            }
        }
    }
    let mut l = session.lock();
    for (label, name) in found {
        if let Some(s) = l.speakers.iter().find(|s| s.name == label) {
            speakers::remember(&name, &s.centroid, s.secs, None);
        }
    }
    relabel(&mut l);
    Ok(())
}

/// Revisão opcional pela IA: só corrige erros evidentes do reconhecimento, fala por fala.
fn revise(settings: &Settings, texts: &[String]) -> anyhow::Result<Vec<String>> {
    let glossary = settings.dictionary.join(", ");
    let system = format!(
        "Você revisa falas transcritas automaticamente de uma reunião. Corrija só erros evidentes: pontuação, \
maiúsculas, nomes próprios e termos do glossário, e palavras trocadas por outras de som parecido quando o contexto \
deixa claro. Não resuma, não reescreva, não traduza e não junte nem separe falas. Responda só com uma lista JSON \
de strings, com o mesmo número de itens e na mesma ordem da entrada.{}",
        if glossary.is_empty() { String::new() } else { format!(" Glossário: {glossary}.") }
    );
    let mut out = Vec::with_capacity(texts.len());
    for batch in texts.chunks(30) {
        let reply = providers::complete(settings, &system, &serde_json::to_string(batch)?)?;
        let fixed: Vec<String> = json_in(&reply, '[', ']')
            .and_then(|v| serde_json::from_value(v).ok())
            .filter(|f: &Vec<String>| f.len() == batch.len())
            .unwrap_or_else(|| batch.to_vec());
        // Uma fala que mudou demais foi reescrita, não corrigida: fica a original.
        out.extend(batch.iter().zip(fixed).map(|(a, b)| {
            let (la, lb) = (a.chars().count() as f32, b.trim().chars().count() as f32);
            if lb >= la * 0.7 && lb <= la * 1.4 + 10.0 { b.trim().to_string() } else { a.clone() }
        }));
    }
    Ok(out)
}

fn summarize(settings: &Settings, transcript: &str) -> anyhow::Result<String> {
    const SYSTEM: &str = "Você recebe a transcrição de uma reunião; cada fala tem o nome de quem falou \
(\"Você\" é o usuário). Escreva em Markdown, no idioma da transcrição: na primeira linha, \"# \" e um título curto \
para a reunião; depois as seções \"## Resumo\" (3 a 6 frases), \"## Decisões\", \"## Próximos passos\" \
(lista \"- [ ] tarefa — responsável, prazo\", só com o que foi dito) e \"## Perguntas em aberto\". \
Omita seções vazias. Use só o que está na transcrição, sem inventar.";
    const NOTES: &str = "Você recebe uma parte da transcrição de uma reunião. Liste em tópicos curtos os assuntos, \
decisões, tarefas (com responsável e prazo) e perguntas sem resposta. Use só o que está no texto, sem inventar.";
    let mut parts = parts(transcript);
    let input = if parts.len() == 1 {
        parts.remove(0)
    } else {
        let notes: anyhow::Result<Vec<String>> = parts.iter().map(|p| providers::complete(settings, NOTES, p)).collect();
        notes?.join("\n\n")
    };
    Ok(drop_empty_sections(providers::complete(settings, SYSTEM, &input)?.trim()))
}

/// Tira as seções sem conteúdo que o modelo às vezes deixa (título seguido de outro título).
fn drop_empty_sections(md: &str) -> String {
    let lines: Vec<&str> = md.lines().collect();
    let empty = |i: usize| lines[i + 1..].iter().find(|l| !l.trim().is_empty()).is_none_or(|l| l.starts_with('#'));
    lines.iter().enumerate().filter(|(i, l)| !(l.starts_with("## ") && empty(*i))).map(|(_, l)| *l).collect::<Vec<_>>().join("
")
}

fn save(path: &PathBuf, live: &Live) -> anyhow::Result<()> {
    if live.lines.is_empty() {
        return Ok(());
    }
    let started = live.started.unwrap_or_else(Local::now);
    let minutes = live.lines.last().map_or(0, |l| l.at / 60 + 1);
    let summary = live.summary.as_deref().unwrap_or("").trim();
    let (title, body) = match summary.strip_prefix("# ") {
        Some(rest) => rest.split_once('\n').unwrap_or((rest, "")),
        None => ("Reunião", summary),
    };
    let mut people: Vec<&str> = Vec::new();
    for l in &live.lines {
        let name = live.name(l);
        if !people.contains(&name) {
            people.push(name);
        }
    }
    let mut md = format!(
        "# {}\n\n_{} · {minutes} min · {}_\n\n",
        title.trim(),
        started.format("%d/%m/%Y %H:%M"),
        people.join(", ")
    );
    if !body.trim().is_empty() {
        md.push_str(body.trim());
        md.push_str("\n\n");
    }
    md.push_str("## Transcrição\n\n");
    for l in &live.lines {
        md.push_str(&format!("**[{}] {}:** {}\n\n", stamp(l.at), live.name(l), l.text));
    }
    std::fs::create_dir_all(dir())?;
    std::fs::write(path, md)?;
    Ok(())
}

/// Trecho de áudio pronto para transcrever, com a detecção de voz de cada quadro.
struct Chunk {
    /// Amostra inicial desde o começo da reunião.
    start: usize,
    samples: Vec<f32>,
    speech: Vec<bool>,
    /// Amostras iniciais que repetem o fim do trecho anterior.
    overlap: usize,
}

impl Chunk {
    /// Pelo menos 0,5 s de fala (evita que o Whisper "invente" texto no silêncio ou no ruído).
    fn has_speech(&self) -> bool {
        self.speech.iter().filter(|s| **s).count() >= PAUSE
    }
}

/// Divide o áudio contínuo em trechos que terminam numa pausa da fala.
struct Chunker {
    /// Detector de voz; sem ele (testes), vale o volume.
    vad: Option<Box<earshot::Detector>>,
    buf: Vec<f32>,
    speech: Vec<bool>,
    /// Amostras recebidas desde o início.
    total: usize,
    /// Quadros do início do buffer que já foram no trecho anterior.
    carry: usize,
}

impl Chunker {
    fn new(vad: bool) -> Self {
        Self { vad: vad.then(earshot::Detector::default_boxed), buf: Vec::new(), speech: Vec::new(), total: 0, carry: 0 }
    }

    fn push(&mut self, samples: &[f32]) -> Vec<Chunk> {
        self.buf.extend_from_slice(samples);
        self.total += samples.len();
        while (self.speech.len() + 1) * FRAME <= self.buf.len() {
            let mut frame = [0.0; FRAME];
            for (o, s) in frame.iter_mut().zip(&self.buf[self.speech.len() * FRAME..]) {
                *o = s.clamp(-1.0, 1.0);
            }
            let voice = match &mut self.vad {
                Some(vad) => vad.predict_f32(&frame) >= 0.5,
                None => rms(&frame) >= 0.01,
            };
            self.speech.push(voice);
        }
        let mut out = Vec::new();
        loop {
            let n = self.speech.len();
            // (corte, quadros repetidos no próximo trecho)
            let cut = if n >= MAX_CHUNK {
                // Sem pausa longa: corta no meio da maior pausa entre 12 e 30 s.
                let mut best = (0, MAX_CHUNK);
                let mut run = 0;
                for f in MIN_CHUNK..MAX_CHUNK {
                    run = if self.speech[f] { 0 } else { run + 1 };
                    if run > best.0 {
                        best = (run, f + 1 - run / 2);
                    }
                }
                Some((best.1, if best.0 < GAP { OVERLAP } else { 0 }))
            } else if n >= MIN_CHUNK && self.speech[n - PAUSE..].iter().all(|s| !s) {
                Some((n, 0))
            } else {
                None
            };
            let Some((cut, keep)) = cut else { break };
            let start = self.total - self.buf.len();
            let chunk = Chunk {
                start,
                samples: self.buf[..cut * FRAME].to_vec(),
                speech: self.speech[..cut].to_vec(),
                overlap: self.carry * FRAME,
            };
            self.buf.drain(..(cut - keep) * FRAME);
            self.speech.drain(..cut - keep);
            self.carry = keep;
            out.push(chunk);
        }
        out
    }

    fn flush(&mut self) -> Option<Chunk> {
        let start = self.total - self.buf.len();
        let overlap = std::mem::take(&mut self.carry) * FRAME;
        (!self.buf.is_empty()).then(|| Chunk {
            start,
            samples: std::mem::take(&mut self.buf),
            speech: std::mem::take(&mut self.speech),
            overlap,
        })
    }
}

fn rms(s: &[f32]) -> f32 {
    (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(secs: f32) -> Vec<f32> {
        (0..(secs * RATE as f32) as usize).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect()
    }

    #[test]
    fn chunks_cut_at_pauses() {
        let mut c = Chunker::new(false);
        // 14 s de fala sem pausa: ainda não corta.
        assert!(c.push(&tone(14.0)).is_empty());
        // Pausa de 0,6 s: corta tudo.
        let out = c.push(&vec![0.0; RATE * 6 / 10]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].start, 0);
        let first = out[0].samples.len();
        // Fala longa sem pausa longa: corta em até 30 s, no meio da maior pausa.
        let mut long = tone(40.0);
        long[20 * RATE..20 * RATE + 3 * FRAME].fill(0.0);
        let out = c.push(&long);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].start, first);
        let cut = out[0].start + out[0].samples.len();
        assert!(cut.abs_diff(first + 20 * RATE) < 4 * FRAME, "{cut}");
        // O corte caiu numa pausa curta (no meio da fala): o próximo trecho repete 1 s.
        let rest = c.flush().unwrap();
        assert_eq!(rest.overlap, OVERLAP * FRAME);
        assert_eq!(rest.start, cut - OVERLAP * FRAME);
        assert_eq!(rest.start + rest.samples.len(), c.total);
        assert!(rest.has_speech());
        assert!(!Chunk { start: 0, samples: vec![], speech: vec![false; MAX_CHUNK], overlap: 0 }.has_speech());
    }

    #[test]
    fn drops_words_repeated_from_previous_chunk() {
        assert_eq!(drop_repeat("Vamos marcar a reunião de pla", "marcar a reunião de planejamento amanhã."), "planejamento amanhã.");
        assert_eq!(drop_repeat("Então fica para sexta.", "Fica para sexta. E o orçamento?"), "E o orçamento?");
        assert_eq!(drop_repeat("Certo.", "Certo, vamos lá."), "Certo, vamos lá."); // uma palavra só pode ser coincidência
        assert_eq!(drop_repeat("texto anterior", "nada a ver"), "nada a ver");
    }

    #[test]
    fn splits_utterances_at_real_pauses() {
        let mut speech = vec![false; 200];
        speech[10..50].fill(true);
        speech[55..80].fill(true); // pausa curta: mesma fala
        speech[120..150].fill(true);
        assert_eq!(utterances(&speech), [(10, 80), (120, 150)]);
    }

    #[test]
    fn drops_empty_summary_sections() {
        let md = "# Título

## Resumo
Texto.

## Decisões

## Perguntas em aberto
";
        assert_eq!(drop_empty_sections(md), "# Título

## Resumo
Texto.

");
    }

    #[test]
    fn removes_hallucinations_and_loops() {
        assert_eq!(clean_text("  Legendas pela comunidade Amara.org "), None);
        assert_eq!(clean_text("Obrigado por assistir!"), None);
        assert_eq!(clean_text("Obrigado, pessoal."), Some("Obrigado, pessoal.".into()));
        assert_eq!(clean_text("Vamos lá. Vamos lá. Vamos lá. Vamos lá. Então, o prazo"), Some("Vamos lá. Então, o prazo".into()));
        assert_eq!(clean_text("não não não não"), Some("não".into()));
        assert_eq!(clean_text("é é isso"), Some("é é isso".into()));
    }

    fn line(at: u64, who: Who, text: &str) -> Line {
        Line::new(at, who, None, text)
    }

    #[test]
    fn drops_mic_echo_of_participants() {
        let mut lines = Vec::new();
        add_line(&mut lines, line(10, Who::Me, "Vamos marcar a reunião de planejamento para sexta-feira"));
        add_line(&mut lines, line(12, Who::Others, "Vamos marcar a reunião de planejamento para sexta-feira às três"));
        add_line(&mut lines, line(14, Who::Me, "a reunião de planejamento para sexta"));
        add_line(&mut lines, line(30, Who::Me, "Combinado, eu mando o convite hoje"));
        add_line(&mut lines, line(5, Who::Others, "Bom dia a todos"));
        let got: Vec<_> = lines.iter().map(|l| (l.at, l.who)).collect();
        assert_eq!(got, [(5, Who::Others), (12, Who::Others), (30, Who::Me)]);
    }

    #[test]
    fn names_people_by_voice_and_channel() {
        let v = |k: usize| {
            let mut e = vec![0.0; 8];
            e[k] = 1.0;
            Some(e)
        };
        let mut l = Live { lines: vec![
            Line { voice: v(0), ..line(0, Who::Others, "Bom dia") },
            Line { voice: v(1), ..line(5, Who::Me, "Oi") },
            Line { voice: None, secs: 0.5, ..line(8, Who::Me, "sim") },
            Line { voice: v(2), ..line(9, Who::Others, "Tudo certo") },
            Line { voice: v(0), ..line(12, Who::Others, "Vamos começar") },
        ], ..Default::default() };
        relabel(&mut l);
        let names: Vec<&str> = l.lines.iter().map(|x| l.name(x)).collect();
        assert_eq!(names, ["Pessoa 1", "Você", "Você", "Pessoa 2", "Pessoa 1"]);
        assert!(l.speakers[1].me);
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
        drop((_m, _p));
        // Captura completa (com cancelamento de eco e detector de voz) por 3 s.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = crossbeam_channel::unbounded();
        let s = stop.clone();
        let t = std::thread::spawn(move || super::capture(&s, &tx));
        std::thread::sleep(std::time::Duration::from_secs(3));
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        t.join().unwrap().unwrap();
        println!("trechos com fala: {}", rx.try_iter().count());
    }

    /// Fluxo completo com as configurações reais (ASR + LLM), a partir de WAVs:
    /// `WISPER_MEET_DIR=<pasta com others.wav e me.wav> cargo test meeting_pipeline -- --ignored --nocapture`.
    /// O microfone recebe também um eco do som do PC (como sem fone), que o AEC3 tem de tirar.
    #[test]
    #[ignore]
    fn meeting_pipeline() {
        use super::*;
        let dir = PathBuf::from(std::env::var("WISPER_MEET_DIR").unwrap());
        let others = crate::audio::read_wav_16k(&dir.join("others.wav")).unwrap();
        let me = crate::audio::read_wav_16k(&dir.join("me.wav")).unwrap();
        // Eu falo depois dos outros; o microfone capta o som do PC com atraso e reverberação.
        let mut pc = others.clone();
        pc.resize(others.len() + RATE + me.len(), 0.0);
        let mut mic = vec![0.0f32; pc.len()];
        for (i, m) in mic.iter_mut().enumerate() {
            for (delay, gain) in [(1280, 0.4), (1680, 0.15), (2380, 0.07)] {
                if i >= delay {
                    *m += gain * pc[i - delay];
                }
            }
        }
        for (i, x) in me.iter().enumerate() {
            mic[others.len() + RATE + i] += 0.8 * x;
        }
        let format = aec3::nodes::audio::AudioFormat::ten_ms(TARGET_RATE, 1);
        let mut aec = aec3::pipelines::linear::builder(format, format)
            .enable_noise_suppression(false)
            .enable_gain_controller2(false)
            .build()
            .unwrap();
        let mut clean = Vec::new();
        for (m, p) in mic.as_chunks::<AEC_FRAME>().0.iter().zip(pc.as_chunks::<AEC_FRAME>().0) {
            let mut out = [0.0; AEC_FRAME];
            aec.handle_render_frame(p).unwrap();
            clean.extend_from_slice(if aec.process_capture_frame(m, &mut out).unwrap() { &out } else { m });
        }
        let t0 = Instant::now();
        let extractor = Extractor::load().unwrap();
        println!("modelo de vozes carregado em {:?}", t0.elapsed());
        let session = Session::default();
        session.lock().started = Some(Local::now());
        let mut context = Context::default();
        for (who, track) in [(Who::Others, &pc), (Who::Me, &clean)] {
            let mut c = Chunker::new(true);
            let mut out = Vec::new();
            for block in track.chunks(RATE / 4) {
                out.extend(c.push(block));
            }
            out.extend(c.flush());
            for chunk in out.into_iter().filter(Chunk::has_speech) {
                let t0 = Instant::now();
                let n = turns(&chunk, Some(&extractor)).len();
                transcribe_chunk(&session, &mut context, Some(&extractor), who, &chunk);
                println!("trecho {who:?} em {:.1}s: {:.1}s, {n} fala(s), {:?}", chunk.start as f32 / RATE as f32, chunk.samples.len() as f32 / RATE as f32, t0.elapsed());
            }
        }
        println!("{}", transcript(&session.lock()));
        let settings = crate::settings::global().read().clone();
        let texts: Vec<String> = session.lock().lines.iter().map(|l| l.text.clone()).collect();
        let t0 = Instant::now();
        let revised = revise(&settings, &texts).unwrap();
        println!("--- revisão ({:?}):
{revised:#?}", t0.elapsed());
        name_speakers(&settings, &session).unwrap();
        let t = transcript(&session.lock());
        println!("--- com nomes:\n{t}");
        session.lock().summary = Some(summarize(&settings, &t).unwrap());
        let out = std::env::temp_dir().join("wisper-meeting-test.md");
        save(&out, &session.lock()).unwrap();
        println!("{}", std::fs::read_to_string(&out).unwrap());
    }
}
