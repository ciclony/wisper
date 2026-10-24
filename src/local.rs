//! IA local e offline: Whisper (whisper.cpp) para voz → texto e Gemma (llama.cpp) para a
//! formatação. Nada de assinatura ou chave de API.
//!
//! O Wisper baixa os binários oficiais da ggml-org e os modelos do Hugging Face para
//! `%LOCALAPPDATA%\Wisper\local`, sobe `whisper-server` / `llama-server` como processos
//! filhos (sem janela, presos a um Job Object que os encerra junto com o app) e conversa
//! com eles por HTTP em 127.0.0.1. O modelo fica carregado na GPU entre um ditado e outro.
//!
//! No Linux os dois servidores (Vulkan, que também roda no processador) vêm no pacote
//! Flatpak, ao lado do `wisper`; só os modelos são baixados.

use std::collections::HashMap;
use std::io::{Read, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, bail};
use parking_lot::Mutex;
use serde_json::json;

// ---------------------------------------------------------------- catálogo

const WHISPER_RELEASE: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/b5454";
/// whisper-server com Vulkan (AMD/Intel), compilado por .github/workflows/whisper-vulkan.yml
/// e embutido pelo tools/package.ps1; vazio em compilações sem ele.
#[cfg(windows)]
const WHISPER_VULKAN_ZIP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/whisper-vulkan.zip"));
#[cfg(not(windows))]
const WHISPER_VULKAN_ZIP: &[u8] = &[];

/// Há whisper-server com Vulkan: embutido no app (Windows) ou no pacote (Linux).
fn vulkan_whisper() -> bool {
    cfg!(target_os = "linux") || !WHISPER_VULKAN_ZIP.is_empty()
}
const LLAMA_RELEASE: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b11711";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Engine {
    WhisperCuda,
    WhisperVulkan,
    WhisperCpu,
    LlamaVulkan,
}

