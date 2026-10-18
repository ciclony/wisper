//! Camada de provedores de IA.
//!
//! Dois papéis independentes (lição dos apps analisados: ASR → LLM):
//! - **ASR** (voz → texto bruto): OpenAI, Groq, Gemini ou servidor compatível (ex.: Whisper local).
//! - **LLM** (texto bruto + contexto → texto final): Claude, OpenAI, Gemini, Groq, Ollama...
//!
//! Gemini é multimodal, então quando ele faz os dois papéis usamos uma única chamada.

use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use base64::Engine as _;
use reqwest::blocking::{Client, multipart};
use serde_json::{Value, json};

use crate::settings::{AsrProvider, LlmProvider, Settings};

/// Cliente único: as conexões ficam abertas entre um ditado e outro (sem refazer DNS,
/// TCP e TLS a cada chamada, que custam 100–300 ms).
fn client() -> Client {
    static CLIENT: std::sync::OnceLock<Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .timeout(Duration::from_secs(90))
                .connect_timeout(Duration::from_secs(10))
                .pool_idle_timeout(Duration::from_secs(300))
                .tcp_keepalive(Duration::from_secs(30))
                .user_agent(concat!("Wisper/", env!("CARGO_PKG_VERSION")))
                .build()
                .expect("cliente HTTP")
        })
        .clone()
}

/// Abre de antemão a conexão com os serviços na nuvem que este ditado vai usar (chamado
/// ao começar a gravar), para a resposta não esperar pelo aperto de mão TLS.
pub fn prewarm(settings: &Settings) {
    let mut hosts: Vec<&str> = Vec::new();
    let mut add = |h: &'static str| {
        if !hosts.contains(&h) {
            hosts.push(h);
        }
    };
    match settings.llm_provider {
        LlmProvider::Gemini => add("https://generativelanguage.googleapis.com/"),
        LlmProvider::OpenAI => add("https://api.openai.com/"),
        LlmProvider::Anthropic => add("https://api.anthropic.com/"),
        LlmProvider::Groq => add("https://api.groq.com/"),
        LlmProvider::ChatGpt => {
            let _ = std::thread::Builder::new().name("prewarm".into()).spawn(crate::chatgpt::prewarm);
        }
        _ => {}
    }
    // Sem streaming, a gravação inteira vai para o reconhecedor ao soltar a tecla.
    if !settings.stream_audio || matches!(settings.asr_provider, AsrProvider::Groq) {
        match settings.asr_provider {
            AsrProvider::Gemini => add("https://generativelanguage.googleapis.com/"),
            AsrProvider::OpenAI => add("https://api.openai.com/"),
            AsrProvider::Groq => add("https://api.groq.com/"),
            _ => {}
        }
    }
    for url in hosts {
        let _ = std::thread::Builder::new().name("prewarm".into()).spawn(move || {
            let t0 = std::time::Instant::now();
            // Qualquer resposta serve: o que importa é a conexão ficar no pool.
            if client().head(url).timeout(Duration::from_secs(5)).send().is_ok() {
                log::debug!("conexão com {url} aberta em {} ms", t0.elapsed().as_millis());
            }
        });
    }
}

/// Problema na conta do usuário (sem créditos, chave inválida): tentar de novo com o mesmo
/// provedor não adianta, e a mensagem diz o que fazer.
#[derive(Debug)]
pub struct AccountProblem(pub String);

impl std::fmt::Display for AccountProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AccountProblem {}

