//! Captura do microfone (cpal/WASAPI) numa thread dedicada.
//! Grava em mono na taxa nativa do dispositivo e converte para 16 kHz PCM16 ao parar —
//! o mesmo formato que os dois apps analisados enviam aos seus servidores.

use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{Context as _, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use parking_lot::Mutex;

pub const TARGET_RATE: u32 = 16_000;

/// Nível atual do microfone (0..1), lido pelo overlay.
#[derive(Clone, Default)]
pub struct Level(Arc<AtomicU32>);

impl Level {
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
}

pub struct Recording {
    /// Amostras mono em 16 kHz.
    pub samples: Vec<f32>,
    pub duration_ms: i64,
    /// Pico absoluto (para descartar gravações em silêncio total).
    pub peak: f32,
}

impl Recording {
    pub fn to_wav(&self) -> Vec<u8> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: TARGET_RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut cursor = Cursor::new(Vec::with_capacity(self.samples.len() * 2 + 44));
        {
            let mut w = hound::WavWriter::new(&mut cursor, spec).expect("wav writer");
            for s in &self.samples {
                let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                let _ = w.write_sample(v);
            }
            let _ = w.finalize();
        }
        cursor.into_inner()
    }
}

enum Cmd {
    Start(Option<String>, Sender<anyhow::Result<()>>),
    Stop(Sender<Option<Recording>>),
}

#[derive(Clone)]
pub struct AudioService {
    tx: Arc<Mutex<Sender<Cmd>>>,
    pub level: Level,
    buffer: Arc<Mutex<Buffer>>,
}

struct Buffer {
    samples: Vec<f32>,
    rate: u32,
}

/// Leitura incremental da gravação em andamento, já em 16 kHz (para o streaming).
pub struct LiveTap {
    buffer: Arc<Mutex<Buffer>>,
    pos: usize,
    resampler: Option<StreamResampler>,
}

impl LiveTap {
    /// Amostras novas desde a última leitura.
    pub fn read(&mut self) -> Vec<f32> {
        let (chunk, rate) = {
            let b = self.buffer.lock();
            if b.samples.len() < self.pos {
                return Vec::new(); // a gravação acabou e o buffer foi esvaziado
            }
            (b.samples[self.pos..].to_vec(), b.rate)
        };
        self.pos += chunk.len();
        self.resampler.get_or_insert_with(|| StreamResampler::new(rate, TARGET_RATE)).process(&chunk)
    }
}

/// Tempo máximo para o driver abrir/fechar o microfone antes de recriarmos a thread de áudio.
const DRIVER_TIMEOUT: Duration = Duration::from_secs(4);

fn spawn_thread(level: Level, buffer: Arc<Mutex<Buffer>>) -> Sender<Cmd> {
    let (tx, rx) = unbounded::<Cmd>();
    std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || audio_thread(rx, level, buffer))
        .expect("thread de áudio");
    tx
}

impl AudioService {
    pub fn start() -> Self {
        let level = Level::default();
        let buffer = Arc::new(Mutex::new(Buffer { samples: Vec::new(), rate: TARGET_RATE }));
        let tx = spawn_thread(level.clone(), buffer.clone());
        Self { tx: Arc::new(Mutex::new(tx)), level, buffer }
    }

    /// Se o driver travar (acontece com alguns dispositivos Bluetooth/USB), descarta a
    /// thread presa e cria outra, para que o app nunca congele esperando o microfone.
    fn restart(&self) {
        log::warn!("driver de áudio não respondeu; reiniciando a captura");
        *self.tx.lock() = spawn_thread(self.level.clone(), self.buffer.clone());
    }

    pub fn begin(&self, device: Option<String>) -> anyhow::Result<()> {
        let (rtx, rrx) = bounded(1);
        self.tx.lock().send(Cmd::Start(device, rtx)).ok();
        match rrx.recv_timeout(DRIVER_TIMEOUT) {
            Ok(r) => r,
            Err(_) => {
                self.restart();
                Err(anyhow!(
                    "o serviço de áudio do Windows não respondeu ao abrir o microfone. Isso costuma ser travamento do \
                 driver (ex.: headsets sem fio). Desconecte/reconecte o microfone ou reinicie o serviço \"Áudio do Windows\" \
                 (ou o computador)."
                ))
            }
        }
    }

    /// Leitor da gravação atual; criar logo depois de `begin`.
    pub fn tap(&self) -> LiveTap {
        LiveTap { buffer: self.buffer.clone(), pos: 0, resampler: None }
    }

