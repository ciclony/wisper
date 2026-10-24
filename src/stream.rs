//! Transcrição durante a fala, para o texto estar pronto quase no instante em que o
//! usuário solta a tecla (como os apps analisados fazem com seus servidores):
//! - **Gemini Live** (`gemini-3.5-transcribe-live`): WebSocket com PCM em tempo real;
//! - **OpenAI Realtime** (sessão de transcrição): WebSocket com PCM em tempo real;
//! - **trechos nas pausas** (Whisper local, Groq, servidor compatível): um detector de voz
//!   corta o áudio nas pausas e cada trecho é transcrito enquanto o usuário continua falando.
//!
//! Qualquer falha aqui não perde o ditado: o motor volta a transcrever a gravação inteira.

use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, bail};
use base64::Engine as _;
use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded, unbounded};
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::handshake::client::Request;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use crate::audio::{LiveTap, Recording, StreamResampler, TARGET_RATE};
use crate::livefmt::LiveFormatter;
use crate::providers::{self, AsrInput};
use crate::settings::{AsrProvider, Settings};

pub const GEMINI_LIVE_MODEL: &str = "gemini-3.5-transcribe-live";
pub const OPENAI_REALTIME_MODEL: &str = "gpt-live-transcribe";

/// Quanto esperar pelo texto final depois de soltar a tecla. Normalmente ele chega em
/// menos de 1 s; quando o servidor se atrasa (às vezes fica para trás do tempo real e não
/// fecha o turno), vale mais transcrever a gravação inteira do que continuar esperando.
const FINISH_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

/// Uma transcrição em andamento.
pub trait AsrStream: Send {
    /// Amostras novas (mono, 16 kHz). Nunca bloqueia.
    fn push(&mut self, samples: &[f32]);
    /// Fim da fala: devolve a transcrição completa.
    fn finish(self: Box<Self>) -> anyhow::Result<String>;
    /// O que já foi reconhecido até agora (para mostrar durante a gravação).
    fn preview(&self) -> String {
        String::new()
    }
}

/// Abre o streaming adequado ao provedor de voz configurado.
/// `None` quando o streaming está desligado ou não se aplica.
pub fn open(settings: &Settings) -> Option<(Box<dyn AsrStream>, String)> {
    open_with_segments(settings).map(|(stream, label, _)| (stream, label))
}

/// Texto de cada trecho transcrito, na ordem.
pub type Segments = Receiver<String>;

/// Como `open`, e para o streaming em trechos também devolve o texto de cada trecho assim
/// que é transcrito (o canal fecha no fim da fala), para a formatação durante a fala.
pub fn open_with_segments(settings: &Settings) -> Option<(Box<dyn AsrStream>, String, Option<Segments>)> {
    if !settings.stream_audio {
        return None;
    }
    match settings.asr_provider {
        AsrProvider::Local | AsrProvider::Groq | AsrProvider::Custom => {
            let label = format!("{:?} (trechos):{}", settings.asr_provider, settings.asr_model());
            let (tx, rx) = unbounded();
            Some((Box::new(Chunked::start(settings.clone(), Some(tx))), label, Some(rx)))
        }
        _ => open_ws(settings).map(|(stream, label)| (stream, label, None)),
    }
}

fn open_ws(settings: &Settings) -> Option<(Box<dyn AsrStream>, String)> {
    match settings.asr_provider {
        AsrProvider::Gemini => {
            let key = settings.secret("gemini")?;
            let proto = GeminiLive::new(key, settings);
            Some((ws_stream(proto), format!("Gemini Live:{GEMINI_LIVE_MODEL}")))
        }
        AsrProvider::OpenAI => {
            let key = settings.secret("openai")?;
            let proto = OpenAiRealtime::new(key, settings);
            Some((ws_stream(proto), format!("OpenAI Realtime:{OPENAI_REALTIME_MODEL}")))
        }
        _ => None,
    }
}

// ------------------------------------------------------------------ sessão do motor

/// Alimenta o streaming com o microfone enquanto o usuário fala.
pub struct LiveSession {
    stop: Arc<AtomicBool>,
    feeder: Option<JoinHandle<Box<dyn AsrStream>>>,
    label: String,
    /// Texto de cada trecho, para a formatação durante a fala.
    pub segments: Option<Receiver<String>>,
    pub formatter: Option<LiveFormatter>,
}

/// Streaming que já recebeu todo o áudio e só aguarda o texto final.
pub struct PendingStream {
    stream: Box<dyn AsrStream>,
    pub label: String,
    stopped_at: Instant,
    pub formatter: Option<LiveFormatter>,
}

