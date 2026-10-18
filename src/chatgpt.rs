//! "Sign in with ChatGPT": usa o plano Plus/Pro do usuário na API Responses, sem chave de API.
//!
//! Segue a documentação oficial para apps locais/open-source
//! (developers.openai.com/siwc/token-sharing-open-source):
//! registro dinâmico (`client_id=dynamic_agent_client`), PKCE S256, callback HTTP em
//! 127.0.0.1, troca do código, validação do ID token e do escopo `chatgpt.tokens.use.direct`,
//! refresh com token rotativo e revogação ao sair.
//!
//! Limitação da OpenAI: o plano só cobre a API Responses (texto). Áudio/transcrição não são
//! permitidos — por isso o ChatGPT entra como provedor de *formatação*; a voz fica com o
//! Whisper local (ou outro provedor de transcrição).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, bail};
use base64::Engine as _;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::settings::Settings;

const AUTHORIZE: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const OIDC_CONFIG: &str = "https://auth.openai.com/.well-known/openid-configuration";
const RESOURCE: &str = "https://api.openai.com/v1";
const SCOPES: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const SECRET_ID: &str = "chatgpt";

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Credentials {
    pub email: String,
    pub name: String,
    pub subject: String,
    pub issuer: String,
    pub client_id: String,
    pub host_id: String,
    pub id_token: String,
    pub access_token: String,
    pub refresh_token: String,
    pub scopes: String,
    /// Unix (segundos).
    pub expires_at: i64,
    pub saved_at: i64,
}

/// Serializa refresh/login para não haver corrida com o refresh token rotativo.
static LOCK: Mutex<()> = Mutex::new(());

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random_bytes<const N: usize>() -> [u8; N] {
    use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
    let mut buf = [0u8; N];
    unsafe {
        let _ = BCryptGenRandom(None, &mut buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
    }
    buf
}

fn uuid_v4() -> String {
    let mut b = random_bytes::<16>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

pub fn credentials(settings: &Settings) -> Option<Credentials> {
    settings.secret(SECRET_ID).and_then(|s| serde_json::from_str(&s).ok())
}

fn save(settings: &mut Settings, c: &Credentials) {
    if let Ok(json) = serde_json::to_string(c) {
        settings.set_secret(SECRET_ID, &json);
    }
}

/// Cliente único, para reaproveitar a conexão entre ditados.
fn client() -> reqwest::blocking::Client {
    static CLIENT: std::sync::OnceLock<reqwest::blocking::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(60))
                .pool_idle_timeout(Duration::from_secs(300))
                .tcp_keepalive(Duration::from_secs(30))
                .user_agent(concat!("Wisper/", env!("CARGO_PKG_VERSION")))
                .build()
                .expect("cliente HTTP")
        })
        .clone()
}

/// Abre a conexão com o ChatGPT de antemão (ao começar a gravar).
pub fn prewarm() {
    let _ = client().head(format!("{RESOURCE}/")).timeout(Duration::from_secs(5)).send();
}

fn decode_jwt(token: &str) -> anyhow::Result<Value> {
    let payload = token.split('.').nth(1).ok_or_else(|| anyhow!("ID token malformado"))?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .context("ID token malformado")?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn open_browser(url: &str) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .creation_flags(0x0800_0000)
        .spawn()
        .context("não foi possível abrir o navegador")?;
    Ok(())
}

fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| urlencoding_decode(v))
    })
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn urlencoding_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn respond(stream: &mut TcpStream, ok: bool, msg: &str) {
    let (title, color) = if ok { ("Conectado ao ChatGPT", "#22c55e") } else { ("Não foi possível conectar", "#ef4444") };
    let html = format!(
        "<!doctype html><html lang=pt-BR><meta charset=utf-8><title>Wisper</title>\
         <body style=\"font-family:Segoe UI,sans-serif;background:#0f1115;color:#e8eaee;display:grid;place-items:center;height:100vh;margin:0\">\
         <div style=\"text-align:center;max-width:460px\"><div style=\"font-size:56px;color:{color}\">{}</div>\
         <h2>{title}</h2><p style=\"color:#959ca8\">{msg}</p><p style=\"color:#959ca8\">Você já pode fechar esta aba e voltar ao Wisper.</p></div></body></html>",
        if ok { "✓" } else { "!" }
    );
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
}