impl Engine {
    fn dir_name(self) -> &'static str {
        match self {
            Engine::WhisperCuda => "whisper-cuda",
            // A versão no nome faz um Wisper atualizado extrair o motor novo.
            Engine::WhisperVulkan => "whisper-vulkan-b5454",
            Engine::WhisperCpu => "whisper-cpu",
            Engine::LlamaVulkan => "llama-vulkan",
        }
    }
    fn url(self) -> String {
        if cfg!(target_os = "linux") {
            return String::new(); // os servidores vêm no pacote
        }
        match self {
            Engine::WhisperCuda => format!("{WHISPER_RELEASE}/whisper-bin-win-cuda-12.4.0-x64.zip"),
            Engine::WhisperCpu => format!("{WHISPER_RELEASE}/whisper-bin-x64.zip"),
            Engine::WhisperVulkan => String::new(), // embutido no app
            Engine::LlamaVulkan => format!("{LLAMA_RELEASE}/llama-b11711-bin-win-vulkan-x64.zip"),
        }
    }
    fn exe(self) -> &'static str {
        let name = match self {
            Engine::WhisperCuda | Engine::WhisperVulkan | Engine::WhisperCpu => "whisper-server.exe",
            Engine::LlamaVulkan => "llama-server.exe",
        };
        if cfg!(windows) { name } else { name.trim_end_matches(".exe") }
    }
    pub fn label(self) -> &'static str {
        match self {
            Engine::WhisperCuda => "motor whisper.cpp (CUDA, ~650 MB)",
            Engine::WhisperVulkan => "motor whisper.cpp (Vulkan, incluído no app)",
            Engine::WhisperCpu => "motor whisper.cpp (CPU, ~9 MB)",
            Engine::LlamaVulkan => "motor llama.cpp (Vulkan, ~30 MB)",
        }
    }
    pub fn download_id(self) -> String {
        format!("engine:{}", self.dir_name())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ModelInfo {
    pub id: &'static str,
    pub file: &'static str,
    pub url: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub size_mb: u64,
    /// Para LLMs: usar raciocínio curto (modelos pequenos acertam mais as autocorreções).
    pub reasoning: bool,
}

pub const WHISPER_MODELS: [ModelInfo; 4] = [
    ModelInfo {
        id: "base",
        file: "ggml-base-q8_0.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base-q8_0.bin",
        label: "Whisper Base",
        description: "Leve e rápido, mesmo sem GPU. Erra mais nomes e palavras difíceis.",
        size_mb: 78,
        reasoning: false,
    },
    ModelInfo {
        id: "small",
        file: "ggml-small-q8_0.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q8_0.bin",
        label: "Whisper Small",
        description: "Bom equilíbrio para computadores sem placa de vídeo dedicada.",
        size_mb: 252,
        reasoning: false,
    },
    ModelInfo {
        id: "turbo",
        file: "ggml-large-v3-turbo-q5_0.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
        label: "Whisper Large v3 Turbo",
        description: "Alta precisão em português; instantâneo em GPU (≈0,2 s para 15 s de fala).",
        size_mb: 547,
        reasoning: false,
    },
    ModelInfo {
        id: "large",
        file: "ggml-large-v3-q5_0.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-q5_0.bin",
        label: "Whisper Large v3",
        description: "Precisão máxima, um pouco mais lento que o Turbo.",
        size_mb: 1031,
        reasoning: false,
    },
];

pub const LLM_MODELS: [ModelInfo; 3] = [
    ModelInfo {
        id: "gemma-4-e2b",
        file: "gemma-4-E2B-it-Q4_0.gguf",
        url: "https://huggingface.co/ggml-org/gemma-4-E2B-it-GGUF/resolve/main/gemma-4-E2B-it-Q4_0.gguf",
        label: "Gemma 4 E2B",
        description: "Pequeno, para máquinas modestas. Formatação básica.",
        size_mb: 2710,
        reasoning: true,
    },
    ModelInfo {
        id: "gemma-4-e4b",
        file: "gemma-4-E4B-it-Q4_0.gguf",
        url: "https://huggingface.co/ggml-org/gemma-4-E4B-it-GGUF/resolve/main/gemma-4-E4B-it-Q4_0.gguf",
        label: "Gemma 4 E4B",
        description: "Boa formatação com raciocínio curto (≈2 s). Para GPUs com 6–11 GB.",
        size_mb: 4378,
        reasoning: true,
    },
    ModelInfo {
        id: "gemma-4-12b",
        file: "gemma-4-12B-it-Q4_0.gguf",
        url: "https://huggingface.co/ggml-org/gemma-4-12B-it-GGUF/resolve/main/gemma-4-12B-it-Q4_0.gguf",
        label: "Gemma 4 12B",
        description: "Melhor qualidade e ainda rápido (≈0,6 s) em GPUs com 12 GB ou mais.",
        size_mb: 6885,
        reasoning: false,
    },
];

/// Impressão de voz para saber quem fala nas reuniões (CAM++ do 3D-Speaker, roda no processador).
pub const SPEAKER_MODEL: ModelInfo = ModelInfo {
    id: "voices",
    file: "3dspeaker_campplus_sv_zh_en_16k-common_advanced.onnx",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx",
    label: "Reconhecimento de vozes",
    description: "Identifica quem está falando nas reuniões.",
    size_mb: 27,
    reasoning: false,
};

pub fn whisper_model(id: &str) -> &'static ModelInfo {
    WHISPER_MODELS.iter().find(|m| m.id == id).unwrap_or(&WHISPER_MODELS[2])
}

pub fn llm_model(id: &str) -> &'static ModelInfo {
    LLM_MODELS.iter().find(|m| m.id == id).unwrap_or(&LLM_MODELS[1])
}

// ---------------------------------------------------------------- hardware

#[derive(Clone, Debug, Default)]
pub struct Hardware {
    /// Placa NVIDIA com driver CUDA.
    pub nvidia: bool,
    /// Placa de vídeo principal (a com mais memória dedicada), de qualquer fabricante.
    pub gpu_name: Option<String>,
    pub vram_gb: u64,
}

impl Hardware {
    pub fn whisper_engine(&self, force_cpu: bool) -> Engine {
        if force_cpu {
            Engine::WhisperCpu
        } else if self.nvidia {
            Engine::WhisperCuda
        } else if self.gpu_name.is_some() && vulkan_whisper() {
            Engine::WhisperVulkan
        } else {
            Engine::WhisperCpu
        }
    }

    pub fn recommended_whisper(&self) -> &'static str {
        // Placas integradas (pouca memória dedicada) ficam com o modelo menor.
        if self.whisper_engine(false) != Engine::WhisperCpu && (self.nvidia || self.vram_gb >= 4) { "turbo" } else { "small" }
    }

    pub fn recommended_llm(&self) -> &'static str {
        match self.vram_gb {
            v if v >= 12 => "gemma-4-12b",
            v if v >= 6 => "gemma-4-e4b",
            _ => "gemma-4-e2b",
        }
    }

    pub fn summary(&self) -> String {
        let Some(name) = &self.gpu_name else {
            return "Nenhuma placa de vídeo detectada — a IA local roda no processador (mais lenta).".into();
        };
        let api = match self.whisper_engine(false) {
            Engine::WhisperCuda => "CUDA/Vulkan",
            Engine::WhisperVulkan => "Vulkan",
            _ => return format!("{name} — o Whisper roda no processador e o llama.cpp usa a placa (Vulkan)."),
        };
        format!("{name} ({} GB) — a IA local roda na placa de vídeo ({api}).", self.vram_gb)
    }
}