impl LiveSession {
    /// `on_preview` recebe a transcrição parcial sempre que ela muda.
    pub fn start(settings: &Settings, mut tap: LiveTap, on_preview: impl Fn(&str) + Send + 'static) -> Option<Self> {
        let (mut stream, label, segments) = open_with_segments(settings)?;
        log::info!("streaming iniciado: {label}");
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let feeder = std::thread::Builder::new()
            .name("stream-feed".into())
            .spawn(move || {
                let mut shown = String::new();
                loop {
                    let done = flag.load(Ordering::SeqCst);
                    let samples = tap.read();
                    if !samples.is_empty() {
                        stream.push(&samples);
                    }
                    let preview = stream.preview();
                    if preview != shown {
                        on_preview(&preview);
                        shown = preview;
                    }
                    if done {
                        return stream;
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
            })
            .ok()?;
        Some(Self { stop, feeder: Some(feeder), label, segments, formatter: None })
    }

    /// Para de ler o microfone (chamar antes de `AudioService::end`, que esvazia o buffer).
    pub fn stop(mut self) -> Option<PendingStream> {
        self.stop.store(true, Ordering::SeqCst);
        let stream = self.feeder.take()?.join().ok()?;
        Some(PendingStream {
            stream,
            label: std::mem::take(&mut self.label),
            stopped_at: Instant::now(),
            formatter: self.formatter.take(),
        })
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        // Cancelado: o alimentador termina e, ao soltar o streaming, a conexão é fechada.
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl PendingStream {
    /// Para os autotestes, que alimentam o streaming sem microfone.
    pub fn new(stream: Box<dyn AsrStream>, label: String) -> Self {
        Self { stream, label, stopped_at: Instant::now(), formatter: None }
    }

    /// Transcrição em tempo real pelo servidor (Gemini Live, OpenAI Realtime), cujo texto
    /// final costuma chegar em menos de 1 s; os trechos nas pausas demoram o que precisarem.
    pub fn realtime(&self) -> bool {
        self.label.starts_with("Gemini Live") || self.label.starts_with("OpenAI Realtime")
    }

    pub fn finish(self) -> anyhow::Result<String> {
        let label = self.label.clone();
        let since = self.stopped_at;
        let r = self.stream.finish();
        match &r {
            Ok(t) => log::info!(
                "streaming {label}: texto final {} ms após soltar a tecla ({} caracteres)",
                since.elapsed().as_millis(),
                t.chars().count()
            ),
            Err(e) => log::warn!("streaming {label} falhou: {e:#}"),
        }
        r
    }
}

// ------------------------------------------------------------------ WebSocket

/// Um protocolo de transcrição em tempo real sobre WebSocket.
trait Protocol: Send + 'static {
    fn name(&self) -> &'static str;
    fn request(&self) -> anyhow::Result<Request>;
    /// Mensagens enviadas logo após conectar.
    fn setup(&mut self) -> Vec<String>;
    /// O servidor já aceita áudio?
    fn ready(&self) -> bool;
    /// Mensagens enviadas uma vez, quando o servidor fica pronto (antes do primeiro áudio).
    fn begin(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// Mensagem com um bloco de áudio (16 kHz).
    fn audio(&mut self, samples: &[f32]) -> String;
    /// Mensagens de fim de fala.
    fn end(&mut self) -> Vec<String>;
    /// Trata uma mensagem do servidor; `Some(texto)` quando a transcrição terminou.
    fn on_message(&mut self, msg: &Value, ending: bool) -> anyhow::Result<Option<String>>;
    /// Chamado a cada volta do laço (mesmo sem mensagens): `Some(texto)` quando terminou.
    fn poll(&mut self) -> Option<String> {
        None
    }
    /// Transcrição parcial mais recente, se o serviço envia.
    fn preview(&self) -> Option<&str> {
        None
    }
}

enum Input {
    Audio(Vec<f32>),
    End,
}

struct WsStream {
    tx: Sender<Input>,
    result: Receiver<anyhow::Result<String>>,
    preview: Arc<parking_lot::Mutex<String>>,
}

impl AsrStream for WsStream {
    fn push(&mut self, samples: &[f32]) {
        let _ = self.tx.send(Input::Audio(samples.to_vec()));
    }

    fn finish(self: Box<Self>) -> anyhow::Result<String> {
        let _ = self.tx.send(Input::End);
        self.result
            .recv_timeout(FINISH_TIMEOUT)
            .map_err(|_| anyhow!("tempo esgotado esperando a transcrição em tempo real"))?
    }

    fn preview(&self) -> String {
        self.preview.lock().clone()
    }
}

fn ws_stream(proto: impl Protocol) -> Box<dyn AsrStream> {
    let (tx, rx) = unbounded();
    let (rtx, rrx) = bounded(1);
    let name = proto.name();
    let preview = Arc::new(parking_lot::Mutex::new(String::new()));
    let shared = preview.clone();
    let _ = std::thread::Builder::new().name(format!("ws-{name}")).spawn(move || {
        let r = ws_worker(proto, rx, &shared);
        let _ = rtx.send(r);
    });
    Box::new(WsStream { tx, result: rrx, preview })
}

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

fn connect(request: Request) -> anyhow::Result<Ws> {
    let uri = request.uri().clone();
    let host = uri.host().context("endereço sem host")?.to_string();
    let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("ws") { 80 } else { 443 });
    let addr = (host.as_str(), port)
        .to_socket_addrs()
        .with_context(|| format!("não foi possível resolver {host}"))?
        .next()
        .context("endereço não encontrado")?;
    let tcp = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).with_context(|| format!("sem conexão com {host}"))?;
    tcp.set_nodelay(true).ok();
    tcp.set_read_timeout(Some(CONNECT_TIMEOUT)).ok();
    tcp.set_write_timeout(Some(CONNECT_TIMEOUT)).ok();
    let (ws, _) = tungstenite::client_tls_with_config(request, tcp, None, None).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(e) => anyhow!("{e}"),
        tungstenite::HandshakeError::Interrupted(_) => anyhow!("conexão interrompida"),
    })?;
    // Depois do handshake, leituras curtas para intercalar envio e recebimento.
    let tcp = match ws.get_ref() {
        MaybeTlsStream::Plain(s) => s,
        MaybeTlsStream::NativeTls(s) => s.get_ref(),
        _ => bail!("tipo de conexão inesperado"),
    };
    tcp.set_read_timeout(Some(Duration::from_millis(15))).ok();
    Ok(ws)
}