/// Fluxo completo de login (bloqueante; rode fora da thread da interface).
/// Retorna o e-mail da conta conectada.
pub fn sign_in(settings: &mut Settings) -> anyhow::Result<String> {
    let _guard = LOCK.lock();
    if settings.chatgpt_host_id.is_empty() {
        settings.chatgpt_host_id = format!("urn:uuid:{}", uuid_v4());
    }
    let host_id = settings.chatgpt_host_id.clone();
    let saved_client = settings.chatgpt_client_id.clone();
    let new_registration = saved_client.is_empty();

    // A porta pode variar; esquema, host e caminho precisam ser sempre os mesmos.
    let listener = TcpListener::bind("127.0.0.1:1455").or_else(|_| TcpListener::bind("127.0.0.1:0"))?;
    let port = listener.local_addr()?.port();
    let redirect = format!("http://127.0.0.1:{port}/auth/callback");

    let verifier = b64url(&random_bytes::<32>());
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
    let state = b64url(&random_bytes::<24>());
    let nonce = b64url(&random_bytes::<24>());

    let mut params = vec![
        ("client_id", if new_registration { "dynamic_agent_client".to_string() } else { saved_client.clone() }),
        ("ext_agent_host_id", host_id.clone()),
        ("response_type", "code".into()),
        ("redirect_uri", redirect.clone()),
        ("scope", SCOPES.into()),
        ("resource", RESOURCE.into()),
        ("state", state.clone()),
        ("nonce", nonce.clone()),
        ("code_challenge_method", "S256".into()),
        ("code_challenge", challenge),
    ];
    if new_registration {
        params.push(("agent_name_hint", "Wisper".into()));
    }
    let url = format!(
        "{AUTHORIZE}?{}",
        params.iter().map(|(k, v)| format!("{k}={}", urlencode(v))).collect::<Vec<_>>().join("&")
    );
    if cfg!(debug_assertions) && std::env::var_os("WISPER_NO_BROWSER").is_some() {
        // Testes: grava a URL em vez de abrir o navegador.
        std::fs::write(crate::settings::data_dir().join("chatgpt-auth-url.txt"), &url)?;
    } else {
        open_browser(&url)?;
    }

    // Espera o retorno do navegador (até 5 minutos).
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let (mut stream, query) = loop {
        if Instant::now() > deadline {
            bail!("tempo esgotado esperando o login no navegador");
        }
        match listener.accept() {
            Ok((mut s, _)) => {
                s.set_nonblocking(false)?;
                s.set_read_timeout(Some(Duration::from_secs(10)))?;
                let mut line = String::new();
                BufReader::new(s.try_clone()?).read_line(&mut line)?;
                // "GET /auth/callback?code=...&state=... HTTP/1.1"
                let target = line.split_whitespace().nth(1).unwrap_or("").to_string();
                if let Some(q) = target.strip_prefix("/auth/callback?") {
                    break (s, q.to_string());
                }
                let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(e.into()),
        }
    };

    let result = (|| -> anyhow::Result<String> {
        if query_param(&query, "state").as_deref() != Some(state.as_str()) {
            bail!("resposta de login inválida (state não confere)");
        }
        if let Some(err) = query_param(&query, "error") {
            if err == "access_denied" {
                bail!("o acesso foi recusado no ChatGPT. Para usar o plano, autorize o Wisper e confira se o uso do plano por apps está ativado nas configurações do ChatGPT.");
            }
            bail!("o ChatGPT retornou o erro \"{err}\"");
        }
        let code = query_param(&query, "code").ok_or_else(|| anyhow!("o ChatGPT não retornou o código de autorização"))?;
        let client_id = match (query_param(&query, "client_id"), new_registration) {
            (Some(id), true) => id,
            (None, true) => bail!("registro incompleto: o ChatGPT não informou o client_id emitido"),
            (Some(id), false) if id != saved_client => bail!("o client_id retornado não confere com o registro salvo"),
            (_, false) => saved_client.clone(),
        };

        let resp = client()
            .post(TOKEN)
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", client_id.as_str()),
                ("code", code.as_str()),
                ("code_verifier", verifier.as_str()),
                ("redirect_uri", redirect.as_str()),
                ("resource", RESOURCE),
            ])
            .send()
            .context("falha de rede ao concluir o login")?;
        let status = resp.status();
        let body: Value = resp.json().unwrap_or_default();
        if !status.is_success() {
            bail!("a troca do código falhou ({status}): {}", body["error_description"].as_str().or(body["error"].as_str()).unwrap_or(""));
        }

        let id_token = body["id_token"].as_str().unwrap_or_default().to_string();
        let claims = decode_jwt(&id_token)?;
        // O ID token chega direto do endpoint de token por TLS (OIDC Core 3.1.3.7):
        // validamos emissor, público, validade e nonce.
        let iss = claims["iss"].as_str().unwrap_or_default();
        if !iss.starts_with("https://auth.openai.com") {
            bail!("ID token de emissor inesperado: {iss}");
        }
        let aud_ok = match &claims["aud"] {
            Value::String(a) => *a == client_id,
            Value::Array(list) => list.iter().any(|a| a.as_str() == Some(client_id.as_str())),
            _ => false,
        };
        if !aud_ok {
            bail!("ID token não é destinado a este app");
        }
        if claims["exp"].as_i64().unwrap_or(0) < now() - 60 {
            bail!("ID token expirado");
        }
        if claims["nonce"].as_str() != Some(nonce.as_str()) {
            bail!("ID token com nonce inválido");
        }
        let scopes = body["scope"].as_str().unwrap_or_default().to_string();
        if !scopes.split_whitespace().any(|s| s == PLAN_SCOPE) {
            // Guarda o client_id mesmo assim: o próximo login reutiliza o registro.
            settings.chatgpt_client_id = client_id.clone();
            bail!("o login funcionou, mas o uso do plano do ChatGPT não foi liberado para o Wisper. Ative-o nas configurações do ChatGPT e entre novamente.");
        }
        let subject = claims["sub"].as_str().unwrap_or_default().to_string();
        if let Some(old) = credentials(settings) {
            if !old.subject.is_empty() && old.subject != subject {
                bail!("esta é uma conta diferente da conectada; saia da conta atual antes de entrar com outra");
            }
        }
        let creds = Credentials {
            email: claims["email"].as_str().unwrap_or_default().to_string(),
            name: claims["name"].as_str().unwrap_or_default().to_string(),
            subject,
            issuer: iss.to_string(),
            client_id: client_id.clone(),
            host_id: host_id.clone(),
            id_token,
            access_token: body["access_token"].as_str().unwrap_or_default().to_string(),
            refresh_token: body["refresh_token"].as_str().unwrap_or_default().to_string(),
            scopes,
            expires_at: now() + body["expires_in"].as_i64().unwrap_or(3600),
            saved_at: now(),
        };
        settings.chatgpt_client_id = client_id;
        save(settings, &creds);
        Ok(creds.email)
    })();

    match &result {
        Ok(email) => respond(&mut stream, true, &format!("Conta {email} conectada.")),
        Err(e) => respond(&mut stream, false, &format!("{e:#}")),
    }
    result
}