    pub fn end(&self) -> Option<Recording> {
        let (rtx, rrx) = bounded(1);
        self.tx.lock().send(Cmd::Stop(rtx)).ok();
        match rrx.recv_timeout(DRIVER_TIMEOUT) {
            Ok(r) => r,
            Err(_) => {
                self.restart();
                None
            }
        }
    }
}

pub fn list_input_devices() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|devs| {
            // No Linux, os "monitores" (som que sai do PC) também aparecem como entrada.
            devs.filter(|d| !d.id().is_ok_and(|i| i.id().ends_with(".monitor")))
                .filter_map(|d| d.description().ok().map(|desc| desc.name().to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn find_device(name: Option<&str>) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if let Some(name) = name {
        if let Ok(mut devs) = host.input_devices() {
            if let Some(d) = devs.find(|d| d.description().map(|x| x.name() == name).unwrap_or(false)) {
                return Some(d);
            }
        }
    }
    host.default_input_device()
}

fn audio_thread(rx: Receiver<Cmd>, level: Level, buffer: Arc<Mutex<Buffer>>) {
    // Mantém o stream vivo enquanto grava (o drop encerra a captura).
    let mut _stream: Option<cpal::Stream> = None;
    let mut recording = false;
    // Testes (debug): alimenta o áudio injetado em tempo real, como um microfone.
    let mut test_feed: Option<Arc<AtomicBool>> = None;

    for cmd in rx {
        match cmd {
            Cmd::Start(device, reply) => {
                _stream = None;
                recording = false;
                buffer.lock().samples.clear();
                level.set(0.0);
                // Testes automatizados (debug): com áudio injetado, não abre o dispositivo real.
                if cfg!(debug_assertions)
                    && let Some(path) = std::env::var_os("WISPER_TEST_AUDIO")
                {
                    recording = true;
                    buffer.lock().rate = TARGET_RATE;
                    let stop = Arc::new(AtomicBool::new(false));
                    test_feed = Some(stop.clone());
                    let buffer = buffer.clone();
                    std::thread::spawn(move || {
                        let samples = read_wav_16k(std::path::Path::new(&path)).unwrap_or_default();
                        let t0 = std::time::Instant::now();
                        for (i, chunk) in samples.chunks(320).enumerate() {
                            while t0.elapsed() < Duration::from_millis(20 * i as u64) {
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                            buffer.lock().samples.extend_from_slice(chunk);
                        }
                    });
                    let _ = reply.send(Ok(()));
                    continue;
                }
                match open_stream(device.as_deref(), buffer.clone(), level.clone()) {
                    Ok(s) => {
                        _stream = Some(s);
                        recording = true;
                        let _ = reply.send(Ok(()));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                }
            }
            Cmd::Stop(reply) => {
                _stream = None; // drop = para a captura
                if let Some(stop) = test_feed.take() {
                    stop.store(true, Ordering::SeqCst);
                }
                let had_stream = std::mem::take(&mut recording);
                level.set(0.0);
                if !had_stream {
                    let _ = reply.send(None);
                    continue;
                }
                let (samples, rate) = {
                    let mut b = buffer.lock();
                    (std::mem::take(&mut b.samples), b.rate)
                };
                let mut resampled = resample(&samples, rate, TARGET_RATE);
                // Testes automatizados (somente em debug): substitui o áudio por um tom audível.
                if cfg!(debug_assertions) {
                    if let Some(path) = std::env::var_os("WISPER_TEST_AUDIO") {
                        if let Ok(samples) = read_wav_16k(std::path::Path::new(&path)) {
                            resampled = samples;
                        }
                    } else if std::env::var_os("WISPER_TEST_TONE").is_some() {
                        resampled = (0..resampled.len().max(16_000))
                            .map(|i| 0.2 * (i as f32 * 440.0 * std::f32::consts::TAU / TARGET_RATE as f32).sin())
                            .collect();
                    }
                }
                let duration_ms = (resampled.len() as i64 * 1000) / TARGET_RATE as i64;
                let peak = resampled.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                let _ = reply.send(Some(Recording { samples: resampled, duration_ms, peak }));
            }
        }
    }
}

/// Captura contínua para reuniões: o microfone ou, com `loopback`, o som que sai do PC
/// (o WASAPI grava um dispositivo de saída quando aberto como entrada; no Linux, o
/// PulseAudio/PipeWire oferece o "monitor" de cada saída como entrada).
/// O stream não é `Send`: mantenha-o vivo na thread que o criou.
pub fn open_capture(loopback: bool, device: Option<&str>) -> anyhow::Result<(cpal::Stream, Drain)> {
    let buffer = Arc::new(Mutex::new(Buffer { samples: Vec::new(), rate: TARGET_RATE }));
    let stream = if loopback {
        let dev = cpal::default_host().default_output_device().context("nenhuma saída de som encontrada")?;
        #[cfg(windows)]
        let supported = dev.default_output_config().context("saída de som sem configuração")?;
        #[cfg(target_os = "linux")]
        let (dev, supported) = {
            let monitor = format!("{}.monitor", dev.id().context("saída de som sem nome")?.id());
            let dev = cpal::default_host()
                .input_devices()?
                .find(|d| d.id().is_ok_and(|i| i.id() == monitor))
                .context("o servidor de som não oferece a captura do som do computador")?;
            let supported = dev.default_input_config().context("captura do som do computador sem configuração")?;
            (dev, supported)
        };
        build_any(&dev, supported, buffer.clone(), Level::default())?
    } else {
        open_stream(device, buffer.clone(), Level::default())?
    };
    stream.play().context("não foi possível iniciar a captura")?;
    Ok((stream, Drain { buffer, resampler: None }))
}

/// Leitor que esvazia o buffer a cada leitura (gravações longas não acumulam memória).
pub struct Drain {
    buffer: Arc<Mutex<Buffer>>,
    resampler: Option<StreamResampler>,
}

impl Drain {
    /// Amostras novas em 16 kHz.
    pub fn read(&mut self) -> Vec<f32> {
        let (chunk, rate) = {
            let mut b = self.buffer.lock();
            (std::mem::take(&mut b.samples), b.rate)
        };
        self.resampler.get_or_insert_with(|| StreamResampler::new(rate, TARGET_RATE)).process(&chunk)
    }
}

fn open_stream(device: Option<&str>, buffer: Arc<Mutex<Buffer>>, level: Level) -> anyhow::Result<cpal::Stream> {
    let dev = find_device(device).context("nenhum microfone encontrado")?;
    let supported = dev.default_input_config().context("microfone sem configuração de entrada")?;
    let stream = build_any(&dev, supported, buffer, level)?;
    stream.play().context("não foi possível iniciar o microfone")?;
    Ok(stream)
}

fn build_any(dev: &cpal::Device, supported: cpal::SupportedStreamConfig, buffer: Arc<Mutex<Buffer>>, level: Level) -> anyhow::Result<cpal::Stream> {
    let config: cpal::StreamConfig = supported.config();
    buffer.lock().rate = config.sample_rate;
    let channels = config.channels as usize;

    Ok(match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(dev, &config, channels, buffer, level)?,
        SampleFormat::I16 => build::<i16>(dev, &config, channels, buffer, level)?,
        SampleFormat::I32 => build::<i32>(dev, &config, channels, buffer, level)?,
        SampleFormat::U16 => build::<u16>(dev, &config, channels, buffer, level)?,
        SampleFormat::U8 => build::<u8>(dev, &config, channels, buffer, level)?,
        other => return Err(anyhow!("formato de áudio não suportado: {other:?}")),
    })
}

fn build<T>(
    dev: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    buffer: Arc<Mutex<Buffer>>,
    level: Level,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = channels.max(1);
    let stream = dev.build_input_stream::<T, _, _>(
        *config,
        move |data: &[T], _| {
            let mut sum = 0.0f32;
            let mut frames = 0usize;
            let mut b = buffer.lock();
            for frame in data.chunks(channels) {
                let mono = frame.iter().map(|s| <f32 as FromSample<T>>::from_sample_(*s)).sum::<f32>() / channels as f32;
                sum += mono * mono;
                frames += 1;
                b.samples.push(mono);
            }
            drop(b);
            if frames > 0 {
                let rms = (sum / frames as f32).sqrt();
                // Escala logarítmica: ~-55 dB → 0, ~-10 dB → 1.
                let db = 20.0 * rms.max(1e-6).log10();
                level.set(((db + 55.0) / 45.0).clamp(0.0, 1.0));
            }
        },
        |err| log::error!("erro no stream de áudio: {err}"),
        None,
    )?;
    Ok(stream)
}

/// Reamostragem simples: filtro de média móvel (anti-aliasing) + interpolação linear.
/// Suficiente para voz, que concentra energia abaixo de 8 kHz.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if input.is_empty() || from == to {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let filtered: Vec<f32> = if ratio > 1.0 {
        let k = ratio.ceil() as usize;
        let mut out = Vec::with_capacity(input.len());
        let mut acc = 0.0f32;
        for i in 0..input.len() {
            acc += input[i];
            if i >= k {
                acc -= input[i - k];
            }
            out.push(acc / (i.min(k - 1) + 1) as f32);
        }
        out
    } else {
        input.to_vec()
    };
    let out_len = (filtered.len() as f64 / ratio) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos as usize;
        let frac = (pos - idx as f64) as f32;
        let a = filtered[idx.min(filtered.len() - 1)];
        let b = filtered[(idx + 1).min(filtered.len() - 1)];
        out.push(a + (b - a) * frac);
    }
    out
}