fn would_block(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if matches!(io.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
}

fn ws_worker(
    mut proto: impl Protocol,
    rx: Receiver<Input>,
    preview: &parking_lot::Mutex<String>,
) -> anyhow::Result<String> {
    let t0 = Instant::now();
    let mut ws = connect(proto.request()?).with_context(|| format!("{}: conexão", proto.name()))?;
    log::info!("{}: conectado em {} ms", proto.name(), t0.elapsed().as_millis());
    for m in proto.setup() {
        ws.send(Message::text(m))?;
    }
    // Blocos de ~100 ms, o tamanho recomendado pelos dois serviços.
    const BLOCK: usize = TARGET_RATE as usize / 10;
    let mut pending: Vec<f32> = Vec::new();
    let mut ending: Option<Instant> = None;
    let mut begun = false;
    loop {
        // 1. Mensagens do servidor.
        match ws.read() {
            Ok(Message::Text(t)) => {
                if let Some(text) = handle(&mut proto, t.as_bytes(), ending.is_some())? {
                    let _ = ws.close(None);
                    return Ok(text);
                }
            }
            Ok(Message::Binary(b)) => {
                if let Some(text) = handle(&mut proto, &b, ending.is_some())? {
                    let _ = ws.close(None);
                    return Ok(text);
                }
            }
            Ok(Message::Close(frame)) => {
                let reason = frame.map(|f| f.reason.to_string()).unwrap_or_default();
                bail!("{}: o servidor encerrou a conexão {reason}", proto.name());
            }
            Ok(_) => {}
            Err(e) if would_block(&e) => {}
            Err(e) => return Err(anyhow!("{}: {e}", proto.name())),
        }
        if let Some(p) = proto.preview()
            && *preview.lock() != p
        {
            *preview.lock() = p.to_string();
        }
        if let Some(text) = proto.poll() {
            let _ = ws.close(None);
            return Ok(text);
        }
        // 2. Áudio do microfone (só depois que o servidor aceitou a configuração).
        if proto.ready() && ending.is_none() {
            if !begun {
                for m in proto.begin() {
                    ws.send(Message::text(m))?;
                }
                begun = true;
            }
            loop {
                match rx.try_recv() {
                    Ok(Input::Audio(s)) => {
                        pending.extend_from_slice(&s);
                        while pending.len() >= BLOCK {
                            let block: Vec<f32> = pending.drain(..BLOCK).collect();
                            ws.send(Message::text(proto.audio(&block)))?;
                        }
                    }
                    Ok(Input::End) => {
                        if !pending.is_empty() {
                            ws.send(Message::text(proto.audio(&pending)))?;
                            pending.clear();
                        }
                        for m in proto.end() {
                            ws.send(Message::text(m))?;
                        }
                        ending = Some(Instant::now());
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    // Gravação cancelada.
                    Err(TryRecvError::Disconnected) => {
                        let _ = ws.close(None);
                        bail!("cancelado");
                    }
                }
            }
        } else if !proto.ready() && t0.elapsed() > CONNECT_TIMEOUT {
            bail!("{}: o servidor não confirmou a configuração", proto.name());
        }
        if ending.is_some_and(|t| t.elapsed() > FINISH_TIMEOUT) {
            bail!("{}: sem resposta após o fim da fala", proto.name());
        }
    }
}

fn trace_clock() -> &'static Instant {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now)
}

fn handle(proto: &mut impl Protocol, raw: &[u8], ending: bool) -> anyhow::Result<Option<String>> {
    match serde_json::from_slice::<Value>(raw) {
        Ok(v) => {
            if cfg!(debug_assertions) && std::env::var_os("WISPER_WS_TRACE").is_some() {
                let code = v.pointer("/error/code").or(v.pointer("/error/type")).and_then(Value::as_str).unwrap_or("");
                // OpenAI tem "type"; o Gemini, chaves de primeiro e segundo nível.
                let kind = v["type"].as_str().map(String::from).unwrap_or_else(|| {
                    v.as_object()
                        .map(|o| {
                            o.iter()
                                .map(|(k, inner)| match inner.as_object() {
                                    Some(i) => format!("{k}{{{}}}", i.keys().cloned().collect::<Vec<_>>().join(",")),
                                    None => k.clone(),
                                })
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default()
                });
                log::info!("{} ← {kind} {code} (+{} ms)", proto.name(), trace_clock().elapsed().as_millis());
            }
            proto.on_message(&v, ending)
        }
        Err(_) => Ok(None),
    }
}

fn pcm16_b64(samples: &[f32]) -> String {
    let bytes: Vec<u8> =
        samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes()).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Código de idioma do app → BCP-47 aceito pelos serviços de transcrição.
fn bcp47(lang: &str) -> Option<&'static str> {
    Some(match lang {
        "pt" => "pt-BR",
        "en" => "en-US",
        "es" => "es-ES",
        "fr" => "fr-FR",
        "de" => "de-DE",
        "it" => "it-IT",
        "ja" => "ja-JP",
        _ => return None,
    })
}

// ------------------------------------------------------------------ Gemini Live

struct GeminiLive {
    key: String,
    language: Option<&'static str>,
    vocabulary: Vec<String>,
    ready: bool,
    texts: Vec<String>,
    completed: Option<Instant>,
    activity_ended: bool,
    /// Transcrição parcial (acumulada) enviada durante a fala.
    interim: String,
}

impl GeminiLive {
    fn new(key: String, settings: &Settings) -> Self {
        let vocabulary =
            settings.dictionary.iter().map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).take(100).collect();
        Self {
            key,
            language: bcp47(&settings.language),
            vocabulary,
            ready: false,
            texts: Vec::new(),
            completed: None,
            activity_ended: false,
            interim: String::new(),
        }
    }
}

impl Protocol for GeminiLive {
    fn name(&self) -> &'static str {
        "Gemini Live"
    }

    fn request(&self) -> anyhow::Result<Request> {
        let base = if cfg!(debug_assertions) { std::env::var("WISPER_GEMINI_LIVE_URL").ok() } else { None };
        let base = base.unwrap_or_else(|| {
            "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent".into()
        });
        Ok(format!("{base}?key={}", self.key).into_client_request()?)
    }

    fn setup(&mut self) -> Vec<String> {
        let mut transcription = json!({ "mode": "SMART" });
        if let Some(l) = self.language {
            transcription["languageCodes"] = json!([l]);
        }
        if !self.vocabulary.is_empty() {
            transcription["customVocabulary"] = json!(self.vocabulary);
        }
        vec![
            json!({ "setup": {
                "model": format!("models/{GEMINI_LIVE_MODEL}"),
                "generationConfig": { "responseModalities": ["TEXT"] },
                "inputAudioTranscription": transcription,
                // Aperte-e-fale: o app marca o início e o fim da fala.
                "realtimeInputConfig": { "automaticActivityDetection": { "disabled": true } },
            }})
            .to_string(),
        ]
    }

    fn ready(&self) -> bool {
        self.ready
    }

    fn begin(&mut self) -> Vec<String> {
        vec![json!({ "realtimeInput": { "activityStart": {} } }).to_string()]
    }

    fn audio(&mut self, samples: &[f32]) -> String {
        json!({ "realtimeInput": { "audio": { "data": pcm16_b64(samples), "mimeType": "audio/pcm;rate=16000" } } })
            .to_string()
    }

    fn end(&mut self) -> Vec<String> {
        vec![json!({ "realtimeInput": { "activityEnd": {} } }).to_string()]
    }

    fn on_message(&mut self, v: &Value, ending: bool) -> anyhow::Result<Option<String>> {
        if v.get("setupComplete").is_some() && !self.ready {
            self.ready = true;
            return Ok(None);
        }
        if let Some(e) = v.get("error") {
            bail!("Gemini Live: {}", e["message"].as_str().unwrap_or("erro"));
        }
        if v.get("goAway").is_some() && !ending {
            bail!("Gemini Live: o servidor pediu para encerrar a sessão");
        }
        if let Some(t) = v.pointer("/serverContent/inputTranscription/text").and_then(Value::as_str) {
            let t = t.trim();
            if !t.is_empty() {
                self.texts.push(t.to_string());
            }
        }
        if let Some(t) = v.pointer("/serverContent/interimInputTranscription/text").and_then(Value::as_str) {
            self.interim = t.trim().to_string();
        }
        if v.pointer("/voiceActivity/type").and_then(Value::as_str) == Some("ACTIVITY_END") {
            self.activity_ended = true;
        }
        let complete = v.pointer("/serverContent/generationComplete").and_then(Value::as_bool).unwrap_or(false)
            || v.pointer("/serverContent/turnComplete").and_then(Value::as_bool).unwrap_or(false);
        if complete && ending {
            self.completed.get_or_insert_with(Instant::now);
        }
        Ok(None)
    }

    fn preview(&self) -> Option<&str> {
        Some(&self.interim)
    }

    fn poll(&mut self) -> Option<String> {
        // A transcrição não tem ordem garantida em relação ao "completo": espera também
        // o fim da atividade (chega junto, na prática) ou uma pequena folga.
        let t = self.completed?;
        (self.activity_ended || t.elapsed() > Duration::from_millis(400)).then(|| self.texts.join(" "))
    }
}