/// Placas de vídeo pelo Vulkan, perguntando ao llama-server do pacote; fica com a de mais
/// memória (ex.: "  Vulkan0: NVIDIA GeForce RTX 4070 (12282 MiB, 11500 MiB free)").
#[cfg(target_os = "linux")]
fn detect_hardware() -> Hardware {
    let Some(exe) = bundled_exe(Engine::LlamaVulkan) else { return Hardware::default() };
    let Ok(out) = Command::new(exe).arg("--list-devices").stdin(Stdio::null()).output() else { return Hardware::default() };
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    parse_devices(&text)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_devices(text: &str) -> Hardware {
    let mut best: Option<(String, u64)> = None;
    for line in text.lines() {
        let Some((_, rest)) = line.trim().split_once(": ") else { continue };
        let Some((name, mem)) = rest.rsplit_once(" (") else { continue };
        let Some(mib) = mem.split_whitespace().next().and_then(|m| m.parse::<u64>().ok()) else { continue };
        // Renderização por software não conta como placa de vídeo.
        let soft = ["llvmpipe", "lavapipe", "swiftshader"].iter().any(|s| name.to_lowercase().contains(s));
        if !soft && best.as_ref().is_none_or(|b| mib > b.1) {
            best = Some((name.trim().to_string(), mib));
        }
    }
    match best {
        Some((name, mib)) => Hardware { nvidia: false, gpu_name: Some(name), vram_gb: (mib + 512) / 1024 },
        None => Hardware::default(),
    }
}

/// Servidor que vem no pacote, ao lado do executável do Wisper.
#[cfg(target_os = "linux")]
fn bundled_exe(e: Engine) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join(e.exe())).filter(|p| p.exists())
}

/// Placas de vídeo pelo DXGI (NVIDIA, AMD e Intel); fica com a de mais memória dedicada.
#[cfg(windows)]
fn detect_hardware() -> Hardware {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
    let mut best: Option<(String, u32, usize)> = None;
    unsafe {
        if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
            let mut i = 0;
            while let Ok(adapter) = factory.EnumAdapters1(i) {
                i += 1;
                let Ok(d) = adapter.GetDesc1() else { continue };
                // Pula o "Microsoft Basic Render Driver" (renderização por software).
                if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || d.VendorId == 0x1414 {
                    continue;
                }
                if best.as_ref().is_none_or(|b| d.DedicatedVideoMemory > b.2) {
                    let len = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
                    best = Some((String::from_utf16_lossy(&d.Description[..len]).trim().to_string(), d.VendorId, d.DedicatedVideoMemory));
                }
            }
        }
    }
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let cuda = Path::new(&windir).join("System32").join("nvcuda.dll").exists();
    match best {
        Some((name, vendor, mem)) => Hardware {
            nvidia: vendor == 0x10DE && cuda,
            gpu_name: Some(name),
            vram_gb: ((mem as u64) + (512 << 20)) >> 30,
        },
        None => Hardware::default(),
    }
}

// ---------------------------------------------------------------- downloads

#[derive(Clone, Debug, Default)]
pub struct Download {
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
    pub finished: bool,
}

impl Download {
    pub fn fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { (self.done as f64 / self.total as f64) as f32 }
    }
}

// ---------------------------------------------------------------- servidores

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct Server {
    child: Child,
    port: u16,
    model: PathBuf,
    engine: Engine,
    no_gpu: bool,
}

impl Server {
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ServerState {
    Stopped,
    Loading,
    Ready(String),
    Failed(String),
}

pub struct LocalManager {
    pub hardware: Hardware,
    root: PathBuf,
    downloads: Mutex<HashMap<String, Download>>,
    cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Até dois Whisper carregados (o do ditado e o das reuniões), o usado por último primeiro.
    whisper: Mutex<Vec<Server>>,
    llama: Mutex<Option<Server>>,
    whisper_state: Mutex<ServerState>,
    llama_state: Mutex<ServerState>,
    #[cfg_attr(not(windows), allow(dead_code))]
    job: Mutex<Option<isize>>,
}

static LOCAL: OnceLock<LocalManager> = OnceLock::new();

pub fn manager() -> &'static LocalManager {
    LOCAL.get_or_init(LocalManager::new)
}