/// Lê um WAV PCM16 mono/estéreo e devolve amostras mono em 16 kHz.
pub fn read_wav_16k(path: &std::path::Path) -> anyhow::Result<Vec<f32>> {
    wav_to_16k(hound::WavReader::open(path)?)
}

/// Mesmo que `read_wav_16k`, a partir dos bytes de um WAV em memória.
pub fn wav_bytes_16k(wav: &[u8]) -> anyhow::Result<Vec<f32>> {
    wav_to_16k(hound::WavReader::new(Cursor::new(wav))?)
}

fn wav_to_16k<R: std::io::Read>(mut r: hound::WavReader<R>) -> anyhow::Result<Vec<f32>> {
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let max = (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().filter_map(Result::ok).map(|v| v as f32 / max).collect()
        }
        hound::SampleFormat::Float => r.samples::<f32>().filter_map(Result::ok).collect(),
    };
    let mono: Vec<f32> = raw.chunks(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
    Ok(resample(&mono, spec.sample_rate, TARGET_RATE))
}

/// Reamostragem contínua em blocos (mesmo método de `resample`, mantendo o estado
/// entre um bloco e outro para não criar emendas no áudio enviado em tempo real).
pub struct StreamResampler {
    ratio: f64,
    k: usize,
    history: std::collections::VecDeque<f32>,
    acc: f32,
    filtered: Vec<f32>,
    /// Posição (em amostras filtradas) da próxima amostra de saída.
    pos: f64,
}