// ------------------------------------------------------------------ OpenAI Realtime

struct OpenAiRealtime {
    key: String,
    language: Option<String>,
    keywords: Vec<String>,
    resampler: StreamResampler,
}

impl OpenAiRealtime {
    fn new(key: String, settings: &Settings) -> Self {
        let keywords = settings
            .dictionary
            .iter()
            .map(|w| w.replace(['<', '>', '\n', '\r'], " ").trim().to_string())
            .filter(|w| !w.is_empty())
            .take(100)
            .collect();
        Self {
            key,
            language: (settings.language != "auto" && !settings.language.is_empty()).then(|| settings.language.clone()),
            keywords,
            // A sessão de transcrição da OpenAI recebe PCM16 a 24 kHz.
            resampler: StreamResampler::new(TARGET_RATE, 24_000),
        }
    }
}

impl Protocol for OpenAiRealtime {
    fn name(&self) -> &'static str {
        "OpenAI Realtime"
    }

    fn request(&self) -> anyhow::Result<Request> {
        let url = if cfg!(debug_assertions) { std::env::var("WISPER_OPENAI_REALTIME_URL").ok() } else { None };
        let url = url.unwrap_or_else(|| "wss://api.openai.com/v1/realtime?intent=transcription".into());
        let mut req = url.into_client_request()?;
        req.headers_mut().insert("Authorization", format!("Bearer {}", self.key).parse()?);
        Ok(req)
    }

    fn setup(&mut self) -> Vec<String> {
        let mut transcription = json!({ "model": OPENAI_REALTIME_MODEL });
        if let Some(l) = &self.language {
            transcription["languages"] = json!([l]);
        }
        if !self.keywords.is_empty() {
            transcription["keywords"] = json!(self.keywords);
        }
        vec![
            json!({
                "type": "session.update",
                "session": {
                    "type": "transcription",
                    "audio": { "input": {
                        "format": { "type": "audio/pcm", "rate": 24000 },
                        "transcription": transcription,
                        // Aperte-e-fale: o app confirma o fim da fala.
                        "turn_detection": null,
                    }},
                },
            })
            .to_string(),
        ]
    }

    fn ready(&self) -> bool {
        true // os eventos são processados em ordem; o áudio pode seguir a configuração
    }

    fn audio(&mut self, samples: &[f32]) -> String {
        let pcm = self.resampler.process(samples);
        json!({ "type": "input_audio_buffer.append", "audio": pcm16_b64(&pcm) }).to_string()
    }

    fn end(&mut self) -> Vec<String> {
        vec![json!({ "type": "input_audio_buffer.commit" }).to_string()]
    }

    fn on_message(&mut self, v: &Value, _ending: bool) -> anyhow::Result<Option<String>> {
        match v["type"].as_str().unwrap_or("") {
            "error" => {
                let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("erro");
                let code = v.pointer("/error/code").and_then(Value::as_str).unwrap_or("");
                if let Some(p) = providers::account_problem("OpenAI", 0, code, msg) {
                    return Err(anyhow::Error::new(p));
                }
                bail!("OpenAI Realtime: {msg}")
            }
            "conversation.item.input_audio_transcription.failed" => {
                bail!(
                    "OpenAI Realtime: {}",
                    v.pointer("/error/message").and_then(Value::as_str).unwrap_or("falha na transcrição")
                )
            }
            "conversation.item.input_audio_transcription.completed" => {
                Ok(Some(v["transcript"].as_str().unwrap_or_default().trim().to_string()))
            }
            _ => Ok(None),
        }
    }
}

