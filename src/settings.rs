//! Configurações persistidas em `%APPDATA%\Wisper\settings.json`.
//! Chaves de API são cifradas com DPAPI (vinculadas ao usuário do Windows).

use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::keys;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ThemeChoice {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum AsrProvider {
    OpenAI,
    Groq,
    Gemini,
    Custom,
}

impl AsrProvider {
    pub const ALL: [AsrProvider; 4] = [Self::OpenAI, Self::Groq, Self::Gemini, Self::Custom];

    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAI => "OpenAI",
            Self::Groq => "Groq (Whisper)",
            Self::Gemini => "Google Gemini",
            Self::Custom => "Servidor compatível (local/Whisper)",
        }
    }

    pub fn key_id(self) -> &'static str {
        match self {
            Self::OpenAI => "openai",
            Self::Groq => "groq",
            Self::Gemini => "gemini",
            Self::Custom => "custom",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::OpenAI => "gpt-4o-transcribe",
            Self::Groq => "whisper-large-v3-turbo",
            Self::Gemini => "gemini-flash-latest",
            Self::Custom => "whisper-1",
        }
    }

    pub fn suggested_models(self) -> &'static [&'static str] {
        match self {
            Self::OpenAI => &["gpt-4o-transcribe", "gpt-4o-mini-transcribe", "whisper-1"],
            Self::Groq => &["whisper-large-v3-turbo", "whisper-large-v3"],
            Self::Gemini => &["gemini-flash-latest", "gemini-3.5-transcribe", "gemini-flash-lite-latest"],
            Self::Custom => &["whisper-1", "Systran/faster-whisper-large-v3"],
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum LlmProvider {
    None,
    Anthropic,
    OpenAI,
    Gemini,
    Groq,
    Ollama,
    Custom,
}

impl LlmProvider {
    pub const ALL: [LlmProvider; 7] = [
        Self::Anthropic,
        Self::OpenAI,
        Self::Gemini,
        Self::Groq,
        Self::Ollama,
        Self::Custom,
        Self::None,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Nenhum (texto bruto)",
            Self::Anthropic => "Anthropic Claude",
            Self::OpenAI => "OpenAI",
            Self::Gemini => "Google Gemini",
            Self::Groq => "Groq",
            Self::Ollama => "Ollama (local)",
            Self::Custom => "Servidor compatível com OpenAI",
        }
    }

    pub fn key_id(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Anthropic => "anthropic",
            Self::OpenAI => "openai",
            Self::Gemini => "gemini",
            Self::Groq => "groq",
            Self::Ollama => "",
            Self::Custom => "custom",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Anthropic => "claude-opus-5-5",
            Self::OpenAI => "gpt-5-mini",
            Self::Gemini => "gemini-flash-latest",
            Self::Groq => "llama-3.3-70b-versatile",
            Self::Ollama => "llama3.2",
            Self::Custom => "",
        }
    }

    pub fn suggested_models(self) -> &'static [&'static str] {
        match self {
            Self::None => &[],
            Self::Anthropic => &["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"],
            Self::OpenAI => &["gpt-5-mini", "gpt-5", "gpt-4.1-mini"],
            Self::Gemini => &["gemini-flash-latest", "gemini-pro-latest", "gemini-flash-lite-latest"],
            Self::Groq => &["llama-3.3-70b-versatile", "openai/gpt-oss-120b"],
            Self::Ollama => &["llama3.2", "qwen2.5", "gemma3"],
            Self::Custom => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum InsertMethod {
    Paste,
    Type,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Style {
    Default,
    Formal,
    Casual,
    VeryCasual,
    Technical,
}

impl Style {
    pub const ALL: [Style; 5] = [
        Self::Default,
        Self::Formal,
        Self::Casual,
        Self::VeryCasual,
        Self::Technical,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Padrão",
            Self::Formal => "Formal",
            Self::Casual => "Casual",
            Self::VeryCasual => "Bem casual",
            Self::Technical => "Técnico / código",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Default => "Pontuação e maiúsculas corretas, tom neutro.",
            Self::Formal => "Frases completas e bem pontuadas, ideal para e-mails e documentos.",
            Self::Casual => "Tom leve de conversa, mantém a pontuação.",
            Self::VeryCasual => "Minúsculas, sem ponto final — estilo chat.",
            Self::Technical => "Preserva termos técnicos, nomes de funções e arquivos.",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StyleRule {
    /// Trecho buscado no nome do executável ou no título da janela (sem diferenciar maiúsculas).
    pub pattern: String,
    pub style: Style,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snippet {
    pub trigger: String,
    pub expansion: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeChoice,
    /// "auto" ou código ISO-639-1 ("pt", "en", ...).
    pub language: String,
    pub microphone: Option<String>,

    pub hotkey_dictate: Vec<u32>,
    pub hotkey_command: Vec<u32>,
    /// Um toque rápido no atalho entra no modo mãos-livres.
    pub tap_to_lock: bool,
    pub max_recording_secs: u32,

    pub asr_provider: AsrProvider,
    pub llm_provider: LlmProvider,
    /// Modelo escolhido por provedor (chave = "asr:openai", "llm:anthropic", ...).
    pub models: BTreeMap<String, String>,
    pub custom_asr_url: String,
    pub custom_llm_url: String,
    pub ollama_url: String,

    pub insert_method: InsertMethod,
    pub use_context: bool,
    pub keep_last_audio: bool,
    pub autostart: bool,

    pub dictionary: Vec<String>,
    pub snippets: Vec<Snippet>,
    pub style_rules: Vec<StyleRule>,
    pub default_style: Style,

    /// Chaves de API cifradas (DPAPI + base64), por provedor.
    pub secrets: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        use crate::hotkey::vk;
        let rules = [
            ("slack", Style::Casual),
            ("discord", Style::VeryCasual),
            ("whatsapp", Style::VeryCasual),
            ("telegram", Style::VeryCasual),
            ("teams", Style::Casual),
            ("outlook", Style::Formal),
            ("thunderbird", Style::Formal),
            ("gmail", Style::Formal),
            ("winword", Style::Formal),
            ("code", Style::Technical),
            ("cursor", Style::Technical),
            ("windowsterminal", Style::Technical),
            ("idea", Style::Technical),
        ];
        Self {
            theme: ThemeChoice::System,
            language: "auto".into(),
            microphone: None,
            hotkey_dictate: vec![vk::CONTROL, vk::WIN],
            hotkey_command: vec![vk::CONTROL, vk::WIN, vk::ALT],
            tap_to_lock: true,
            max_recording_secs: 600,
            asr_provider: AsrProvider::OpenAI,
            llm_provider: LlmProvider::Anthropic,
            models: BTreeMap::new(),
            custom_asr_url: "http://localhost:8000/v1".into(),
            custom_llm_url: "http://localhost:1234/v1".into(),
            ollama_url: "http://localhost:11434/v1".into(),
            insert_method: InsertMethod::Paste,
            use_context: true,
            keep_last_audio: true,
            autostart: false,
            dictionary: Vec::new(),
            snippets: vec![Snippet {
                trigger: "meu email".into(),
                expansion: "seu.nome@exemplo.com".into(),
            }],
            style_rules: rules
                .iter()
                .map(|(p, s)| StyleRule { pattern: (*p).into(), style: *s })
                .collect(),
            default_style: Style::Default,
            secrets: BTreeMap::new(),
        }
    }
}

pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("WISPER_DATA_DIR") {
        let dir = PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    let dir = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Wisper");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        std::fs::read_to_string(settings_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let path = settings_path();
        let tmp = path.with_extension("json.tmp");
        if let Ok(json) = serde_json::to_string_pretty(self) {
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn asr_model(&self) -> String {
        self.model_for(&format!("asr:{}", self.asr_provider.key_id()), self.asr_provider.default_model())
    }

    pub fn llm_model(&self) -> String {
        self.model_for(&format!("llm:{:?}", self.llm_provider), self.llm_provider.default_model())
    }

    fn model_for(&self, key: &str, default: &str) -> String {
        self.models
            .get(key)
            .filter(|m| !m.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| default.to_string())
    }

    pub fn set_asr_model(&mut self, model: String) {
        self.models.insert(format!("asr:{}", self.asr_provider.key_id()), model);
    }

    pub fn set_llm_model(&mut self, model: String) {
        self.models.insert(format!("llm:{:?}", self.llm_provider), model);
    }

    pub fn secret(&self, id: &str) -> Option<String> {
        let enc = self.secrets.get(id)?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(enc).ok()?;
        let plain = keys::unprotect(&bytes)?;
        String::from_utf8(plain).ok().filter(|s| !s.is_empty())
    }

    pub fn set_secret(&mut self, id: &str, value: &str) {
        let value = value.trim();
        if value.is_empty() {
            self.secrets.remove(id);
            return;
        }
        if let Some(enc) = keys::protect(value.as_bytes()) {
            self.secrets
                .insert(id.to_string(), base64::engine::general_purpose::STANDARD.encode(enc));
        }
    }

    pub fn has_secret(&self, id: &str) -> bool {
        self.secrets.contains_key(id)
    }

    /// Estilo aplicável ao app em foco.
    pub fn style_for(&self, app: &str, title: &str) -> Style {
        let app = app.to_lowercase();
        let title = title.to_lowercase();
        self.style_rules
            .iter()
            .find(|r| {
                let p = r.pattern.trim().to_lowercase();
                !p.is_empty() && (app.contains(&p) || title.contains(&p))
            })
            .map(|r| r.style)
            .unwrap_or(self.default_style)
    }
}