/// Access token válido (renova se estiver perto de expirar). Salva as credenciais renovadas.
pub fn access_token(settings_lock: &parking_lot::RwLock<Settings>) -> anyhow::Result<String> {
    let _guard = LOCK.lock();
    let creds = credentials(&settings_lock.read()).ok_or_else(|| anyhow!("Entre com sua conta do ChatGPT em \"Contas e IA\"."))?;
    if creds.expires_at - now() > 120 {
        return Ok(creds.access_token);
    }
    let resp = client()
        .post(TOKEN)
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", creds.client_id.as_str()),
            ("refresh_token", creds.refresh_token.as_str()),
            ("resource", RESOURCE),
        ])
        .send()
        .context("falha de rede ao renovar o login do ChatGPT")?;
    let status = resp.status();
    let body: Value = resp.json().unwrap_or_default();
    if !status.is_success() {
        bail!("a sessão do ChatGPT expirou ({status}). Entre novamente em \"Contas e IA\".");
    }
    let mut renewed = creds.clone();
    renewed.access_token = body["access_token"].as_str().unwrap_or_default().to_string();
    if let Some(r) = body["refresh_token"].as_str() {
        renewed.refresh_token = r.to_string();
    }
    if let Some(s) = body["scope"].as_str() {
        renewed.scopes = s.to_string();
    }
    renewed.expires_at = now() + body["expires_in"].as_i64().unwrap_or(3600);
    renewed.saved_at = now();
    let mut s = settings_lock.write();
    save(&mut s, &renewed);
    s.save();
    Ok(renewed.access_token)
}

/// Revoga a sessão na OpenAI e apaga as credenciais locais.
/// Retorna `false` se a revogação remota não pôde ser confirmada.
pub fn sign_out(settings: &mut Settings) -> bool {
    let _guard = LOCK.lock();
    let mut confirmed = true;
    if let Some(c) = credentials(settings) {
        confirmed = (|| -> anyhow::Result<()> {
            let cfg: Value = client().get(OIDC_CONFIG).send()?.json()?;
            let endpoint = cfg["revocation_endpoint"].as_str().ok_or_else(|| anyhow!("sem endpoint de revogação"))?;
            let r = client()
                .post(endpoint)
                .form(&[
                    ("token", c.refresh_token.as_str()),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", c.client_id.as_str()),
                ])
                .send()?;
            anyhow::ensure!(r.status().is_success(), "revogação respondeu {}", r.status());
            Ok(())
        })()
        .is_ok();
    }
    settings.set_secret(SECRET_ID, "");
    confirmed
}

#[derive(Clone, Debug)]
pub struct ChatModel {
    pub slug: String,
    pub name: String,
}