// ------------------------------------------------------------------ trechos nas pausas

/// 20 ms a 16 kHz.
const VAD_FRAME: usize = 320;
/// Não corta trechos menores que isso (o Whisper erra mais com pouco contexto).
const MIN_CHUNK: usize = 6 * TARGET_RATE as usize;
/// Corta mesmo sem pausa clara a partir daqui.
const MAX_CHUNK: usize = 25 * TARGET_RATE as usize;
/// Pausa que separa trechos.
const PAUSE_FRAMES: usize = 25; // 500 ms

struct Chunked {
    tx: Sender<Input>,
    result: Receiver<anyhow::Result<String>>,
    preview: Arc<parking_lot::Mutex<String>>,
}

impl AsrStream for Chunked {
    fn push(&mut self, samples: &[f32]) {
        let _ = self.tx.send(Input::Audio(samples.to_vec()));
    }

    fn finish(self: Box<Self>) -> anyhow::Result<String> {
        let _ = self.tx.send(Input::End);
        // Um trecho pode estar no meio da transcrição, e o modelo local pode estar carregando
        // ou rodando no processador: refazer tudo do zero seria ainda mais lento, então espera.
        self.result
            .recv_timeout(Duration::from_secs(300))
            .map_err(|_| anyhow!("tempo esgotado esperando a transcrição dos trechos"))?
    }

