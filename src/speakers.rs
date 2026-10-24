//! Quem está falando: impressão de voz de cada fala (CAM++ via sherpa-onnx, no processador),
//! agrupamento das falas por pessoa e vozes conhecidas, com nome, entre uma reunião e outra.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use serde::{Deserialize, Serialize};

use crate::settings::data_dir;

/// Semelhança (cosseno) a partir da qual duas vozes são da mesma pessoa.
pub const SAME: f32 = 0.45;
/// Semelhança mínima com uma voz conhecida para mostrar o nome dela.
const KNOWN: f32 = 0.5;
/// Falas mais curtas que isto não têm voz suficiente para identificar quem fala.
pub const MIN_SECS: f32 = 1.0;

pub struct Extractor(sherpa_onnx::SpeakerEmbeddingExtractor);

impl Extractor {
    /// Carrega o modelo, baixando-o na primeira vez (27 MB).
    pub fn load() -> anyhow::Result<Self> {
        let lm = crate::local::manager();
        let m = &crate::local::SPEAKER_MODEL;
        lm.install_model(m, || {});
        let deadline = Instant::now() + Duration::from_secs(300);
        while !lm.model_installed(m) {
            if let Some(e) = lm.download_of(&format!("model:{}", m.id)).and_then(|d| d.error) {
                bail!("não foi possível baixar o modelo de vozes: {e}");
            }
            if Instant::now() > deadline {
                bail!("o download do modelo de vozes demorou demais");
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        let config = sherpa_onnx::SpeakerEmbeddingExtractorConfig {
            model: Some(lm.model_path(m).to_string_lossy().into_owned()),
            num_threads: 2,
            ..Default::default()
        };
        sherpa_onnx::SpeakerEmbeddingExtractor::create(&config).map(Self).context("modelo de vozes inválido")
    }

    /// Impressão de voz normalizada (16 kHz mono).
    pub fn embed(&self, samples: &[f32]) -> Option<Vec<f32>> {
        let stream = self.0.create_stream()?;
        stream.accept_waveform(16_000, samples);
        stream.input_finished();
        if !self.0.is_ready(&stream) {
            return None;
        }
        self.0.compute(&stream).map(normalized)
    }
}

fn normalized(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
    v.iter_mut().for_each(|x| *x /= n);
    v
}

pub fn cos(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Média ponderada pela duração, normalizada.
pub fn mix(a: &[f32], wa: f32, b: &[f32], wb: f32) -> Vec<f32> {
    normalized(a.iter().zip(b).map(|(x, y)| x * wa + y * wb).collect())
}

pub struct Cluster {
    pub centroid: Vec<f32>,
    pub secs: f32,
}

/// Agrupa as falas por pessoa. Cada item é (impressão de voz, segundos); devolve o grupo de
/// cada item (None para itens sem voz) e os grupos, numerados por ordem de aparição.
pub fn cluster(items: &[(Option<&[f32]>, f32)]) -> (Vec<Option<usize>>, Vec<Cluster>) {
    // 1. Passada gulosa: cada fala entra no grupo mais parecido ou abre um novo.
    let mut groups: Vec<Cluster> = Vec::new();
    for (e, secs) in items {
        let Some(e) = e else { continue };
        let best = groups.iter().enumerate().map(|(i, g)| (i, cos(&g.centroid, e))).max_by(|a, b| a.1.total_cmp(&b.1));
        match best {
            Some((i, s)) if s >= SAME => {
                let g = &mut groups[i];
                g.centroid = mix(&g.centroid, g.secs, e, *secs);
                g.secs += secs;
            }
            _ => groups.push(Cluster { centroid: e.to_vec(), secs: *secs }),
        }
    }
    // 2. Junta grupos parecidos (a mesma pessoa partida em dois no começo da reunião).
    loop {
        let mut best = (0, 0, SAME);
        for i in 0..groups.len() {
            for j in i + 1..groups.len() {
                let s = cos(&groups[i].centroid, &groups[j].centroid);
                if s >= best.2 {
                    best = (i, j, s);
                }
            }
        }
        if best.0 == best.1 {
            break;
        }
        let g = groups.remove(best.1);
        let h = &mut groups[best.0];
        h.centroid = mix(&h.centroid, h.secs, &g.centroid, g.secs);
        h.secs += g.secs;
    }
    // 3. Reatribui cada fala ao grupo mais parecido e refaz os centros.
    let assign: Vec<Option<usize>> = items
        .iter()
        .map(|(e, _)| {
            let e = (*e)?;
            groups.iter().enumerate().max_by(|a, b| cos(&a.1.centroid, e).total_cmp(&cos(&b.1.centroid, e))).map(|(i, _)| i)
        })
        .collect();
    let mut order: Vec<usize> = Vec::new();
    for g in assign.iter().flatten() {
        if !order.contains(g) {
            order.push(*g);
        }
    }
    let mut out: Vec<Cluster> = order.iter().map(|_| Cluster { centroid: Vec::new(), secs: 0.0 }).collect();
    let assign: Vec<Option<usize>> = assign.iter().map(|g| g.map(|g| order.iter().position(|&o| o == g).unwrap())).collect();
    for ((e, secs), g) in items.iter().zip(&assign) {
        if let (Some(e), Some(g)) = (e, g) {
            let c = &mut out[*g];
            c.centroid = if c.centroid.is_empty() { e.to_vec() } else { mix(&c.centroid, c.secs, e, *secs) };
            c.secs += secs;
        }
    }
    (assign, out)
}

/// Uma voz conhecida: o nome e a impressão de voz média da pessoa.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Voice {
    pub name: String,
    pub embedding: Vec<f32>,
    pub secs: f32,
}

fn voices_path() -> PathBuf {
    data_dir().join("voices.json")
}

pub fn known() -> Vec<Voice> {
    std::fs::read_to_string(voices_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_known(voices: &[Voice]) {
    if let Ok(json) = serde_json::to_string(voices) {
        let _ = std::fs::write(voices_path(), json);
    }
}

/// Nome da voz conhecida mais parecida com o grupo, se houver.
pub fn identify(voices: &[Voice], centroid: &[f32]) -> Option<String> {
    voices
        .iter()
        .map(|v| (v, cos(&v.embedding, centroid)))
        .filter(|(_, s)| *s >= KNOWN)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(v, _)| v.name.clone())
}

/// Guarda a voz com o nome (ou atualiza a pessoa que já tem esse nome). `replaces` é o nome
/// que a voz tinha antes, quando o usuário corrige um nome errado.
pub fn remember(name: &str, centroid: &[f32], secs: f32, replaces: Option<&str>) {
    let mut voices = known();
    if let Some(old) = replaces.filter(|o| !o.eq_ignore_ascii_case(name)) {
        voices.retain(|v| !v.name.eq_ignore_ascii_case(old));
    }
    match voices.iter_mut().find(|v| v.name.eq_ignore_ascii_case(name)) {
        Some(v) => {
            // shortcut: média limitada a 10 min de fala, para a voz se adaptar com o tempo.
            let w = v.secs.min(600.0);
            v.embedding = mix(&v.embedding, w, centroid, secs);
            v.secs = w + secs;
            v.name = name.to_string();
        }
        None => voices.push(Voice { name: name.to_string(), embedding: centroid.to_vec(), secs }),
    }
    save_known(&voices);
}

pub fn forget(name: &str) {
    let mut voices = known();
    voices.retain(|v| v.name != name);
    save_known(&voices);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(seed: usize, noise: f32, k: usize) -> Vec<f32> {
        // Vetores quase ortogonais por pessoa, com variação por fala.
        normalized((0..64).map(|i| if i % 4 == seed { 1.0 } else { 0.0 } + noise * (((i * 31 + k * 17) % 13) as f32 / 13.0 - 0.5)).collect())
    }

    #[test]
    fn groups_by_person_in_order_of_appearance() {
        let es = [voice(2, 0.6, 1), voice(0, 0.6, 2), voice(2, 0.6, 3), voice(1, 0.6, 4), voice(0, 0.6, 5)];
        let mut items: Vec<(Option<&[f32]>, f32)> = es.iter().map(|e| (Some(e.as_slice()), 3.0)).collect();
        items.insert(2, (None, 0.5));
        let (assign, groups) = cluster(&items);
        assert_eq!(assign, [Some(0), Some(1), None, Some(0), Some(2), Some(1)]);
        assert_eq!(groups.len(), 3);
        assert!((groups[0].secs - 6.0).abs() < 1e-6);
        let voices = vec![Voice { name: "Ana".into(), embedding: voice(1, 0.0, 0), secs: 30.0 }];
        assert_eq!(identify(&voices, &groups[2].centroid).as_deref(), Some("Ana"));
        assert_eq!(identify(&voices, &groups[0].centroid), None);
    }
}
