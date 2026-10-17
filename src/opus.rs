//! Compressão Opus para enviar o áudio à nuvem (~10x menor que WAV).
//! A libopus oficial é compilada pelo build.rs; aqui ficam a ligação mínima com ela
//! e o empacotamento em Ogg Opus (RFC 7845), formato aceito por OpenAI, Groq e Gemini.

use std::ffi::{c_int, c_void};
use std::io::Cursor;

use anyhow::{anyhow, bail};
use ogg::writing::{PacketWriteEndInfo, PacketWriter};

use crate::audio::TARGET_RATE;

/// 20 ms a 16 kHz.
const FRAME: usize = 320;
/// Voz em banda larga fica clara a 24 kbit/s.
const BITRATE: c_int = 24_000;
/// 0 (mais rápido) a 10 (melhor). Para voz a 24 kbit/s o tamanho e a clareza quase não mudam,
/// mas o tempo cai a ~1/3 do nível 8 (libopus sem SIMD: ~6 ms por segundo de áudio).
const COMPLEXITY: c_int = 3;

const OPUS_OK: c_int = 0;
const OPUS_APPLICATION_VOIP: c_int = 2048;
const OPUS_SET_BITRATE_REQUEST: c_int = 4002;
const OPUS_SET_COMPLEXITY_REQUEST: c_int = 4010;
const OPUS_SET_SIGNAL_REQUEST: c_int = 4024;
const OPUS_GET_LOOKAHEAD_REQUEST: c_int = 4027;
const OPUS_SIGNAL_VOICE: c_int = 3001;

unsafe extern "C" {
    fn opus_encoder_create(fs: i32, channels: c_int, application: c_int, error: *mut c_int) -> *mut c_void;
    fn opus_encoder_destroy(st: *mut c_void);
    fn opus_encoder_ctl(st: *mut c_void, request: c_int, ...) -> c_int;
    fn opus_encode_float(
        st: *mut c_void,
        pcm: *const f32,
        frame_size: c_int,
        data: *mut u8,
        max_data_bytes: i32,
    ) -> i32;
    fn opus_get_version_string() -> *const std::ffi::c_char;
}

struct Encoder(*mut c_void);

impl Encoder {
    fn new(complexity: c_int) -> anyhow::Result<Self> {
        let mut err = 0;
        // SAFETY: parâmetros válidos (16 kHz, mono); o ponteiro é checado antes do uso.
        let st = unsafe { opus_encoder_create(TARGET_RATE as i32, 1, OPUS_APPLICATION_VOIP, &mut err) };
        if st.is_null() || err != OPUS_OK {
            bail!("libopus: não foi possível criar o codificador ({err})");
        }
        let enc = Self(st);
        enc.ctl(OPUS_SET_BITRATE_REQUEST, BITRATE)?;
        enc.ctl(OPUS_SET_SIGNAL_REQUEST, OPUS_SIGNAL_VOICE)?;
        enc.ctl(OPUS_SET_COMPLEXITY_REQUEST, complexity)?;
        Ok(enc)
    }

    fn ctl(&self, request: c_int, value: c_int) -> anyhow::Result<()> {
        // SAFETY: pedidos "SET" recebem um opus_int32 por valor.
        let r = unsafe { opus_encoder_ctl(self.0, request, value) };
        if r != OPUS_OK { Err(anyhow!("libopus: ctl {request} falhou ({r})")) } else { Ok(()) }
    }

    /// Atraso do codificador, em amostras de 16 kHz.
    fn lookahead(&self) -> usize {
        let mut v: i32 = 0;
        // SAFETY: OPUS_GET_LOOKAHEAD escreve um opus_int32 no ponteiro recebido.
        let r = unsafe { opus_encoder_ctl(self.0, OPUS_GET_LOOKAHEAD_REQUEST, &mut v as *mut i32) };
        if r == OPUS_OK { v.max(0) as usize } else { 0 }
    }

    fn encode(&self, frame: &[f32], out: &mut [u8]) -> anyhow::Result<usize> {
        debug_assert_eq!(frame.len(), FRAME);
        // SAFETY: `frame` tem exatamente FRAME amostras e `out` tem `out.len()` bytes livres.
        let n =
            unsafe { opus_encode_float(self.0, frame.as_ptr(), FRAME as c_int, out.as_mut_ptr(), out.len() as i32) };
        if n < 0 { Err(anyhow!("libopus: falha ao codificar ({n})")) } else { Ok(n as usize) }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: criado por opus_encoder_create e destruído uma única vez.
        unsafe { opus_encoder_destroy(self.0) }
    }
}

pub fn version() -> String {
    // SAFETY: a libopus devolve uma string C estática.
    unsafe { std::ffi::CStr::from_ptr(opus_get_version_string()) }.to_string_lossy().into_owned()
}

/// Amostras mono de 16 kHz → arquivo Ogg Opus.
pub fn encode_ogg(samples: &[f32]) -> anyhow::Result<Vec<u8>> {
    encode_ogg_with(samples, COMPLEXITY)
}