    fn preview(&self) -> String {
        self.preview.lock().clone()
    }
}

impl Chunked {
    fn start(settings: Settings, segments: Option<Sender<String>>) -> Self {
        let (tx, rx) = unbounded();
        let (rtx, rrx) = bounded(1);
        let preview = Arc::new(parking_lot::Mutex::new(String::new()));
        let shared = preview.clone();
        let _ = std::thread::Builder::new().name("asr-chunks".into()).spawn(move || {
            let r = chunk_worker(&settings, rx, segments, &shared);
            let _ = rtx.send(r);
        });
        Self { tx, result: rrx, preview }
    }
}

/// Detector de voz por energia, com piso de ruído adaptativo.
#[derive(Default)]
pub(crate) struct Segmenter {
    pending: Vec<f32>,
    analyzed: usize,
    silent_run: usize,
    speech_frames: usize,
    floor: Option<f32>,
}

/// Um trecho pronto para transcrever.
pub(crate) struct Segment {
    pub samples: Vec<f32>,
    /// Há fala de verdade (evita o Whisper "alucinar" texto em silêncio).
    pub has_speech: bool,
}

impl Segmenter {
    fn threshold(&self) -> f32 {
        (self.floor.unwrap_or(0.01) * 3.0).max(0.006)
    }

    /// Recebe áudio e devolve o trecho que pôde ser fechado, se houver.
    pub(crate) fn push(&mut self, samples: &[f32]) -> Option<Segment> {
        self.pending.extend_from_slice(samples);
        while self.analyzed + VAD_FRAME <= self.pending.len() {
            let frame = &self.pending[self.analyzed..self.analyzed + VAD_FRAME];
            let rms = (frame.iter().map(|s| s * s).sum::<f32>() / VAD_FRAME as f32).sqrt();
            // Piso de ruído: desce na hora e só sobe com frames sem voz, para
            // acompanhar o ruído ambiente sem nunca "aprender" a própria voz.
            let threshold = self.threshold();
            let floor = self.floor.get_or_insert(rms.min(0.01));
            if rms < *floor {
                *floor = rms;
            } else if rms <= threshold {
                *floor += (rms - *floor) * 0.05;
            }
            if rms > threshold {
                self.silent_run = 0;
                self.speech_frames += 1;
            } else {
                self.silent_run += 1;
            }
            self.analyzed += VAD_FRAME;
            if self.analyzed >= MIN_CHUNK && self.silent_run >= PAUSE_FRAMES {
                // Corta no meio da pausa.
                let cut = self.analyzed - (self.silent_run * VAD_FRAME) / 2;
                return Some(self.split(cut));
            }
            if self.analyzed >= MAX_CHUNK {
                let cut = self.quietest_point();
                return Some(self.split(cut));
            }
        }
        None
    }