/// Reconhece falta de créditos e chave inválida pelo código e pela mensagem do serviço.
pub fn account_problem(provider: &str, status: u16, code: &str, msg: &str) -> Option<AccountProblem> {
    let m = msg.to_lowercase();
    let billing = match provider {
        p if p.starts_with("OpenAI") => "platform.openai.com/settings/organization/billing",
        p if p.starts_with("Claude") || p.starts_with("Anthropic") => "console.anthropic.com/settings/billing",
        p if p.starts_with("Groq") => "console.groq.com/settings/billing",
        _ => "",
    };
    let no_credits = ["insufficient_quota", "credit_balance_exhausted", "billing_hard_limit_reached"].contains(&code)
        || m.contains("no credits remaining")
        || m.contains("exceeded your current quota")
        || m.contains("credit balance is too low");
    if no_credits {
        let fix = if billing.is_empty() { String::new() } else { format!(" Adicione créditos em {billing} ou") };
        return Some(AccountProblem(format!(
            "Sua conta {provider} está sem créditos.{fix} troque o provedor em \"Contas e IA\"."
        )));
    }
    let bad_key = status == 401
        || ["invalid_api_key", "API_KEY_INVALID", "authentication_error"].contains(&code)
        || m.contains("api key not valid")
        || m.contains("incorrect api key");
    bad_key.then(|| AccountProblem(format!("A chave de API do {provider} foi recusada. Confira a chave em \"Contas e IA\".")))
}