/// Resposta crua da lista de modelos (diagnóstico).
pub fn raw_models(token: &str) -> anyhow::Result<Value> {
    Ok(client().get(format!("{RESOURCE}/models")).bearer_auth(token).send()?.json()?)
}

/// Modelos disponíveis para a conta (mantém a ordem do servidor).
pub fn models(token: &str) -> anyhow::Result<Vec<ChatModel>> {
    let resp = client().get(format!("{RESOURCE}/models")).bearer_auth(token).send()?;
    let status = resp.status();
    let v: Value = resp.json().unwrap_or_default();
    if !status.is_success() {
        bail!("não foi possível listar os modelos ({status})");
    }
    let list = v["models"].as_array().or(v["data"].as_array()).cloned().unwrap_or_default();
    Ok(list
        .iter()
        .filter(|m| m["visibility"].as_str().map(|vis| vis == "list").unwrap_or(true))
        .filter_map(|m| {
            let slug = m["slug"].as_str().or(m["id"].as_str())?.to_string();
            let name = m["display_name"].as_str().unwrap_or(&slug).to_string();
            Some(ChatModel { slug, name })
        })
        .collect())
}

/// Chamada à API Responses com `store: false` e `stream: true` (exigências do plano).
pub fn complete(token: &str, model: &str, system: &str, user: &str) -> anyhow::Result<String> {
    complete_with(token, model, system, user, None)
}

pub fn complete_with(token: &str, model: &str, system: &str, user: &str, effort: Option<&str>) -> anyhow::Result<String> {
    if model.is_empty() {
        bail!("Escolha um modelo do ChatGPT em \"Contas e IA\".");
    }
    let mut body = json!({
        "model": model,
        "instructions": system,
        "input": [{ "role": "user", "content": [{ "type": "input_text", "text": user }] }],
        "store": false,
        "stream": true
    });
    if let Some(e) = effort {
        body["reasoning"] = json!({ "effort": e });
    }
    let resp = client()
        .post(format!("{RESOURCE}/responses"))
        .bearer_auth(token)
        .header("Accept", "text/event-stream")
        .json(&body)
        .send()
        .context("falha de rede ao chamar o ChatGPT")?;
    let status = resp.status();
    if !status.is_success() {
        let mut text = String::new();
        let mut r = resp;
        let _ = r.read_to_string(&mut text);
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(String::from))
            .unwrap_or(text);
        bail!("ChatGPT respondeu {status}: {msg}");
    }
    let mut out = String::new();
    let mut completed = false;
    for line in BufReader::new(resp).lines() {
        let line = line.context("conexão interrompida durante a resposta do ChatGPT")?;
        let Some(data) = line.strip_prefix("data:") else { continue };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<Value>(data) else { continue };
        match ev["type"].as_str().unwrap_or("") {
            "response.output_text.delta" => out.push_str(ev["delta"].as_str().unwrap_or("")),
            "response.completed" => {
                completed = true;
                break;
            }
            "response.failed" | "error" => {
                let code = ev.pointer("/response/error/code").or(ev.pointer("/error/code")).and_then(|c| c.as_str()).unwrap_or("");
                let msg = ev.pointer("/response/error/message").or(ev.pointer("/error/message")).and_then(|c| c.as_str()).unwrap_or("");
                if code.contains("usage_limit") || code.contains("usage_unavailable") {
                    bail!("o limite de uso do seu plano do ChatGPT para apps foi atingido ({code}).");
                }
                bail!("o ChatGPT falhou: {code} {msg}");
            }
            "response.incomplete" => bail!("a resposta do ChatGPT veio incompleta"),
            _ => {}
        }
    }
    if !completed {
        bail!("a resposta do ChatGPT terminou antes de concluir");
    }
    Ok(out.trim().to_string())
}

/// Monta a URL de autorização sem abrir o navegador (usado em testes).
#[allow(dead_code)]
pub fn probe_authorize() -> anyhow::Result<(u16, String)> {
    let url = format!(
        "{AUTHORIZE}?client_id=dynamic_agent_client&agent_name_hint=Wisper&ext_agent_host_id={}&response_type=code&redirect_uri={}&scope={}&resource={}&state=teste&nonce=teste&code_challenge_method=S256&code_challenge={}",
        urlencode(&format!("urn:uuid:{}", uuid_v4())),
        urlencode("http://127.0.0.1:1455/auth/callback"),
        urlencode(SCOPES),
        urlencode(RESOURCE),
        b64url(&Sha256::digest(b"verificador-de-teste"))
    );
    let resp = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()?
        .get(&url)
        .send()?;
    let location = resp.headers().get("location").and_then(|l| l.to_str().ok()).unwrap_or("").to_string();
    Ok((resp.status().as_u16(), location))
}