    /// O que sobrou ao fim da fala.
    pub(crate) fn finish(&mut self) -> Option<Segment> {
        if self.pending.is_empty() {
            return None;
        }
        let len = self.pending.len();
        // Frames que não chegaram a ser analisados contam pela energia de pico.
        let tail_speech = self.pending[self.analyzed.min(len)..].iter().any(|s| s.abs() > self.threshold() * 2.0);
        let mut seg = self.split(len);
        seg.has_speech |= tail_speech;
        Some(seg)
    }

    fn quietest_point(&self) -> usize {
        // Procura o frame mais silencioso nos últimos 4 s.
        let start = self.analyzed.saturating_sub(4 * TARGET_RATE as usize);
        (start / VAD_FRAME..self.analyzed / VAD_FRAME)
            .min_by(|&a, &b| {
                let e = |i: usize| self.pending[i * VAD_FRAME..(i + 1) * VAD_FRAME].iter().map(|s| s * s).sum::<f32>();
                e(a).total_cmp(&e(b))
            })
            .map(|i| i * VAD_FRAME + VAD_FRAME / 2)
            .unwrap_or(self.analyzed)
    }

    fn split(&mut self, cut: usize) -> Segment {
        let rest = self.pending.split_off(cut.min(self.pending.len()));
        let samples = std::mem::replace(&mut self.pending, rest);
        // Pelo menos 200 ms de voz no trecho.
        let seg = Segment { samples, has_speech: self.speech_frames >= 10 };
        self.analyzed = 0;
        self.silent_run = 0;
        self.speech_frames = 0;
        // Reanalisa o que ficou depois do corte.
        let rest = std::mem::take(&mut self.pending);
        let floor = self.floor;
        *self = Self { floor, ..Default::default() };
        if !rest.is_empty() {
            // Nunca fecha outro trecho aqui: o resto é menor que MIN_CHUNK.
            let _ = self.push(&rest);
        }
        seg
    }
}

/// Dica para o reconhecedor: o dicionário e o fim do que já foi transcrito (continuidade).
pub(crate) fn chunk_hint(base: &str, texts: &[String]) -> String {
    let previous = texts.join(" ");
    let tail: String = previous.chars().rev().take(200).collect::<Vec<_>>().into_iter().rev().collect();
    [base, tail.as_str()].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(". ")
}

fn to_wav(samples: &[f32]) -> Vec<u8> {
    let duration_ms = (samples.len() as i64 * 1000) / TARGET_RATE as i64;
    Recording { samples: samples.to_vec(), duration_ms, peak: 1.0 }.to_wav()
}

/// Prévia do trecho ainda aberto: com o Whisper local (rápido e sem custo) o trecho em
/// andamento é transcrito de tempos em tempos só para mostrar na tela. O texto que vale
/// continua sendo o do trecho inteiro, transcrito quando ele fecha.
const PREVIEW_MIN: usize = TARGET_RATE as usize * 3 / 2;
const PREVIEW_EVERY: usize = TARGET_RATE as usize;