pub fn encode_ogg_with(samples: &[f32], complexity: i32) -> anyhow::Result<Vec<u8>> {
    let enc = Encoder::new(complexity)?;
    let lookahead = enc.lookahead();
    // Granule positions do Ogg Opus são sempre contadas a 48 kHz.
    let scale = (48_000 / TARGET_RATE) as u64;
    let pre_skip = (lookahead as u64 * scale) as u16;
    let serial = 0x5769_7370; // "Wisp"

    let mut out = Cursor::new(Vec::with_capacity(samples.len() / 8 + 1024));
    {
        let mut w = PacketWriter::new(&mut out);
        let mut head = Vec::with_capacity(19);
        head.extend_from_slice(b"OpusHead");
        head.push(1); // versão
        head.push(1); // canais
        head.extend_from_slice(&pre_skip.to_le_bytes());
        head.extend_from_slice(&TARGET_RATE.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes()); // ganho
        head.push(0); // mapeamento: mono/estéreo
        w.write_packet(head, serial, PacketWriteEndInfo::EndPage, 0)?;

        let vendor = format!("Wisper ({})", version());
        let mut tags = Vec::new();
        tags.extend_from_slice(b"OpusTags");
        tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        tags.extend_from_slice(vendor.as_bytes());
        tags.extend_from_slice(&0u32.to_le_bytes()); // sem comentários
        w.write_packet(tags, serial, PacketWriteEndInfo::EndPage, 0)?;

        // Frames extras com silêncio esvaziam o atraso interno do codificador.
        let total = samples.len() + lookahead;
        let frames = total.div_ceil(FRAME).max(1);
        let final_granule = pre_skip as u64 + samples.len() as u64 * scale;
        let mut frame = [0f32; FRAME];
        let mut packet = vec![0u8; 1500];
        for i in 0..frames {
            let start = i * FRAME;
            frame.fill(0.0);
            if start < samples.len() {
                let end = (start + FRAME).min(samples.len());
                for (d, s) in frame.iter_mut().zip(&samples[start..end]) {
                    *d = s.clamp(-1.0, 1.0);
                }
            }
            let n = enc.encode(&frame, &mut packet)?;
            let last = i + 1 == frames;
            let granule = if last { final_granule } else { pre_skip as u64 + ((i + 1) * FRAME) as u64 * scale };
            let info = if last { PacketWriteEndInfo::EndStream } else { PacketWriteEndInfo::NormalPacket };
            w.write_packet(packet[..n].to_vec(), serial, info, granule)?;
        }
    }
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn opus_decoder_create(fs: i32, channels: c_int, error: *mut c_int) -> *mut c_void;
        fn opus_decode_float(
            st: *mut c_void,
            data: *const u8,
            len: i32,
            pcm: *mut f32,
            frame_size: c_int,
            fec: c_int,
        ) -> c_int;
        fn opus_decoder_destroy(st: *mut c_void);
    }

    /// Decodifica de volta com a própria libopus, respeitando o pre-skip do cabeçalho.
    fn decode_ogg(data: &[u8]) -> (u32, Vec<f32>) {
        let mut r = ogg::reading::PacketReader::new(Cursor::new(data));
        let head = r.read_packet_expected().unwrap();
        assert_eq!(&head.data[..8], b"OpusHead");
        let pre_skip = u16::from_le_bytes([head.data[10], head.data[11]]) as usize / 3;
        let rate = u32::from_le_bytes(head.data[12..16].try_into().unwrap());
        let tags = r.read_packet_expected().unwrap();
        assert_eq!(&tags.data[..8], b"OpusTags");
        let mut err = 0;
        let dec = unsafe { opus_decoder_create(16_000, 1, &mut err) };
        assert!(!dec.is_null());
        let mut pcm = Vec::new();
        let mut buf = vec![0f32; 5760];
        while let Some(p) = r.read_packet().unwrap() {
            let n = unsafe { opus_decode_float(dec, p.data.as_ptr(), p.data.len() as i32, buf.as_mut_ptr(), 5760, 0) };
            assert!(n > 0);
            pcm.extend_from_slice(&buf[..n as usize]);
        }
        unsafe { opus_decoder_destroy(dec) };
        (rate, pcm.split_off(pre_skip))
    }

    #[test]
    fn roundtrip_preserves_voice_and_is_small() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tools/audio/ditado.wav");
        let input = crate::audio::read_wav_16k(std::path::Path::new(path)).unwrap();
        let ogg = encode_ogg(&input).unwrap();
        let wav_bytes = input.len() * 2 + 44;
        assert!(ogg.len() * 8 < wav_bytes, "Opus {} bytes vs WAV {wav_bytes}", ogg.len());

        let (rate, out) = decode_ogg(&ogg);
        assert_eq!(rate, 16_000);
        assert!(out.len() >= input.len());
        // Correlação entre o original e o decodificado (alinhados pelo pre-skip).
        let n = input.len();
        let dot: f64 = input.iter().zip(&out[..n]).map(|(a, b)| (*a as f64) * (*b as f64)).sum();
        let ea: f64 = input.iter().map(|a| (*a as f64).powi(2)).sum();
        let eb: f64 = out[..n].iter().map(|b| (*b as f64).powi(2)).sum();
        let corr = dot / (ea.sqrt() * eb.sqrt());
        assert!(corr > 0.9, "correlação {corr}");
    }

    #[test]
    fn empty_input_still_valid() {
        let ogg = encode_ogg(&[]).unwrap();
        let (_, out) = decode_ogg(&ogg);
        assert!(out.len() < FRAME * 2);
    }
}