fn api_error(provider: &str, status: reqwest::StatusCode, body: &str) -> anyhow::Error {
    let v = serde_json::from_str::<Value>(body).ok();
    let code = v
        .as_ref()
        .and_then(|v| {
            v.pointer("/error/code")
                .or_else(|| v.pointer("/error/type"))
                .or_else(|| v.pointer("/error/details/0/reason"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .to_string();
    let msg = v
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.pointer("/error"))
                .or_else(|| v.pointer("/message"))
                .and_then(|m| m.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| body.chars().take(300).collect());
    if let Some(p) = account_problem(provider, status.as_u16(), &code, &msg) {
        return anyhow::Error::new(p);
    }
    let hint = match status.as_u16() {
        401 | 403 => " (verifique a chave de API)",
        404 => " (modelo ou endereço inexistente)",
        429 => " (limite de uso atingido)",
        _ => "",
    };
    anyhow!("{provider} respondeu {status}{hint}: {msg}")
}

fn key(settings: &Settings, id: &str, provider: &str) -> anyhow::Result<String> {
    settings
        .secret(id)
        .ok_or_else(|| anyhow!("Configure a chave de API do {provider} em \"Contas e IA\"."))
}

fn openai_base(settings: &Settings, asr: bool) -> anyhow::Result<(String, &'static str)> {
    Ok(if asr {
        match settings.asr_provider {
            AsrProvider::OpenAI => ("https://api.openai.com/v1".into(), "openai"),
            AsrProvider::Groq => ("https://api.groq.com/openai/v1".into(), "groq"),
            AsrProvider::Local => {
                let url = crate::local::manager().ensure_whisper(settings.local_whisper(), settings.whisper_force_cpu)?;
                (format!("{url}/v1"), "")
            }
            _ => (settings.custom_asr_url.trim_end_matches('/').to_string(), "custom"),
        }
    } else {
        match settings.llm_provider {
            LlmProvider::OpenAI => ("https://api.openai.com/v1".into(), "openai"),
            LlmProvider::Groq => ("https://api.groq.com/openai/v1".into(), "groq"),
            LlmProvider::Ollama => (settings.ollama_url.trim_end_matches('/').to_string(), ""),
            LlmProvider::Local => {
                let url = crate::local::manager().ensure_llama(settings.local_llm())?;
                (format!("{url}/v1"), "")
            }
            _ => (settings.custom_llm_url.trim_end_matches('/').to_string(), "custom"),
        }
    })
}

// ---------------------------------------------------------------- ASR

pub struct AsrInput<'a> {
    pub wav: &'a [u8],
    pub language: Option<&'a str>,
    /// Dica de vocabulário/contexto para o reconhecedor.
    pub prompt: &'a str,
}

pub fn transcribe(settings: &Settings, input: &AsrInput) -> anyhow::Result<String> {
    match settings.asr_provider {
        AsrProvider::Gemini => {
            let sys = crate::prompts::transcription_only(input.language);
            gemini_audio(settings, input.wav, &sys, input.prompt)
        }
        _ => openai_transcribe(settings, input),
    }
}

/// Áudio no formato de envio: Ogg Opus para a nuvem (se ativado) ou o WAV original.
struct Upload {
    bytes: Vec<u8>,
    mime: &'static str,
    file_name: &'static str,
    opus: bool,
}

fn upload(settings: &Settings, wav: &[u8], cloud: bool) -> Upload {
    let original = || Upload { bytes: wav.to_vec(), mime: "audio/wav", file_name: "audio.wav", opus: false };
    if !(cloud && settings.compress_audio) {
        return original();
    }
    let t0 = std::time::Instant::now();
    match crate::audio::wav_bytes_16k(wav).and_then(|s| crate::opus::encode_ogg(&s)) {
        Ok(bytes) => {
            log::info!(
                "áudio comprimido: {} KB WAV → {} KB Opus em {} ms",
                wav.len() / 1024,
                bytes.len() / 1024,
                t0.elapsed().as_millis()
            );
            Upload { bytes, mime: "audio/ogg", file_name: "audio.ogg", opus: true }
        }
        Err(e) => {
            log::warn!("compressão Opus falhou, enviando WAV: {e:#}");
            original()
        }
    }
}

fn openai_transcribe(settings: &Settings, input: &AsrInput) -> anyhow::Result<String> {
    let cloud = matches!(settings.asr_provider, AsrProvider::OpenAI | AsrProvider::Groq);
    let audio = upload(settings, input.wav, cloud);
    match openai_transcribe_with(settings, input, &audio) {
        // Servidor que não entende Ogg Opus: tenta de novo com o WAV original.
        Err(e) if audio.opus && e.to_string().contains("400") => {
            log::warn!("{} recusou o Opus ({e:#}); reenviando em WAV", settings.asr_provider.label());
            openai_transcribe_with(settings, input, &upload(settings, input.wav, false))
        }
        other => other,
    }
}

fn openai_transcribe_with(settings: &Settings, input: &AsrInput, audio: &Upload) -> anyhow::Result<String> {
    let (base, key_id) = openai_base(settings, true)?;
    let model = settings.asr_model();
    let mut form = multipart::Form::new()
        .part(
            "file",
            multipart::Part::bytes(audio.bytes.clone())
                .file_name(audio.file_name)
                .mime_str(audio.mime)?,
        )
        .text("model", model)
        .text("response_format", "json");
    if let Some(lang) = input.language {
        form = form.text("language", lang.to_string());
    }
    if !input.prompt.trim().is_empty() {
        form = form.text("prompt", input.prompt.to_string());
    }
    let mut req = client().post(format!("{base}/audio/transcriptions")).multipart(form);
    if !key_id.is_empty() {
        match settings.secret(key_id) {
            Some(k) => req = req.bearer_auth(k),
            None if key_id == "custom" => {}
            None => bail!("Configure a chave de API do {} em \"Contas e IA\".", settings.asr_provider.label()),
        }
    }
    let resp = req.send().context("falha de rede ao transcrever")?;
    let status = resp.status();
    let body = resp.text().unwrap_or_default();
    if !status.is_success() {
        return Err(api_error(settings.asr_provider.label(), status, &body));
    }
    let v: Value = serde_json::from_str(&body).context("resposta de transcrição inválida")?;
    Ok(v["text"].as_str().unwrap_or_default().trim().to_string())
}

/// Chamada multimodal ao Gemini: áudio + instruções → texto.
pub fn gemini_audio(settings: &Settings, wav: &[u8], system: &str, user: &str) -> anyhow::Result<String> {
    let k = key(settings, "gemini", "Google Gemini")?;
    let model = if settings.asr_provider == AsrProvider::Gemini {
        settings.asr_model()
    } else {
        settings.llm_model()
    };
    let body = |audio: &Upload| {
        json!({
            "systemInstruction": { "parts": [{ "text": system }] },
            "contents": [{
                "role": "user",
                "parts": [
                    { "inlineData": { "mimeType": audio.mime, "data": base64::engine::general_purpose::STANDARD.encode(&audio.bytes) } },
                    { "text": if user.trim().is_empty() { "Transcreva o áudio." } else { user } }
                ]
            }]
        })
    };
    let audio = upload(settings, wav, true);
    match gemini_call(&k, &model, &body(&audio)) {
        Err(e) if audio.opus && e.to_string().contains("400") => {
            log::warn!("Gemini recusou o Opus ({e:#}); reenviando em WAV");
            gemini_call(&k, &model, &body(&upload(settings, wav, false)))
        }
        other => other,
    }
}

/// Mensagem para o limite de uso (429) do Gemini: o limite por minuto passa sozinho em
/// segundos; o diário só no dia seguinte, e aí vale trocar de modelo ou de provedor.
fn gemini_quota_message(model: &str, body: &str) -> String {
    let free = if body.contains("free_tier") || body.contains("FreeTier") { "gratuito " } else { "" };
    if body.contains("PerMinute") {
        let wait = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| {
                v.pointer("/error/details")?.as_array()?.iter().find_map(|d| d["retryDelay"].as_str().map(String::from))
            })
            .and_then(|d| d.trim_end_matches('s').parse::<f64>().ok())
            .map(|s| format!(" em {} s", s.ceil() as u64))
            .unwrap_or_else(|| " em alguns segundos".into());
        return format!(
            "muitos pedidos ao Gemini em pouco tempo (limite por minuto do plano {free}do modelo {model}). Tente de novo{wait}."
        );
    }
    let alternative = if model.contains("flash-lite") {
        "use o Whisper local".to_string()
    } else {
        "troque o modelo (ex.: gemini-flash-lite-latest) ou use o Whisper local".to_string()
    };
    let when = if body.contains("PerDay") { " por hoje. Até lá" } else { ". Por enquanto" };
    format!("o limite {free}de uso do Gemini para o modelo {model} acabou{when}, {alternative} em \"Contas e IA\".")
}

fn gemini_call(api_key: &str, model: &str, body: &Value) -> anyhow::Result<String> {
    let url = format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent");
    let send = |body: &Value| {
        client()
            .post(&url)
            .header("x-goog-api-key", api_key)
            .json(body)
            .send()
            .context("falha de rede ao chamar o Gemini")
    };
    // Limpar um ditado não exige raciocínio longo: "low" corta a latência pela metade
    // nos modelos Flash 3.x. Modelos que não aceitam a opção recebem o pedido original.
    let mut tuned = body.clone();
    tuned["generationConfig"] = json!({ "thinkingConfig": { "thinkingLevel": "low" } });
    let mut resp = send(&tuned)?;
    if resp.status() == reqwest::StatusCode::BAD_REQUEST {
        resp = send(body)?;
    }
    // "Alta demanda" (503) costuma passar na hora: uma nova tentativa antes de desistir.
    if resp.status().is_server_error() {
        log::warn!("Gemini respondeu {}; tentando de novo", resp.status());
        std::thread::sleep(std::time::Duration::from_millis(300));
        resp = send(&tuned)?;
    }
    let status = resp.status();
    let text = resp.text().unwrap_or_default();
    if !status.is_success() {
        let mut err = api_error("Gemini", status, &text);
        if text.contains("API key not valid") {
            err = err.context("chave do Gemini inválida — confira em \"Contas e IA\"");
        }
        if status.as_u16() == 429 {
            return Err(anyhow!(gemini_quota_message(model, &text)));
        }
        return Err(err);
    }
    let v: Value = serde_json::from_str(&text).context("resposta do Gemini inválida")?;
    let parts = v
        .pointer("/candidates/0/content/parts")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();
    let out: String = parts
        .iter()
        .filter(|p| !p["thought"].as_bool().unwrap_or(false))
        .filter_map(|p| p["text"].as_str())
        .collect();
    if out.trim().is_empty() {
        let reason = v.pointer("/candidates/0/finishReason").and_then(|r| r.as_str()).unwrap_or("vazio");
        if reason != "STOP" {
            bail!("Gemini não retornou texto ({reason})");
        }
    }
    Ok(out.trim().to_string())
}

// ---------------------------------------------------------------- LLM

pub fn complete(settings: &Settings, system: &str, user: &str) -> anyhow::Result<String> {
    complete_with(settings, system, user, true)
}

/// `think = false` desliga o raciocínio dos modelos locais que o usam (o Gemma E2B/E4B
/// responde em ~0,1 s em vez de ~1,1 s). Só vale para o servidor local; os demais ignoram.
pub fn complete_with(settings: &Settings, system: &str, user: &str, think: bool) -> anyhow::Result<String> {
    match settings.llm_provider {
        LlmProvider::None => bail!("nenhum modelo de linguagem configurado"),
        LlmProvider::ChatGpt => {
            let token = crate::chatgpt::access_token(crate::settings::global())?;
            crate::chatgpt::complete(&token, &settings.chatgpt_model, system, user)
        }
        LlmProvider::Anthropic => anthropic(settings, system, user),
        LlmProvider::Gemini => {
            let k = key(settings, "gemini", "Google Gemini")?;
            let body = json!({
                "systemInstruction": { "parts": [{ "text": system }] },
                "contents": [{ "role": "user", "parts": [{ "text": user }] }]
            });
            gemini_call(&k, &settings.llm_model(), &body)
        }
        _ => openai_chat(settings, system, user, think),
    }
}

/// Claude via Messages API (HTTP direto: não há SDK oficial da Anthropic para Rust).
fn anthropic(settings: &Settings, system: &str, user: &str) -> anyhow::Result<String> {
    let k = key(settings, "anthropic", "Anthropic Claude")?;
    let model = settings.llm_model();
    // Modelos da geração 5 aceitam `effort`; "low" mantém a latência baixa
    // para uma tarefa curta como limpar um ditado.
    let gen5 = ["claude-opus-5", "claude-sonnet-5", "claude-haiku-5", "claude-fable-5"]
        .iter()
        .any(|p| model.starts_with(p));
    // Fallback no servidor quando o classificador de segurança recusa o pedido.
    let fallback = ["claude-opus-5", "claude-sonnet-5-5", "claude-fable-5"]
        .iter()
        .any(|p| model.starts_with(p));
    let mut body = json!({
        "model": model,
        "max_tokens": 8000,
        "system": system,
        "messages": [{ "role": "user", "content": user }],
    });
    if gen5 {
        body["output_config"] = json!({ "effort": "low" });
    }
    let mut req = client()
        .post("https://api.anthropic.com/v1/messages")
        .header("x-api-key", k)
        .header("anthropic-version", "2023-06-01");
    if fallback {
        body["fallbacks"] = json!("default");
        req = req.header("anthropic-beta", "server-side-fallback-2026-07-01");
    }
    let resp = req.json(&body).send().context("falha de rede ao chamar o Claude")?;
    let status = resp.status();
    let text = resp.text().unwrap_or_default();
    if !status.is_success() {
        return Err(api_error("Claude", status, &text));
    }
    let v: Value = serde_json::from_str(&text).context("resposta do Claude inválida")?;
    if v["stop_reason"].as_str() == Some("refusal") {
        bail!("o Claude recusou este pedido");
    }
    let out: String = v["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();
    Ok(out.trim().to_string())
}

/// Chat Completions compatível com OpenAI (OpenAI, Groq, Ollama, LM Studio, OpenRouter...).
fn openai_chat(settings: &Settings, system: &str, user: &str, think: bool) -> anyhow::Result<String> {
    let (base, key_id) = openai_base(settings, false)?;
    let model = settings.llm_model();
    if model.trim().is_empty() {
        bail!("Informe o nome do modelo em \"Contas e IA\".");
    }
    let mut body = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user }
        ]
    });
    // Limpeza de texto não precisa de criatividade; modelos locais variam muito com a temperatura padrão.
    if matches!(settings.llm_provider, LlmProvider::Local | LlmProvider::Ollama) {
        body["temperature"] = json!(0.2);
    }
    if settings.llm_provider == LlmProvider::Local && settings.local_llm().reasoning && !think {
        body["chat_template_kwargs"] = json!({ "enable_thinking": false });
    }
    if settings.llm_provider == LlmProvider::OpenAI && (model.starts_with("gpt-5") || model.starts_with('o')) {
        body["reasoning_effort"] = json!("low");
    }
    let mut req = client().post(format!("{base}/chat/completions")).json(&body);
    if !key_id.is_empty() {
        match settings.secret(key_id) {
            Some(k) => req = req.bearer_auth(k),
            None if key_id == "custom" => {}
            None => bail!("Configure a chave de API do {} em \"Contas e IA\".", settings.llm_provider.label()),
        }
    }
    let resp = req.send().context("falha de rede ao chamar o modelo")?;
    let status = resp.status();
    let text = resp.text().unwrap_or_default();
    if !status.is_success() {
        return Err(api_error(settings.llm_provider.label(), status, &text));
    }
    let v: Value = serde_json::from_str(&text).context("resposta do modelo inválida")?;
    Ok(v.pointer("/choices/0/message/content")
        .and_then(|c| c.as_str())
        .unwrap_or_default()
        .trim()
        .to_string())
}

