//! Máquina de estados do ditado:
//! Ocioso → Gravando (segurar ou mãos-livres) → Processando (ASR → LLM) → Inserção → Ocioso.
//! Roda numa thread própria; a interface só observa o `Status`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, select, unbounded};
use parking_lot::{Mutex, RwLock};

use eframe::egui;

use crate::audio::AudioService;
use crate::context::{self, AppContext};
use crate::history::History;
use crate::hotkey::{self, HotkeyEvent};
use crate::insert;
use crate::overlay::{Overlay, Phase};
use crate::prompts;
use crate::providers::{self, AsrInput};
use crate::settings::{AsrProvider, InsertMethod, LlmProvider, Settings, data_dir};
use crate::stream::{LiveSession, PendingStream};
use crate::textfix;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Dictate,
    Command,
}

impl Mode {
    fn id(self) -> &'static str {
        match self {
            Mode::Dictate => "dictate",
            Mode::Command => "command",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum UiPhase {
    #[default]
    Idle,
    Recording,
    Processing,
}

#[derive(Clone, Default)]
pub struct Status {
    pub phase: UiPhase,
    pub last_text: Option<String>,
    pub last_error: Option<String>,
    pub notice: Option<String>,
    pub history_gen: u64,
    pub captured_hotkey: Option<Vec<u32>>,
}

pub enum EngineCmd {
    /// Reprocessa a última gravação e copia o resultado para a área de transferência.
    RetryLast,
}

struct Rec {
    mode: Mode,
    locked: bool,
    started: Instant,
    ctx: JoinHandle<AppContext>,
    /// Transcrição durante a fala (quando ativada).
    live: Option<LiveSession>,
}

enum State {
    Idle,
    Recording(Rec),
    Processing(Arc<AtomicBool>),
}

struct LastAudio {
    wav: Vec<u8>,
    ctx: AppContext,
    mode: Mode,
    duration_ms: i64,
}

#[derive(Clone)]
pub struct Shared {
    pub settings: Arc<RwLock<Settings>>,
    pub history: History,
    pub audio: AudioService,
    pub overlay: Overlay,
    pub status: Arc<Mutex<Status>>,
    pub repaint: egui::Context,
    pub meeting: crate::meeting::Session,
}

impl Shared {
    fn update(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock());
        self.repaint.request_repaint();
    }
}

const TAP_THRESHOLD: Duration = Duration::from_millis(350);

pub fn spawn(shared: Shared, hk_rx: Receiver<HotkeyEvent>, cmd_rx: Receiver<EngineCmd>) {
    std::thread::Builder::new()
        .name("engine".into())
        .spawn(move || run(shared, hk_rx, cmd_rx))
        .expect("thread do motor");
}

fn run(shared: Shared, hk_rx: Receiver<HotkeyEvent>, cmd_rx: Receiver<EngineCmd>) {
    let (done_tx, done_rx) = unbounded::<()>();
    let last_audio: Arc<Mutex<Option<LastAudio>>> = Arc::new(Mutex::new(None));
    let mut state = State::Idle;

    loop {
        select! {
            recv(hk_rx) -> ev => {
                let Ok(ev) = ev else { break };
                state = on_hotkey(&shared, state, ev, &done_tx, &last_audio);
            }
            recv(cmd_rx) -> cmd => {
                if let Ok(EngineCmd::RetryLast) = cmd {
                    if matches!(state, State::Idle) {
                        retry_last(&shared, &last_audio, &done_tx);
                        state = State::Processing(Arc::new(AtomicBool::new(false)));
                    }
                }
            }
            recv(done_rx) -> _ => {
                if matches!(state, State::Processing(_)) {
                    state = State::Idle;
                    shared.update(|s| s.phase = UiPhase::Idle);
                }
            }
            default(Duration::from_millis(200)) => {
                if let State::Recording(rec) = &state {
                    let max = shared.settings.read().max_recording_secs.max(10) as u64;
                    if rec.started.elapsed() > Duration::from_secs(max) {
                        let State::Recording(rec) = std::mem::replace(&mut state, State::Idle) else { unreachable!() };
                        state = stop_and_process(&shared, rec, &done_tx, &last_audio);
                    }
                }
            }
        }
    }
}

fn on_hotkey(
    shared: &Shared,
    state: State,
    ev: HotkeyEvent,
    done_tx: &Sender<()>,
    last_audio: &Arc<Mutex<Option<LastAudio>>>,
) -> State {
    if let HotkeyEvent::Captured(keys) = ev {
        shared.update(|s| s.captured_hotkey = Some(keys));
        return state;
    }
    if let HotkeyEvent::Meeting = ev {
        let state = if matches!(state, State::Recording(_)) { cancel(shared, "") } else { state };
        toggle_meeting(shared);
        return state;
    }
    match state {
        State::Idle => match ev {
            HotkeyEvent::DictateDown => start(shared, Mode::Dictate),
            HotkeyEvent::CommandDown => start(shared, Mode::Command),
            _ => State::Idle,
        },
        State::Recording(mut rec) => match ev {
            HotkeyEvent::DictateUp | HotkeyEvent::CommandUp if !rec.locked => {
                let tap = rec.started.elapsed() < TAP_THRESHOLD;
                if tap && shared.settings.read().tap_to_lock {
                    rec.locked = true;
                    set_recording_overlay(shared, &rec);
                    State::Recording(rec)
                } else {
                    stop_and_process(shared, rec, done_tx, last_audio)
                }
            }
            HotkeyEvent::Lock => {
                rec.locked = true;
                set_recording_overlay(shared, &rec);
                State::Recording(rec)
            }
            HotkeyEvent::CommandDown if !rec.locked => {
                // Ctrl+Win virou Ctrl+Win+Alt: troca para o modo comando.
                rec.mode = Mode::Command;
                set_recording_overlay(shared, &rec);
                State::Recording(rec)
            }
            HotkeyEvent::DictateDown | HotkeyEvent::CommandDown if rec.locked => {
                stop_and_process(shared, rec, done_tx, last_audio)
            }
            HotkeyEvent::Cancel => cancel(shared, "Gravação cancelada."),
            HotkeyEvent::Interrupted if rec.started.elapsed() < Duration::from_millis(900) && !rec.locked => {
                // Era um atalho do sistema (ex.: Ctrl+Win+D), não um ditado.
                cancel(shared, "")
            }
            _ => State::Recording(rec),
        },
        State::Processing(flag) => {
            if let HotkeyEvent::Cancel = ev {
                flag.store(true, Ordering::SeqCst);
                hotkey::set_recording(false);
                shared.overlay.set(Phase::Hidden);
                shared.update(|s| s.notice = Some("Processamento cancelado.".into()));
            }
            State::Processing(flag)
        }
    }
}

pub fn toggle_meeting(shared: &Shared) {
    let (recording, active) = {
        let l = shared.meeting.lock();
        (l.recording, l.active())
    };
    if recording {
        crate::meeting::stop(&shared.meeting);
        shared.overlay.notice("Reunião encerrada, resumindo…");
    } else if active {
        shared.overlay.notice("A reunião anterior ainda está sendo resumida");
    } else {
        crate::meeting::start(&shared.meeting, shared.overlay.clone(), shared.repaint.clone());
    }
    shared.repaint.request_repaint();
}

fn set_recording_overlay(shared: &Shared, rec: &Rec) {
    shared.overlay.set(Phase::Recording { locked: rec.locked, command: rec.mode == Mode::Command });
}

fn start(shared: &Shared, mode: Mode) -> State {
    let settings = shared.settings.read().clone();
    if let Err(e) = shared.audio.begin(settings.microphone.clone()) {
        shared.overlay.set(Phase::Error);
        shared.update(|s| s.last_error = Some(format!("Microfone: {e:#}")));
        return State::Idle;
    }
    hotkey::set_recording(true);
    let use_ctx = settings.use_context;
    let (ctx_tx, ctx_rx) = crossbeam_channel::bounded(1);
    let ctx = std::thread::spawn(move || {
        let c = context::capture(use_ctx, Duration::from_millis(700));
        let _ = ctx_tx.send(c.clone());
        c
    });
    providers::prewarm(&settings);
    let overlay = shared.overlay.clone();
    let mut live = LiveSession::start(&settings, shared.audio.tap(), move |t| overlay.set_preview(t));
    // Ditados longos em trechos já são formatados enquanto o usuário fala.
    if let Some(l) = live.as_mut()
        && mode == Mode::Dictate
        && settings.llm_provider != LlmProvider::None
        && let Some(segments) = l.segments.take()
    {
        l.formatter = crate::livefmt::LiveFormatter::start(settings.clone(), ctx_rx, segments);
    }
    let rec = Rec { mode, locked: false, started: Instant::now(), ctx, live };
    set_recording_overlay(shared, &rec);
    shared.update(|s| {
        s.phase = UiPhase::Recording;
        s.notice = None;
    });
    State::Recording(rec)
}

fn cancel(shared: &Shared, notice: &str) -> State {
    let _ = shared.audio.end();
    hotkey::set_recording(false);
    shared.overlay.set(Phase::Hidden);
    let notice = (!notice.is_empty()).then(|| notice.to_string());
    shared.update(|s| {
        s.phase = UiPhase::Idle;
        s.notice = notice;
    });
    State::Idle
}

fn stop_and_process(
    shared: &Shared,
    mut rec: Rec,
    done_tx: &Sender<()>,
    last_audio: &Arc<Mutex<Option<LastAudio>>>,
) -> State {
    hotkey::set_recording(false);
    // O streaming lê o buffer do microfone, então para antes de `end` esvaziá-lo.
    let live = rec.live.take().and_then(LiveSession::stop);
    let recording = shared.audio.end();
    let Some(recording) = recording.filter(|r| r.duration_ms >= 300) else {
        shared.overlay.set(Phase::Hidden);
        shared.update(|s| s.phase = UiPhase::Idle);
        return State::Idle;
    };
    // Silêncio total (mic mudo ou desconectado): não gasta uma chamada de API.
    if recording.peak < 0.004 {
        shared.overlay.set(Phase::Error);
        shared.update(|s| {
            s.phase = UiPhase::Idle;
            s.last_error = Some("Nenhum som captado. Verifique o microfone selecionado.".into());
        });
        return State::Idle;
    }

    shared.overlay.set(Phase::Processing);
    shared.update(|s| s.phase = UiPhase::Processing);
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let shared2 = shared.clone();
    let done = done_tx.clone();
    let last_audio = last_audio.clone();
    let mode = rec.mode;
    std::thread::spawn(move || {
        let mut ctx = rec.ctx.join().unwrap_or_default();
        if mode == Mode::Command && ctx.selected.trim().is_empty() && !ctx.is_password {
            if let Some(sel) = insert::copy_selection() {
                ctx.selected = sel;
            }
        }
        let wav = recording.to_wav();
        let settings = shared2.settings.read().clone();
        if settings.keep_last_audio {
            let _ = std::fs::write(data_dir().join("ultima-gravacao.wav"), &wav);
        }
        *last_audio.lock() = Some(LastAudio {
            wav: wav.clone(),
            ctx: ctx.clone(),
            mode,
            duration_ms: recording.duration_ms,
        });
        let result = run_pipeline(&shared2, &settings, &wav, &ctx, mode, recording.duration_ms, &flag, live);
        if !flag.load(Ordering::SeqCst) {
            match result {
                Ok(Some(text)) => {
                    let ins = match settings.insert_method {
                        InsertMethod::Paste => insert::paste(&text),
                        InsertMethod::Type => insert::type_text(&text),
                    };
                    let fg = context::foreground();
                    log::info!(
                        "{} inserido ({} caracteres, {} ms de áudio) em {} — foco agora: {} \"{}\"",
                        mode.id(),
                        text.chars().count(),
                        recording.duration_ms,
                        if ctx.app.is_empty() { "?" } else { &ctx.app },
                        fg.app,
                        fg.title
                    );
                    match ins {
                        Ok(()) => {
                            shared2.overlay.set(Phase::Success);
                            if mode == Mode::Dictate && settings.learn_corrections && !ctx.is_password {
                                crate::learn::watch(shared2.clone(), text.clone());
                            }
                        }
                        Err(e) => {
                            log::error!("inserção: {e:#}");
                            shared2.overlay.set(Phase::Error);
                            shared2.update(|s| s.last_error = Some(format!("Inserção: {e:#}")));
                        }
                    }
                    shared2.update(|s| {
                        s.last_text = Some(text);
                        s.history_gen += 1;
                    });
                }
                Ok(None) => {
                    shared2.overlay.set(Phase::Hidden);
                    if mode == Mode::Command && ctx.selected.trim().is_empty() {
                        shared2.update(|s| s.notice = Some("Modo comando: selecione o texto que deseja editar e tente de novo.".into()));
                    }
                }
                Err(e) => {
                    log::error!("pipeline: {e:#}");
                    shared2.overlay.set(Phase::Error);
                    shared2.update(|s| s.last_error = Some(format!("{e:#}")));
                }
            }
        }
        let _ = done.send(());
    });
    State::Processing(cancel)
}

/// ASR → LLM → snippets → ajuste de espaçamento. Grava no histórico.
/// Resultado do processamento de um áudio (sem efeitos colaterais).
pub struct Processed {
    pub raw: String,
    pub text: String,
    pub warning: Option<String>,
    pub single_pass: bool,
    /// Quem transcreveu (para o histórico).
    pub asr_label: String,
}

/// Áudio → texto final: ASR → LLM → atalhos de texto → ajuste de espaçamento.
/// Função pura (não insere nem grava histórico) para ser reutilizada nos testes.
/// `live` é a transcrição feita durante a fala; se falhar, o áudio completo é transcrito aqui.
pub fn process(
    settings: &Settings,
    wav: &[u8],
    ctx: &AppContext,
    mode: Mode,
    live: Option<PendingStream>,
) -> anyhow::Result<Option<Processed>> {
    let language = (settings.language != "auto").then_some(settings.language.as_str());
    let style = settings.style_for(&ctx.app, &ctx.title);
    let mut warning = None;
    let mut asr_label = format!("{:?}:{}", settings.asr_provider, settings.asr_model());
    let mut live_format = None;
    let mut streamed = None;
    if let Some(mut l) = live {
        let label = l.label.clone();
        let formatter = l.formatter.take();
        let hint = prompts::asr_hint(settings, ctx);
        let input = AsrInput { wav, language, prompt: &hint };
        match finish_live(settings, l, &input) {
            Ok(Some(Live::Stream(text))) => {
                live_format = formatter;
                streamed = Some((label, text));
            }
            Ok(Some(Live::Backup(text))) => streamed = Some((format!("{asr_label} (reserva)"), text)),
            Ok(None) => log::info!("transcrevendo a gravação completa"),
            Err(e) => return Err(e),
        }
    }

    let single_pass = streamed.is_none()
        && mode == Mode::Dictate
        && settings.asr_provider == AsrProvider::Gemini
        && settings.llm_provider == LlmProvider::Gemini;

    let (raw, mut text) = if single_pass {
        let sys = prompts::gemini_single_pass_system(settings, style);
        let user = prompts::gemini_single_pass_user(settings, ctx);
        let out = prompts::clean_output(&providers::gemini_audio(settings, wav, &sys, &user)?);
        asr_label = format!("Gemini (1 passo):{}", settings.asr_model());
        (out.clone(), out)
    } else {
        let raw = match streamed {
            Some((label, text)) => {
                asr_label = label;
                text
            }
            None => {
                let hint = prompts::asr_hint(settings, ctx);
                providers::transcribe(settings, &AsrInput { wav, language, prompt: &hint })?
            }
        };
        if raw.trim().is_empty() {
            return Ok(None);
        }
        let text = match (mode, settings.llm_provider) {
            (Mode::Dictate, LlmProvider::None) => textfix::tidy_raw(&raw),
            (Mode::Dictate, _) if skips_format(settings, &asr_label, style) => {
                log::info!("texto do {asr_label} já veio pronto; formatação dispensada");
                textfix::tidy_raw(&raw)
            }
            (Mode::Dictate, _) => match live_format.and_then(|f| f.finish(&raw)).map(Ok).unwrap_or_else(|| {
                format_dictation(settings, ctx, style, &raw, None)
            }) {
                Ok(out) => out,
                Err(e) => {
                    // Melhor entregar o texto bruto do que nada.
                    warning = Some(format!("Formatação indisponível, texto inserido sem ajustes: {e:#}"));
                    raw.clone()
                }
            },
            (Mode::Command, LlmProvider::None) => {
                anyhow::bail!("O modo comando precisa de um modelo de linguagem configurado.")
            }
            (Mode::Command, _) => {
                let sys = prompts::command_system();
                // Sem seleção, só seguimos se o comando pedir um texto novo ("escreva um e-mail…").
                // Pedidos de edição sem texto não inserem nada (o app avisa o usuário).
                let needs_selection = ctx.selected.trim().is_empty()
                    && providers::complete(settings, prompts::command_kind_system(), &raw)
                        .map(|k| k.to_uppercase().contains("EDIT"))
                        .unwrap_or(false);
                if needs_selection {
                    String::new()
                } else {
                    let user = prompts::command_user(settings, ctx, &raw);
                    let out = prompts::clean_output(&providers::complete(settings, &sys, &user)?);
                    if out.contains("NO_SELECTION") { String::new() } else { out }
                }
            }
        };
        (raw, text)
    };

    if text.trim().is_empty() {
        return Ok(None);
    }
    // No modo de 1 passo do Gemini não há transcrição separada para saber o que foi ditado.
    let spoken = if single_pass { "" } else { raw.as_str() };
    text = textfix::polish(&text, spoken, ctx, style, mode == Mode::Dictate);
    text = apply_snippets(&text, settings);
    if mode == Mode::Dictate && ctx.selected.is_empty() {
        text = fix_leading_space(&ctx.before, &text);
    }
    Ok(Some(Processed { raw, text, warning, single_pass, asr_label }))
}

/// Se o texto final do streaming em tempo real não chegou até aqui, o servidor está para
/// trás (às vezes fica segundos atrás do tempo real): a gravação inteira passa a ser
/// transcrita em paralelo e vale o que chegar primeiro.
const BACKUP_AFTER: Duration = Duration::from_millis(1500);

enum Live {
    Stream(String),
    /// Transcrição da gravação inteira, que chegou antes do streaming.
    Backup(String),
}

/// Espera o texto do streaming. `Ok(None)`: o streaming falhou antes da reserva começar
/// e o chamador transcreve a gravação inteira como sempre.
fn finish_live(settings: &Settings, live: PendingStream, input: &AsrInput) -> anyhow::Result<Option<Live>> {
    let is_account = |e: &anyhow::Error| e.downcast_ref::<providers::AccountProblem>().is_some();
    let realtime = live.realtime();
    let label = live.label.clone();
    let (tx, rx) = unbounded::<(bool, anyhow::Result<String>)>();
    let stream_tx = tx.clone();
    std::thread::Builder::new().name("stream-finish".into()).spawn(move || {
        let _ = stream_tx.send((true, live.finish()));
    })?;
    let first = if realtime { rx.recv_timeout(BACKUP_AFTER).ok() } else { rx.recv().ok() };
    match first {
        Some((_, Ok(text))) => return Ok(Some(Live::Stream(text))),
        // Sem créditos ou chave recusada: a gravação inteira falharia do mesmo jeito.
        Some((_, Err(e))) if is_account(&e) => return Err(e),
        Some((_, Err(_))) => return Ok(None),
        None => {}
    }
    log::info!("{label} demorando; transcrevendo a gravação completa em paralelo");
    let (settings, wav, language, prompt) =
        (settings.clone(), input.wav.to_vec(), input.language.map(String::from), input.prompt.to_string());
    std::thread::Builder::new().name("asr-backup".into()).spawn(move || {
        let input = AsrInput { wav: &wav, language: language.as_deref(), prompt: &prompt };
        let _ = tx.send((false, providers::transcribe(&settings, &input)));
    })?;
    let mut last_err = None;
    for _ in 0..2 {
        match rx.recv() {
            Ok((true, Ok(text))) => return Ok(Some(Live::Stream(text))),
            Ok((false, Ok(text))) => {
                log::info!("a transcrição de reserva chegou antes do {label}");
                return Ok(Some(Live::Backup(text)));
            }
            Ok((_, Err(e))) if is_account(&e) => return Err(e),
            Ok((_, Err(e))) => last_err = Some(e),
            Err(_) => break,
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("transcrição interrompida")))
}

/// O reconhecedor já entregou o texto pronto? O Gemini Live no modo SMART pontua, tira
/// vícios de fala e aplica autocorreções; a IA de formatação só muda algo quando o estilo
/// pede outro tom ou outra forma.
fn skips_format(settings: &Settings, asr_label: &str, style: crate::settings::Style) -> bool {
    use crate::settings::Style;
    settings.skip_format_when_clean
        && asr_label.starts_with("Gemini Live")
        && matches!(style, Style::Default | Style::Casual)
}

/// Formata um ditado com o modelo de linguagem. O raciocínio dos modelos locais só é usado
/// quando há autocorreção ou enumeração (`think` força um modo, para comparações).
/// Saídas quebradas são refeitas sem raciocínio e, em último caso, viram a transcrição limpa.
pub fn format_dictation(
    settings: &Settings,
    ctx: &AppContext,
    style: crate::settings::Style,
    raw: &str,
    think: Option<bool>,
) -> anyhow::Result<String> {
    let sys = prompts::dictation_system(settings, style);
    let user = prompts::dictation_user(settings, ctx, &textfix::tidy_raw(raw));
    let think = think.unwrap_or_else(|| {
        textfix::needs_reasoning(raw) && raw.split_whitespace().count() <= textfix::REASONING_MAX_WORDS
    });
    let call = |think| providers::complete_with(settings, &sys, &user, think).map(|o| prompts::clean_output(&o));
    let mut out = call(think)?;
    if think && textfix::looks_broken(raw, &out) {
        log::warn!("a formatação com raciocínio saiu quebrada; repetindo sem raciocínio");
        out = call(false)?;
    }
    if textfix::looks_broken(raw, &out) {
        log::warn!("a formatação saiu quebrada; usando a transcrição limpa");
        out = textfix::tidy_raw(raw);
    }
    Ok(out)
}

/// Processa e grava no histórico.
#[allow(clippy::too_many_arguments)]
fn run_pipeline(
    shared: &Shared,
    settings: &Settings,
    wav: &[u8],
    ctx: &AppContext,
    mode: Mode,
    duration_ms: i64,
    cancel: &AtomicBool,
    live: Option<PendingStream>,
) -> anyhow::Result<Option<String>> {
    let t0 = Instant::now();
    let Some(p) = process(settings, wav, ctx, mode, live)? else { return Ok(None) };
    if cancel.load(Ordering::SeqCst) {
        return Ok(None);
    }
    let latency = t0.elapsed().as_millis() as i64;
    let llm_label = if p.single_pass {
        "gemini (1 passo)".to_string()
    } else {
        format!("{:?}:{}", settings.llm_provider, settings.llm_model())
    };
    shared.history.add(
        &ctx.app,
        &ctx.title,
        mode.id(),
        &p.raw,
        &p.text,
        duration_ms,
        latency,
        &p.asr_label,
        &llm_label,
    );
    if let Some(w) = p.warning {
        shared.update(|s| s.notice = Some(w));
    }
    Ok(Some(p.text))
}

fn retry_last(shared: &Shared, last_audio: &Arc<Mutex<Option<LastAudio>>>, done_tx: &Sender<()>) {
    let Some(last) = last_audio.lock().as_ref().map(|l| (l.wav.clone(), l.ctx.clone(), l.mode, l.duration_ms)) else {
        shared.update(|s| s.notice = Some("Ainda não há gravação para reenviar.".into()));
        let _ = done_tx.send(());
        return;
    };
    let shared2 = shared.clone();
    let done = done_tx.clone();
    shared.update(|s| s.phase = UiPhase::Processing);
    std::thread::spawn(move || {
        let (wav, ctx, mode, duration) = last;
        let settings = shared2.settings.read().clone();
        let flag = AtomicBool::new(false);
        match run_pipeline(&shared2, &settings, &wav, &ctx, mode, duration, &flag, None) {
            Ok(Some(text)) => {
                let _ = insert::set_text(&text);
                shared2.update(|s| {
                    s.last_text = Some(text);
                    s.history_gen += 1;
                    s.notice = Some("Reprocessado e copiado para a área de transferência.".into());
                });
            }
            Ok(None) => shared2.update(|s| s.notice = Some("Nenhuma fala reconhecida.".into())),
            Err(e) => shared2.update(|s| s.last_error = Some(format!("{e:#}"))),
        }
        let _ = done.send(());
    });
}

/// Expande atalhos de texto (case-insensitive).
pub fn apply_snippets(text: &str, settings: &Settings) -> String {
    // Se o ditado inteiro era só o gatilho, entrega a expansão sem a pontuação/maiúscula acrescentadas.
    let bare = text.trim().trim_end_matches(['.', '!', '?']).trim();
    if let Some(sn) = settings.snippets.iter().find(|sn| !sn.trigger.trim().is_empty() && sn.trigger.trim().to_lowercase() == bare.to_lowercase()) {
        return sn.expansion.clone();
    }
    let mut out = text.to_string();
    for sn in &settings.snippets {
        let trig = sn.trigger.trim();
        if trig.is_empty() {
            continue;
        }
        let lower = out.to_lowercase();
        let tl = trig.to_lowercase();
        if lower.len() != out.len() {
            out = out.replace(trig, &sn.expansion);
            continue;
        }
        let mut result = String::with_capacity(out.len());
        let mut i = 0;
        while let Some(pos) = lower[i..].find(&tl) {
            let start = i + pos;
            let end = start + tl.len();
            let before_ok = start == 0 || !out[..start].chars().next_back().is_some_and(char::is_alphanumeric);
            let after_ok = end >= out.len() || !out[end..].chars().next().is_some_and(char::is_alphanumeric);
            result.push_str(&out[i..start]);
            if before_ok && after_ok {
                result.push_str(&sn.expansion);
            } else {
                result.push_str(&out[start..end]);
            }
            i = end;
        }
        result.push_str(&out[i..]);
        out = result;
    }
    out
}

/// Garante um espaço entre o texto que já estava no campo e o novo texto.
fn fix_leading_space(before: &str, text: &str) -> String {
    let Some(last) = before.chars().next_back() else { return text.to_string() };
    let first = text.chars().next().unwrap_or(' ');
    if !last.is_whitespace() && !"([{\"'/-".contains(last) && (first.is_alphanumeric() || "([{\"'".contains(first)) {
        format!(" {text}")
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Snippet;

    #[test]
    fn snippets_expand_whole_words() {
        let mut s = Settings::default();
        s.snippets = vec![Snippet { trigger: "meu email".into(), expansion: "a@b.com".into() }];
        assert_eq!(apply_snippets("Envie para Meu Email.", &s), "Envie para a@b.com.");
        assert_eq!(apply_snippets("meu emails", &s), "meu emails");
        assert_eq!(apply_snippets("Meu email.", &s), "a@b.com");
    }

    #[test]
    fn leading_space() {
        assert_eq!(fix_leading_space("Olá", "mundo"), " mundo");
        assert_eq!(fix_leading_space("Olá ", "mundo"), "mundo");
        assert_eq!(fix_leading_space("", "mundo"), "mundo");
        assert_eq!(fix_leading_space("(", "mundo"), "mundo");
    }

    /// Streaming que só entrega o texto depois de `delay`.
    struct Slow(Duration, &'static str);

    impl crate::stream::AsrStream for Slow {
        fn push(&mut self, _: &[f32]) {}
        fn finish(self: Box<Self>) -> anyhow::Result<String> {
            std::thread::sleep(self.0);
            Ok(self.1.into())
        }
    }

    /// Servidor de transcrição falso (uma requisição).
    fn fake_asr(text: &'static str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let Ok((mut tcp, _)) = listener.accept() else { return };
            let mut req = Vec::new();
            let mut buf = [0u8; 8192];
            // Lê cabeçalhos e corpo (Content-Length).
            loop {
                let n = tcp.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
                let head = String::from_utf8_lossy(&req);
                if let Some(end) = head.find("\r\n\r\n") {
                    let len = head[..end]
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                        .unwrap_or(0);
                    if req.len() >= end + 4 + len {
                        break;
                    }
                }
            }
            let body = format!(r#"{{"text":"{text}"}}"#);
            let _ = write!(tcp, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        });
        url
    }

    fn settings_with(url: String) -> Settings {
        let mut s = Settings::default();
        s.asr_provider = AsrProvider::Custom;
        s.custom_asr_url = url;
        s
    }

    fn wav() -> Vec<u8> {
        crate::audio::Recording { samples: vec![0.0; 1600], duration_ms: 100, peak: 1.0 }.to_wav()
    }

    #[test]
    fn slow_realtime_stream_loses_to_backup() {
        let s = settings_with(fake_asr("reserva"));
        let wav = wav();
        let input = AsrInput { wav: &wav, language: None, prompt: "" };
        let live = PendingStream::new(Box::new(Slow(Duration::from_secs(4), "streaming")), "Gemini Live:x".into());
        let t0 = Instant::now();
        let r = finish_live(&s, live, &input).unwrap();
        assert!(matches!(r, Some(Live::Backup(ref t)) if t == "reserva"));
        assert!(t0.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn fast_realtime_stream_wins() {
        let s = settings_with(fake_asr("reserva"));
        let wav = wav();
        let input = AsrInput { wav: &wav, language: None, prompt: "" };
        let live = PendingStream::new(Box::new(Slow(Duration::from_millis(100), "streaming")), "Gemini Live:x".into());
        let r = finish_live(&s, live, &input).unwrap();
        assert!(matches!(r, Some(Live::Stream(ref t)) if t == "streaming"));
    }

    #[test]
    fn chunked_stream_has_no_backup() {
        // Os trechos nas pausas não têm reserva: o servidor falso nem é chamado.
        let s = settings_with("http://127.0.0.1:9/v1".into());
        let wav = wav();
        let input = AsrInput { wav: &wav, language: None, prompt: "" };
        let live = PendingStream::new(Box::new(Slow(Duration::from_millis(1800), "trechos")), "Local (trechos):x".into());
        let r = finish_live(&s, live, &input).unwrap();
        assert!(matches!(r, Some(Live::Stream(ref t)) if t == "trechos"));
    }
}