fn chunk_worker(
    settings: &Settings,
    rx: Receiver<Input>,
    segments: Option<Sender<String>>,
    preview: &parking_lot::Mutex<String>,
) -> anyhow::Result<String> {
    let language = (settings.language != "auto").then_some(settings.language.as_str());
    let base_hint = settings.dictionary.join(", ");
    let mut texts: Vec<String> = Vec::new();
    let mut seg = Segmenter::default();
    let transcribe = |s: &Segment, texts: &[String]| -> anyhow::Result<Option<String>> {
        if !s.has_speech {
            return Ok(None);
        }
        let hint = chunk_hint(&base_hint, texts);
        let wav = to_wav(&s.samples);
        let t0 = Instant::now();
        let text = providers::transcribe(settings, &AsrInput { wav: &wav, language, prompt: &hint })?;
        log::info!(
            "trecho de {:.1}s transcrito em {} ms",
            s.samples.len() as f64 / TARGET_RATE as f64,
            t0.elapsed().as_millis()
        );
        let text = Some(text.trim().to_string()).filter(|t| !t.is_empty());
        if let (Some(t), Some(tx)) = (&text, &segments) {
            let _ = tx.send(t.clone());
        }
        Ok(text)
    };
    let previews = settings.asr_provider == AsrProvider::Local;
    // Prévia em andamento: (número do trecho, resultado). Só uma por vez.
    let (ptx, prx) = bounded::<(usize, String)>(1);
    let mut in_flight = false;
    let mut previewed_len = 0usize;
    let show = |texts: &[String], interim: &str| {
        let mut all = texts.join(" ");
        if !interim.is_empty() {
            if !all.is_empty() {
                all.push(' ');
            }
            all.push_str(interim);
        }
        *preview.lock() = all;
    };
    loop {
        match rx.recv() {
            Ok(Input::Audio(s)) => {
                if let Ok((chunk, text)) = prx.try_recv() {
                    in_flight = false;
                    // Prévia de um trecho que já fechou não vale mais.
                    if chunk == texts.len() && previewed_len > 0 {
                        show(&texts, &text);
                    }
                }
                if let Some(done) = seg.push(&s) {
                    previewed_len = 0;
                    if let Some(t) = transcribe(&done, &texts)? {
                        texts.push(t);
                    }
                    show(&texts, "");
                } else if previews
                    && !in_flight
                    && seg.speech_frames >= 10
                    && seg.pending.len() >= PREVIEW_MIN
                    && seg.pending.len() >= previewed_len + PREVIEW_EVERY
                {
                    previewed_len = seg.pending.len();
                    let (settings, wav, hint, tx, chunk) =
                        (settings.clone(), to_wav(&seg.pending), chunk_hint(&base_hint, &texts), ptx.clone(), texts.len());
                    let spawned = std::thread::Builder::new().name("asr-preview".into()).spawn(move || {
                        let language = (settings.language != "auto").then_some(settings.language.as_str());
                        let text = providers::transcribe(&settings, &AsrInput { wav: &wav, language, prompt: &hint })
                            .map(|t| t.trim().to_string())
                            .unwrap_or_default();
                        let _ = tx.send((chunk, text));
                    });
                    in_flight = spawned.is_ok();
                }
            }
            Ok(Input::End) => {
                if let Some(last) = seg.finish()
                    && let Some(t) = transcribe(&last, &texts)?
                {
                    texts.push(t);
                }
                return Ok(texts.join(" "));
            }
            Err(_) => bail!("cancelado"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(secs: f32, amp: f32) -> Vec<f32> {
        (0..(secs * TARGET_RATE as f32) as usize).map(|i| amp * (i as f32 * 0.07).sin()).collect()
    }

    fn silence(secs: f32) -> Vec<f32> {
        vec![0.0005; (secs * TARGET_RATE as f32) as usize]
    }

    #[test]
    fn segmenter_cuts_at_pauses_after_min_chunk() {
        let mut s = Segmenter::default();
        // 3 s de voz + pausa curta: ainda não corta (menor que MIN_CHUNK).
        assert!(s.push(&tone(3.0, 0.3)).is_none());
        assert!(s.push(&silence(0.6)).is_none());
        // Mais 4 s de voz + pausa: corta.
        assert!(s.push(&tone(4.0, 0.3)).is_none());
        let seg = s.push(&silence(0.8)).expect("trecho na pausa");
        assert!(seg.has_speech);
        let secs = seg.samples.len() as f32 / TARGET_RATE as f32;
        assert!((7.6..8.4).contains(&secs), "{secs}s");
        // O resto (silêncio) não tem voz.
        let tail = s.finish().expect("resto");
        assert!(!tail.has_speech);
    }

    #[test]
    fn segmenter_forces_cut_without_pauses() {
        let mut s = Segmenter::default();
        let mut cuts = 0;
        for _ in 0..30 {
            if s.push(&tone(1.0, 0.3)).is_some() {
                cuts += 1;
            }
        }
        assert_eq!(cuts, 1);
        assert!(s.finish().unwrap().has_speech);
    }

    #[test]
    fn segmenter_ignores_silence() {
        let mut s = Segmenter::default();
        // Pode fechar trechos, mas nenhum é marcado como fala (nada é enviado ao Whisper).
        let mut segs: Vec<Segment> = (0..10).filter_map(|_| s.push(&silence(1.0))).collect();
        segs.extend(s.finish());
        assert!(!segs.is_empty() && segs.iter().all(|g| !g.has_speech));
    }
}
