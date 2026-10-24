//! Configurações persistidas em `%APPDATA%\Wisper\settings.json`.
//! Chaves de API são cifradas com DPAPI (vinculadas ao usuário do Windows); no Linux ficam
//! no chaveiro do sistema.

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
    Local,
    OpenAI,
    Groq,
    Gemini,
    Custom,
}

impl AsrProvider {
    pub const ALL: [AsrProvider; 5] = [Self::Local, Self::Gemini, Self::OpenAI, Self::Groq, Self::Custom];

    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Whisper local (offline, grátis)",
            Self::OpenAI => "OpenAI",
            Self::Groq => "Groq (Whisper)",
            Self::Gemini => "Google Gemini",
            Self::Custom => "Servidor compatível (OpenAI API)",
        }
    }

    pub fn key_id(self) -> &'static str {
        match self {
            Self::Local => "",
            Self::OpenAI => "openai",
            Self::Groq => "groq",
            Self::Gemini => "gemini",
            Self::Custom => "custom",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::Local => "",
            Self::OpenAI => "gpt-4o-transcribe",
            Self::Groq => "whisper-large-v3-turbo",
            Self::Gemini => "gemini-flash-lite-latest",
            Self::Custom => "whisper-1",
        }
    }

    pub fn suggested_models(self) -> &'static [&'static str] {
        match self {
            Self::Local => &[],
            Self::OpenAI => &["gpt-4o-transcribe", "gpt-4o-mini-transcribe", "whisper-1"],
            Self::Groq => &["whisper-large-v3-turbo", "whisper-large-v3"],
            Self::Gemini => &["gemini-flash-lite-latest", "gemini-flash-latest", "gemini-3.5-flash"],
            Self::Custom => &["whisper-1", "Systran/faster-whisper-large-v3"],
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum LlmProvider {
    None,
    Local,
    ChatGpt,
    Anthropic,
    OpenAI,
    Gemini,
    Groq,
    Ollama,
    Custom,
}

impl LlmProvider {
    pub const ALL: [LlmProvider; 9] = [
        Self::Local,
        Self::ChatGpt,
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
            Self::Local => "llama.cpp local (offline, grátis)",
            Self::ChatGpt => "ChatGPT (sua assinatura)",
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
            Self::Local => "",
            Self::ChatGpt => "",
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
            Self::Local => "",
            Self::ChatGpt => "",
            Self::Anthropic => "claude-opus-5-5",
            Self::OpenAI => "gpt-5-mini",
            Self::Gemini => "gemini-flash-lite-latest",
            Self::Groq => "llama-3.3-70b-versatile",
            Self::Ollama => "llama3.2",
            Self::Custom => "",
        }
    }

    pub fn suggested_models(self) -> &'static [&'static str] {
        match self {
            Self::None | Self::Local | Self::ChatGpt => &[],
            Self::Anthropic => &["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"],
            Self::OpenAI => &["gpt-5-mini", "gpt-5", "gpt-4.1-mini"],
            Self::Gemini => &["gemini-flash-lite-latest", "gemini-flash-latest", "gemini-pro-latest"],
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
    /// Inicia ou para a gravação de uma reunião.
    pub hotkey_meeting: Vec<u32>,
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
    /// Legado: sugestões pendentes de versões anteriores; `load` as move para `dictionary`.
    pub dictionary_suggestions: Vec<String>,
    /// Palavras removidas pelo usuário: o aprendizado automático não as adiciona de novo.
    pub dictionary_ignored: Vec<String>,
    /// Reler o campo depois do ditado e adicionar ao dicionário as palavras corrigidas.
    pub learn_corrections: bool,
    pub snippets: Vec<Snippet>,
    pub style_rules: Vec<StyleRule>,
    pub default_style: Style,

    /// Chaves de API cifradas (DPAPI + base64), por provedor.
    pub secrets: BTreeMap<String, String>,

    /// IA local: modelos escolhidos (ids do catálogo em local.rs; vazio = recomendado).
    pub local_whisper_model: String,
    pub local_llm_model: String,
    /// Forçar o Whisper local no processador, mesmo com placa de vídeo.
    pub whisper_force_cpu: bool,
    /// Carregar os modelos locais ao abrir o app (primeiro ditado sem espera).
    pub preload_local: bool,
    /// Transcrever durante a fala (WebSocket em tempo real ou trechos nas pausas).
    pub stream_audio: bool,
    /// Enviar o áudio à nuvem em Ogg Opus em vez de WAV.
    pub compress_audio: bool,
    /// Dispensa a IA de formatação quando o reconhecedor já entrega o texto pronto
    /// (Gemini Live no modo SMART) e o estilo não pede mudança de tom.
    pub skip_format_when_clean: bool,

    /// Reuniões: modelo do Whisper local só para elas (vazio = o mesmo do ditado).
    pub meeting_whisper_model: String,
    /// Reuniões: a IA revisa o texto transcrito antes do resumo.
    pub meeting_cleanup: bool,
    /// Reuniões: avisar quando um app de chamada (Teams, Zoom, Meet...) começa a usar o microfone.
    pub meeting_detect: bool,

    /// Identificador opaco desta máquina para o "Sign in with ChatGPT" (urn:uuid:...).
    pub chatgpt_host_id: String,
    /// Modelo do ChatGPT escolhido (slug da lista da conta).
    pub chatgpt_model: String,
    /// client_id emitido no primeiro login (reutilizado nos próximos).
    pub chatgpt_client_id: String,
}

impl Default for Settings {
    fn default() -> Self {
        use crate::hotkey::vk;
        let rules = [
            ("slack", Style::Casual),
            ("discord", Style::Casual),
            ("whatsapp", Style::Casual),
            ("telegram", Style::Casual),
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
            hotkey_meeting: vec![vk::CONTROL, vk::WIN, 0x4D], // M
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
            dictionary_suggestions: Vec::new(),
            dictionary_ignored: Vec::new(),
            learn_corrections: true,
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
            local_whisper_model: String::new(),
            local_llm_model: String::new(),
            whisper_force_cpu: false,
            preload_local: true,
            stream_audio: true,
            compress_audio: true,
            skip_format_when_clean: true,
            meeting_whisper_model: String::new(),
            meeting_cleanup: false,
            meeting_detect: true,
            chatgpt_host_id: String::new(),
            chatgpt_model: String::new(),
            chatgpt_client_id: String::new(),
        }
    }
}

static GLOBAL: std::sync::OnceLock<std::sync::Arc<parking_lot::RwLock<Settings>>> = std::sync::OnceLock::new();

/// Configurações compartilhadas do app (registradas em `main`).
pub fn global() -> &'static std::sync::Arc<parking_lot::RwLock<Settings>> {
    GLOBAL.get_or_init(|| std::sync::Arc::new(parking_lot::RwLock::new(Settings::load())))
}

pub fn set_global(s: std::sync::Arc<parking_lot::RwLock<Settings>>) {
    let _ = GLOBAL.set(s);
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
        let mut s: Self = std::fs::read_to_string(settings_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let pending = std::mem::take(&mut s.dictionary_suggestions);
        s.dictionary.extend(pending);
        s
    }

    pub fn save(&self) {
        let path = settings_path();
        let tmp = path.with_extension("json.tmp");
        if let Ok(json) = serde_json::to_string_pretty(self) {
            if std::fs::write(&tmp, json).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
                }
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn asr_model(&self) -> String {
        if self.asr_provider == AsrProvider::Local {
            return self.local_whisper().file.to_string();
        }
        self.model_for(&format!("asr:{}", self.asr_provider.key_id()), self.asr_provider.default_model())
    }

    pub fn llm_model(&self) -> String {
        match self.llm_provider {
            LlmProvider::Local => return self.local_llm().file.to_string(),
            LlmProvider::ChatGpt => return self.chatgpt_model.clone(),
            _ => {}
        }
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

    pub fn local_whisper(&self) -> &'static crate::local::ModelInfo {
        let id = if self.local_whisper_model.is_empty() {
            crate::local::manager().hardware.recommended_whisper()
        } else {
            &self.local_whisper_model
        };
        crate::local::whisper_model(id)
    }

    pub fn local_llm(&self) -> &'static crate::local::ModelInfo {
        let id = if self.local_llm_model.is_empty() {
            crate::local::manager().hardware.recommended_llm()
        } else {
            &self.local_llm_model
        };
        crate::local::llm_model(id)
    }

    /// Falta chave ou login para os provedores escolhidos (os locais não precisam).
    pub fn needs_ai_setup(&self) -> bool {
        let asr = match self.asr_provider {
            AsrProvider::Local | AsrProvider::Custom => false,
            other => !self.has_secret(other.key_id()),
        };
        let llm = match self.llm_provider {
            LlmProvider::None | LlmProvider::Local | LlmProvider::Ollama | LlmProvider::Custom => false,
            LlmProvider::ChatGpt => crate::chatgpt::credentials(self).is_none(),
            other => !self.has_secret(other.key_id()),
        };
        asr || llm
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
        // No executável vale o prefixo ("idea" → idea64); no título, só a palavra inteira,
        // para "code" não pegar "barcode" nem "Unicode".
        let in_title = |p: &str| {
            title.match_indices(p).any(|(i, _)| {
                let before = title[..i].chars().next_back();
                let after = title[i + p.len()..].chars().next();
                !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
            })
        };
        self.style_rules
            .iter()
            .find(|r| {
                let p = r.pattern.trim().to_lowercase();
                !p.is_empty() && (app.starts_with(&p) || in_title(&p))
            })
            .map(|r| r.style)
            .unwrap_or(self.default_style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_providers_need_no_key() {
        let mut s = Settings { secrets: Default::default(), ..Settings::default() };
        s.asr_provider = AsrProvider::Local;
        s.llm_provider = LlmProvider::Local;
        assert!(!s.needs_ai_setup());
        s.llm_provider = LlmProvider::Gemini;
        assert!(s.needs_ai_setup());
        s.llm_provider = LlmProvider::ChatGpt;
        assert!(s.needs_ai_setup());
    }
}