impl LocalManager {
    fn new() -> Self {
        let root = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("Wisper").join("local");
        let _ = std::fs::create_dir_all(root.join("models"));
        let _ = std::fs::create_dir_all(root.join("engines"));
        Self {
            hardware: detect_hardware(),
            root,
            downloads: Mutex::new(HashMap::new()),
            cancels: Mutex::new(HashMap::new()),
            whisper: Mutex::new(Vec::new()),
            llama: Mutex::new(None),
            whisper_state: Mutex::new(ServerState::Stopped),
            llama_state: Mutex::new(ServerState::Stopped),
            job: Mutex::new(None),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn engine_dir(&self, e: Engine) -> PathBuf {
        self.root.join("engines").join(e.dir_name())
    }

    pub fn model_path(&self, m: &ModelInfo) -> PathBuf {
        self.root.join("models").join(m.file)
    }

    pub fn engine_installed(&self, e: Engine) -> bool {
        self.find_exe(e).is_some() || (e == Engine::WhisperVulkan && !WHISPER_VULKAN_ZIP.is_empty())
    }

    /// Extrai o motor Vulkan embutido no app (na primeira vez que for usado).
    fn unpack_vulkan(&self) -> anyhow::Result<()> {
        if self.find_exe(Engine::WhisperVulkan).is_some() {
            return Ok(());
        }
        if WHISPER_VULKAN_ZIP.is_empty() {
            bail!("esta compilação do Wisper não inclui o motor Vulkan");
        }
        let tmp = self.root.join("whisper-vulkan.zip.part");
        std::fs::write(&tmp, WHISPER_VULKAN_ZIP).context("sem permissão para gravar o motor")?;
        let dir = self.engine_dir(Engine::WhisperVulkan);
        let _ = std::fs::remove_dir_all(&dir);
        let result = extract_zip(&tmp, &dir).context("falha ao extrair o motor Vulkan");
        let _ = std::fs::remove_file(&tmp);
        result
    }

    fn find_exe(&self, e: Engine) -> Option<PathBuf> {
        #[cfg(target_os = "linux")]
        if let Some(p) = bundled_exe(e) {
            return Some(p);
        }
        let dir = self.engine_dir(e);
        let direct = dir.join(e.exe());
        if direct.exists() {
            return Some(direct);
        }
        // Os zips do whisper.cpp trazem os arquivos dentro de "Release/".
        let nested = dir.join("Release").join(e.exe());
        nested.exists().then_some(nested)
    }

    pub fn model_installed(&self, m: &ModelInfo) -> bool {
        self.model_path(m).exists()
    }

    pub fn downloads(&self) -> HashMap<String, Download> {
        self.downloads.lock().clone()
    }

    pub fn download_of(&self, id: &str) -> Option<Download> {
        self.downloads.lock().get(id).cloned()
    }

    pub fn is_downloading(&self, id: &str) -> bool {
        self.downloads.lock().get(id).is_some_and(|d| !d.finished)
    }

    pub fn whisper_state(&self) -> ServerState {
        self.whisper_state.lock().clone()
    }

    pub fn llama_state(&self) -> ServerState {
        self.llama_state.lock().clone()
    }

    /// Baixa (em segundo plano) o motor necessário e o modelo, se ainda não existirem.
    pub fn install(&'static self, engine: Engine, model: &'static ModelInfo, on_progress: impl Fn() + Send + Sync + 'static) {
        let on_progress = Arc::new(on_progress);
        if !self.engine_installed(engine) && !self.is_downloading(&engine.download_id()) {
            let cb = on_progress.clone();
            self.spawn_download(engine.download_id(), engine.url(), DownloadKind::Engine(engine), move || cb());
        }
        self.install_model(model, move || on_progress());
    }

    /// Baixa (em segundo plano) só o modelo, se ainda não existir.
    pub fn install_model(&'static self, model: &'static ModelInfo, on_progress: impl Fn() + Send + Sync + 'static) {
        let id = format!("model:{}", model.id);
        if !self.model_installed(model) && !self.is_downloading(&id) {
            self.spawn_download(id, model.url.into(), DownloadKind::Model(model), on_progress);
        }
    }

    pub fn cancel(&self, id: &str) {
        if let Some(flag) = self.cancels.lock().get(id) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub fn remove_model(&self, m: &ModelInfo) -> anyhow::Result<()> {
        // Se o modelo estiver carregado, encerra o servidor antes de apagar.
        self.unload_whisper(m);
        let mut s = self.llama.lock();
        if s.as_ref().is_some_and(|srv| srv.model == self.model_path(m)) {
            *s = None;
            *self.llama_state.lock() = ServerState::Stopped;
        }
        drop(s);
        std::fs::remove_file(self.model_path(m)).context("não foi possível apagar o modelo")?;
        self.downloads.lock().remove(&format!("model:{}", m.id));
        Ok(())
    }

    fn spawn_download(&'static self, id: String, url: String, kind: DownloadKind, notify: impl Fn() + Send + 'static) {
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancels.lock().insert(id.clone(), cancel.clone());
        self.downloads.lock().insert(id.clone(), Download::default());
        std::thread::spawn(move || {
            let result = self.download(&id, &url, &kind, &cancel, &notify);
            let mut map = self.downloads.lock();
            if let Some(d) = map.get_mut(&id) {
                d.finished = true;
                if let Err(e) = result {
                    log::error!("download {id}: {e:#}");
                    d.error = Some(format!("{e:#}"));
                }
            }
            drop(map);
            self.cancels.lock().remove(&id);
            notify();
        });
    }

    fn download(
        &self,
        id: &str,
        url: &str,
        kind: &DownloadKind,
        cancel: &AtomicBool,
        notify: &(impl Fn() + Send),
    ) -> anyhow::Result<()> {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(None)
            .user_agent(concat!("Wisper/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let mut resp = client.get(url).send().context("falha de rede no download")?;
        if !resp.status().is_success() {
            bail!("o servidor respondeu {}", resp.status());
        }
        let total = resp.content_length().unwrap_or(0);
        let tmp = self.root.join(format!("{}.part", id.replace(':', "-")));
        let mut file = std::fs::File::create(&tmp).context("sem permissão para gravar o download")?;
        let mut buf = vec![0u8; 1 << 20];
        let mut done = 0u64;
        let mut last_notify = Instant::now();
        loop {
            if cancel.load(Ordering::SeqCst) {
                drop(file);
                let _ = std::fs::remove_file(&tmp);
                bail!("download cancelado");
            }
            let n = resp.read(&mut buf).context("conexão interrompida durante o download")?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).context("disco cheio ou sem permissão")?;
            done += n as u64;
            if last_notify.elapsed() > Duration::from_millis(150) {
                if let Some(d) = self.downloads.lock().get_mut(id) {
                    d.done = done;
                    d.total = total;
                }
                notify();
                last_notify = Instant::now();
            }
        }
        file.flush()?;
        drop(file);
        if total > 0 && done != total {
            let _ = std::fs::remove_file(&tmp);
            bail!("download incompleto ({done} de {total} bytes)");
        }
        match kind {
            DownloadKind::Model(m) => {
                std::fs::rename(&tmp, self.model_path(m)).context("não foi possível salvar o modelo")?;
            }
            DownloadKind::Engine(e) => {
                let dir = self.engine_dir(*e);
                let _ = std::fs::remove_dir_all(&dir);
                extract_zip(&tmp, &dir).context("falha ao extrair o motor")?;
                let _ = std::fs::remove_file(&tmp);
                if self.find_exe(*e).is_none() {
                    bail!("o pacote baixado não contém {}", e.exe());
                }
            }
        }
        if let Some(d) = self.downloads.lock().get_mut(id) {
            d.done = done;
            d.total = total.max(done);
        }
        Ok(())
    }

    /// Mata processos filhos junto com o Wisper (mesmo se o app travar ou for encerrado).
    #[cfg(windows)]
    fn assign_to_job(&self, child: &Child) {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        let mut job = self.job.lock();
        unsafe {
            if job.is_none() {
                if let Ok(h) = CreateJobObjectW(None, None) {
                    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                    let _ = SetInformationJobObject(
                        h,
                        JobObjectExtendedLimitInformation,
                        &info as *const _ as *const _,
                        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    );
                    *job = Some(h.0 as isize);
                }
            }
            if let Some(h) = *job {
                let _ = AssignProcessToJobObject(HANDLE(h as *mut _), HANDLE(child.as_raw_handle() as *mut _));
            }
        }
    }

    fn spawn_server(&self, engine: Engine, args: &[String], log_name: &str) -> anyhow::Result<(Child, u16)> {
        let exe = self.find_exe(engine).ok_or_else(|| anyhow!("{} não instalado", engine.label()))?;
        let port = free_port()?;
        let log = std::fs::File::create(self.root.join(log_name)).ok();
        let mut cmd = Command::new(&exe);
        cmd.args(args)
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .current_dir(exe.parent().unwrap_or(Path::new(".")))
            .stdin(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        #[cfg(target_os = "linux")]
        unsafe {
            // O filho recebe SIGTERM se o Wisper morrer (equivale ao Job Object do Windows).
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        match log {
            Some(f) => {
                let f2 = f.try_clone().ok();
                cmd.stdout(Stdio::from(f));
                if let Some(f2) = f2 {
                    cmd.stderr(Stdio::from(f2));
                }
            }
            None => {
                cmd.stdout(Stdio::null()).stderr(Stdio::null());
            }
        }
        let child = cmd.spawn().with_context(|| format!("não foi possível iniciar {}", exe.display()))?;
        #[cfg(windows)]
        self.assign_to_job(&child);
        Ok((child, port))
    }

    /// Garante o whisper-server rodando com o modelo pedido e devolve a URL base.
    pub fn ensure_whisper(&self, model: &ModelInfo, force_cpu: bool) -> anyhow::Result<String> {
        let path = self.model_path(model);
        if !path.exists() {
            bail!("Baixe o modelo {} em \"Contas e IA → IA local\".", model.label);
        }
        // Qualquer motor serve para CPU: os builds de GPU também rodam no processador com --no-gpu.
        let gpu = self.hardware.whisper_engine(force_cpu);
        let (engine, mut no_gpu) = if gpu != Engine::WhisperCpu && self.engine_installed(gpu) {
            (gpu, false)
        } else if self.engine_installed(Engine::WhisperCpu) {
            (Engine::WhisperCpu, false)
        } else if let Some(e) = [Engine::WhisperCuda, Engine::WhisperVulkan].into_iter().find(|e| self.engine_installed(*e)) {
            (e, true)
        } else {
            bail!("Baixe o motor do Whisper em \"Contas e IA → IA local\".");
        };
        if engine == Engine::WhisperVulkan {
            self.unpack_vulkan()?;
        }
        let mut slots = self.whisper.lock();
        if let Some(i) = slots.iter_mut().position(|srv| srv.alive() && srv.model == path && srv.engine == engine && srv.no_gpu == no_gpu) {
            let srv = slots.remove(i);
            let url = srv.url();
            slots.insert(0, srv);
            return Ok(url);
        }
        slots.retain_mut(|srv| srv.alive() && srv.model != path);
        slots.truncate(1);
        *self.whisper_state.lock() = ServerState::Loading;
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8);
        let args: Vec<String> = vec![
            "-m".into(),
            path.to_string_lossy().to_string(),
            "-l".into(),
            "auto".into(),
            "-t".into(),
            threads.to_string(),
            "--inference-path".into(),
            "/v1/audio/transcriptions".into(),
        ];
        let start = |no_gpu: bool| {
            let mut args = args.clone();
            if no_gpu {
                args.push("--no-gpu".into());
            }
            let (child, port) = self.spawn_server(engine, &args, "whisper-server.log")?;
            let mut srv = Server { child, port, model: path.clone(), engine, no_gpu };
            wait_whisper_ready(&mut srv)?;
            Ok::<_, anyhow::Error>(srv)
        };
        let mut result = start(no_gpu);
        if let (Engine::WhisperVulkan, false, Err(e)) = (engine, no_gpu, &result) {
            // Driver sem Vulkan ou placa incompatível: o mesmo motor roda no processador.
            log::warn!("whisper na GPU (Vulkan) falhou, usando o processador: {e:#}");
            no_gpu = true;
            result = start(true);
        }
        let result = result.map(|srv| {
            let url = srv.url();
            slots.insert(0, srv);
            url
        });
        *self.whisper_state.lock() = match &result {
            Ok(_) => ServerState::Ready(match engine {
                Engine::WhisperCuda if !no_gpu => "carregado na GPU (CUDA)".into(),
                Engine::WhisperVulkan if !no_gpu => "carregado na GPU (Vulkan)".into(),
                _ => "carregado no processador".into(),
            }),
            Err(e) => ServerState::Failed(format!("{e:#}")),
        };
        result
    }

    /// Garante o llama-server rodando com o modelo pedido e devolve a URL base.
    pub fn ensure_llama(&self, model: &ModelInfo) -> anyhow::Result<String> {
        let path = self.model_path(model);
        if !path.exists() {
            bail!("Baixe o modelo {} em \"Contas e IA → IA local\".", model.label);
        }
        if !self.engine_installed(Engine::LlamaVulkan) {
            bail!("Baixe o motor do llama.cpp em \"Contas e IA → IA local\".");
        }
        let mut slot = self.llama.lock();
        if let Some(srv) = slot.as_mut() {
            if srv.alive() && srv.model == path {
                return Ok(srv.url());
            }
        }
        *slot = None;
        *self.llama_state.lock() = ServerState::Loading;
        let mut args: Vec<String> = vec![
            "-m".into(),
            path.to_string_lossy().to_string(),
            "-ngl".into(),
            "99".into(),
            "-c".into(),
            "8192".into(),
            "-np".into(),
            "1".into(),
            "--jinja".into(),
            "--no-webui".into(),
        ];
        if model.reasoning {
            // Raciocínio curto: modelos pequenos acertam bem mais as autocorreções.
            args.extend(["--reasoning", "on", "--reasoning-budget", "200"].map(String::from));
        } else {
            args.extend(["--reasoning", "off"].map(String::from));
        }
        let result = (|| {
            let (child, port) = self.spawn_server(Engine::LlamaVulkan, &args, "llama-server.log")?;
            let mut srv = Server { child, port, model: path.clone(), engine: Engine::LlamaVulkan, no_gpu: false };
            wait_llama_ready(&mut srv)?;
            let url = srv.url();
            *slot = Some(srv);
            Ok::<_, anyhow::Error>(url)
        })();
        *self.llama_state.lock() = match &result {
            Ok(_) => ServerState::Ready(if self.hardware.gpu_name.is_some() {
                "carregado na GPU (Vulkan)".into()
            } else {
                "carregado".into()
            }),
            Err(e) => ServerState::Failed(format!("{e:#}")),
        };
        result
    }

    /// Descarrega um modelo do Whisper, se estiver carregado (libera a memória da placa).
    pub fn unload_whisper(&self, m: &ModelInfo) {
        let mut slots = self.whisper.lock();
        slots.retain(|srv| srv.model != self.model_path(m));
        if slots.is_empty() {
            *self.whisper_state.lock() = ServerState::Stopped;
        }
    }

    pub fn unload_all(&self) {
        self.whisper.lock().clear();
        *self.llama.lock() = None;
        *self.whisper_state.lock() = ServerState::Stopped;
        *self.llama_state.lock() = ServerState::Stopped;
    }

    pub fn disk_usage_mb(&self) -> u64 {
        fn walk(p: &Path) -> u64 {
            std::fs::read_dir(p)
                .map(|rd| {
                    rd.filter_map(Result::ok)
                        .map(|e| {
                            let path = e.path();
                            if path.is_dir() { walk(&path) } else { e.metadata().map(|m| m.len()).unwrap_or(0) }
                        })
                        .sum()
                })
                .unwrap_or(0)
        }
        walk(&self.root) / (1024 * 1024)
    }
}

enum DownloadKind {
    Engine(Engine),
    Model(&'static ModelInfo),
}

fn free_port() -> anyhow::Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?.port())
}

fn extract_zip(zip_path: &Path, dest: &Path) -> anyhow::Result<()> {
    let file = std::fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    std::fs::create_dir_all(dest)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else { continue };
        let out = dest.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = std::fs::File::create(&out)?;
        std::io::copy(&mut entry, &mut f)?;
    }
    Ok(())
}

fn http() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder().timeout(Duration::from_secs(30)).build().expect("cliente HTTP")
}

/// Espera o modelo carregar e faz uma transcrição de aquecimento (compila kernels da GPU).
fn wait_whisper_ready(srv: &mut Server) -> anyhow::Result<()> {
    let silence = crate::audio::Recording { samples: vec![0.0; 8000], duration_ms: 500, peak: 0.0 }.to_wav();
    let deadline = Instant::now() + Duration::from_secs(180);
    while Instant::now() < deadline {
        if !srv.alive() {
            bail!("o whisper-server encerrou ao carregar o modelo (veja whisper-server.log)");
        }
        let form = reqwest::blocking::multipart::Form::new()
            .part("file", reqwest::blocking::multipart::Part::bytes(silence.clone()).file_name("a.wav"))
            .text("response_format", "json");
        if let Ok(r) = http().post(format!("{}/v1/audio/transcriptions", srv.url())).multipart(form).send() {
            if r.status().is_success() {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    bail!("o Whisper local demorou demais para carregar")
}

/// Espera o /health e faz uma geração curta de aquecimento (o Vulkan compila shaders na 1ª vez).
fn wait_llama_ready(srv: &mut Server) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(300);
    while Instant::now() < deadline {
        if !srv.alive() {
            bail!("o llama-server encerrou ao carregar o modelo (veja llama-server.log)");
        }
        if let Ok(r) = http().get(format!("{}/health", srv.url())).send() {
            if r.status().is_success() {
                let warm = json!({
                    "messages": [
                        { "role": "system", "content": "Você limpa ditados. Responda só com o texto final." },
                        { "role": "user", "content": "<transcript>\nteste de aquecimento\n</transcript>" }
                    ],
                    "max_tokens": 16
                });
                let _ = reqwest::blocking::Client::builder()
                    .timeout(Duration::from_secs(120))
                    .build()?
                    .post(format!("{}/v1/chat/completions", srv.url()))
                    .json(&warm)
                    .send();
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    bail!("o modelo local demorou demais para carregar")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_whisper_engine_by_gpu() {
        let none = Hardware::default();
        assert_eq!(none.whisper_engine(false), Engine::WhisperCpu);
        assert_eq!(none.recommended_whisper(), "small");
        let nvidia = Hardware { nvidia: true, gpu_name: Some("RTX".into()), vram_gb: 16 };
        assert_eq!(nvidia.whisper_engine(false), Engine::WhisperCuda);
        assert_eq!(nvidia.whisper_engine(true), Engine::WhisperCpu);
        let amd = Hardware { nvidia: false, gpu_name: Some("Radeon".into()), vram_gb: 16 };
        let vulkan = if vulkan_whisper() { Engine::WhisperVulkan } else { Engine::WhisperCpu };
        assert_eq!(amd.whisper_engine(false), vulkan);
        // Detecção real (sem placa no CI, só não pode falhar).
        println!("{}", detect_hardware().summary());
    }

    #[test]
    fn reads_vulkan_devices() {
        let out = "Available devices:\n  Vulkan0: NVIDIA GeForce RTX 4070 (12282 MiB, 11500 MiB free)\n  Vulkan1: llvmpipe (LLVM 19.1.7, 256 bits) (32000 MiB, 32000 MiB free)\n";
        let hw = parse_devices(out);
        assert_eq!(hw.gpu_name.as_deref(), Some("NVIDIA GeForce RTX 4070"));
        assert_eq!(hw.vram_gb, 12);
        assert!(parse_devices("Available devices:\n").gpu_name.is_none());
    }

    /// Dois modelos do Whisper ao mesmo tempo (ditado + reunião) sem recarregar:
    /// `WISPER_SECOND_WHISPER=base cargo test two_whisper_models -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn two_whisper_models() {
        let lm = manager();
        let main = crate::settings::global().read().local_whisper();
        let other = whisper_model(&std::env::var("WISPER_SECOND_WHISPER").unwrap());
        lm.install_model(other, || {});
        while !lm.model_installed(other) {
            assert!(lm.download_of(&format!("model:{}", other.id)).and_then(|d| d.error).is_none());
            std::thread::sleep(Duration::from_millis(300));
        }
        let a = lm.ensure_whisper(main, false).unwrap();
        let b = lm.ensure_whisper(other, false).unwrap();
        let t0 = Instant::now();
        assert_eq!(lm.ensure_whisper(main, false).unwrap(), a);
        assert_eq!(lm.ensure_whisper(other, false).unwrap(), b);
        assert!(t0.elapsed() < Duration::from_millis(100), "recarregou: {:?}", t0.elapsed());
        lm.unload_whisper(other);
        assert_eq!(lm.whisper.lock().len(), 1);
        println!("{a} / {b}: sem recarregar");
    }

    #[test]
    #[cfg(windows)]
    fn bundled_vulkan_engine_extracts() {
        if WHISPER_VULKAN_ZIP.is_empty() {
            return; // compilação sem o motor (ex.: `cargo test` no CI)
        }
        let dir = std::env::temp_dir().join(format!("wisper-vk-{}", std::process::id()));
        let zip = dir.with_extension("zip");
        std::fs::write(&zip, WHISPER_VULKAN_ZIP).unwrap();
        extract_zip(&zip, &dir).unwrap();
        assert!(dir.join("whisper-server.exe").exists() && dir.join("ggml-vulkan.dll").exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&zip);
    }
}