// ---------------------------------------------------------------- Testes de conexão

/// Gera 1 s de silêncio em WAV para testar o reconhecedor.
fn silent_wav() -> Vec<u8> {
    crate::audio::Recording { samples: vec![0.0; 16_000], duration_ms: 1000, peak: 0.0 }.to_wav()
}

pub fn test_asr(settings: &Settings) -> anyhow::Result<String> {
    let wav = silent_wav();
    transcribe(settings, &AsrInput { wav: &wav, language: None, prompt: "" })?;
    Ok(format!("{} respondeu com sucesso ({})", settings.asr_provider.label(), settings.asr_model()))
}

pub fn test_llm(settings: &Settings) -> anyhow::Result<String> {
    if settings.llm_provider == LlmProvider::None {
        return Ok("Sem pós-processamento: o texto será inserido como transcrito.".into());
    }
    let out = complete(settings, "Responda apenas com a palavra OK.", "Teste de conexão.")?;
    Ok(format!(
        "{} respondeu \"{}\" ({})",
        settings.llm_provider.label(),
        out.chars().take(40).collect::<String>(),
        settings.llm_model()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gemini_quota_messages() {
        let minute = r#"{"error":{"code":429,"details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":"GenerateRequestsPerMinutePerProjectPerModel-FreeTier"}]},{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"22.5s"}]}}"#;
        let m = gemini_quota_message("gemini-flash-lite-latest", minute);
        assert!(m.contains("limite por minuto do plano gratuito") && m.ends_with("em 23 s."), "{m}");
        let day = r#"{"error":{"details":[{"violations":[{"quotaId":"GenerateRequestsPerDayPerProjectPerModel-FreeTier"}]}]}}"#;
        let m = gemini_quota_message("gemini-flash-lite-latest", day);
        assert!(m.contains("por hoje") && m.contains("use o Whisper local") && !m.contains("ex.:"), "{m}");
        let m = gemini_quota_message("gemini-3-flash", day);
        assert!(m.contains("ex.: gemini-flash-lite-latest"), "{m}");
    }
}
