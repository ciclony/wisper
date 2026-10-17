//! Captura do microfone (cpal/WASAPI) numa thread dedicada.
//! Grava em mono na taxa nativa do dispositivo e converte para 16 kHz PCM16 ao parar —
//! o mesmo formato que os dois apps analisados enviam aos seus servidores.

use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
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
}

struct Buffer {
    samples: Vec<f32>,
    rate: u32,
}

/// Tempo máximo para o driver abrir/fechar o microfone antes de recriarmos a thread de áudio.
const DRIVER_TIMEOUT: Duration = Duration::from_secs(4);

fn spawn_thread(level: Level) -> Sender<Cmd> {
    let (tx, rx) = unbounded::<Cmd>();
    std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || audio_thread(rx, level))
        .expect("thread de áudio");
    tx
}

impl AudioService {
    pub fn start() -> Self {
        let level = Level::default();
        let tx = spawn_thread(level.clone());
        Self { tx: Arc::new(Mutex::new(tx)), level }
    }

    /// Se o driver travar (acontece com alguns dispositivos Bluetooth/USB), descarta a
    /// thread presa e cria outra, para que o app nunca congele esperando o microfone.
    fn restart(&self) {
        log::warn!("driver de áudio não respondeu; reiniciando a captura");
        *self.tx.lock() = spawn_thread(self.level.clone());
    }

    pub fn begin(&self, device: Option<String>) -> anyhow::Result<()> {
        let (rtx, rrx) = bounded(1);
        self.tx.lock().send(Cmd::Start(device, rtx)).ok();
        match rrx.recv_timeout(DRIVER_TIMEOUT) {
            Ok(r) => r,
            Err(_) => {
                self.restart();
                Err(anyhow!(
                    "o serviço de áudio do Windows não respondeu ao abrir o microfone. Isso costuma ser travamento do                      driver (ex.: headsets sem fio). Desconecte/reconecte o microfone ou reinicie o serviço \"Áudio do Windows\"                      (ou o computador)."
                ))
            }
        }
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
            devs.filter_map(|d| d.description().ok().map(|desc| desc.name().to_string()))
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

fn audio_thread(rx: Receiver<Cmd>, level: Level) {
    // Mantém o stream vivo enquanto grava (o drop encerra a captura).
    let mut _stream: Option<cpal::Stream> = None;
    let mut recording = false;
    let buffer = Arc::new(Mutex::new(Buffer { samples: Vec::new(), rate: TARGET_RATE }));

    for cmd in rx {
        match cmd {
            Cmd::Start(device, reply) => {
                _stream = None;
                recording = false;
                buffer.lock().samples.clear();
                level.set(0.0);
                // Testes automatizados (debug): com áudio injetado, não abre o dispositivo real.
                if cfg!(debug_assertions) && std::env::var_os("WISPER_TEST_AUDIO").is_some() {
                    recording = true;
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

fn open_stream(device: Option<&str>, buffer: Arc<Mutex<Buffer>>, level: Level) -> anyhow::Result<cpal::Stream> {
    let dev = find_device(device).context("nenhum microfone encontrado")?;
    let supported = dev.default_input_config().context("microfone sem configuração de entrada")?;
    let config: cpal::StreamConfig = supported.config();
    buffer.lock().rate = config.sample_rate;
    let channels = config.channels as usize;

    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&dev, &config, channels, buffer, level)?,
        SampleFormat::I16 => build::<i16>(&dev, &config, channels, buffer, level)?,
        SampleFormat::I32 => build::<i32>(&dev, &config, channels, buffer, level)?,
        SampleFormat::U16 => build::<u16>(&dev, &config, channels, buffer, level)?,
        SampleFormat::U8 => build::<u8>(&dev, &config, channels, buffer, level)?,
        other => return Err(anyhow!("formato de áudio não suportado: {other:?}")),
    };
    stream.play().context("não foi possível iniciar o microfone")?;
    Ok(stream)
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
    let mut r = hound::WavReader::open(path)?;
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