impl StreamResampler {
    pub fn new(from: u32, to: u32) -> Self {
        let ratio = from as f64 / to as f64;
        let k = if ratio > 1.0 { ratio.ceil() as usize } else { 1 };
        Self { ratio, k, history: Default::default(), acc: 0.0, filtered: Vec::new(), pos: 0.0 }
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if (self.ratio - 1.0).abs() < f64::EPSILON {
            return input.to_vec();
        }
        for &x in input {
            // Média móvel de k amostras (anti-aliasing), igual à versão em lote.
            self.history.push_back(x);
            self.acc += x;
            if self.history.len() > self.k {
                self.acc -= self.history.pop_front().unwrap_or(0.0);
            }
            self.filtered.push(self.acc / self.history.len() as f32);
        }
        let mut out = Vec::with_capacity((input.len() as f64 / self.ratio) as usize + 1);
        while self.pos + 1.0 < self.filtered.len() as f64 {
            let idx = self.pos as usize;
            let frac = (self.pos - idx as f64) as f32;
            let (a, b) = (self.filtered[idx], self.filtered[idx + 1]);
            out.push(a + (b - a) * frac);
            self.pos += self.ratio;
        }
        // Descarta o que já foi consumido, mantendo a amostra de interpolação.
        let used = (self.pos as usize).min(self.filtered.len());
        self.filtered.drain(..used);
        self.pos -= used as f64;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_resampler_matches_batch() {
        let input: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.01).sin()).collect();
        let batch = resample(&input, 48_000, 16_000);
        let mut r = StreamResampler::new(48_000, 16_000);
        let mut streamed = Vec::new();
        for chunk in input.chunks(441) {
            streamed.extend(r.process(chunk));
        }
        assert!((streamed.len() as i64 - batch.len() as i64).abs() <= 2, "{} vs {}", streamed.len(), batch.len());
        let n = streamed.len().min(batch.len());
        let max_diff = streamed[..n].iter().zip(&batch[..n]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(max_diff < 1e-3, "diferença {max_diff}");
    }

    #[test]
    fn stream_resampler_upsamples() {
        let input: Vec<f32> = (0..16_000).map(|i| (i as f32 * 0.02).sin()).collect();
        let mut r = StreamResampler::new(16_000, 24_000);
        let out: Vec<f32> = input.chunks(1600).flat_map(|c| r.process(c)).collect();
        assert!((out.len() as i64 - 24_000).abs() <= 3, "{}", out.len());
    }
}
