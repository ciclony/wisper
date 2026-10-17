//! Autoteste de desenvolvimento: `wisper.exe --selftest [etapas...]`.
//! Etapas: keys, mic, overlay, providers, insert, context.

use std::time::Duration;

use crate::settings::{AsrProvider, LlmProvider, Settings};

fn step(name: &str, r: anyhow::Result<String>) -> bool {
    match r {
        Ok(msg) => {
            println!("[OK]   {name}: {msg}");
            true
        }
        Err(e) => {
            println!("[FAIL] {name}: {e:#}");
            false
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    unsafe {
        let _ = windows::Win32::System::Console::AttachConsole(windows::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
    let want = |s: &str| args.is_empty() || args.iter().any(|a| a == s);
    let mut ok = true;

    if want("keys") {
        ok &= step("DPAPI", (|| {
            let enc = crate::keys::protect(b"sk-teste-123").ok_or_else(|| anyhow::anyhow!("protect falhou"))?;
            let dec = crate::keys::unprotect(&enc).ok_or_else(|| anyhow::anyhow!("unprotect falhou"))?;
            anyhow::ensure!(dec == b"sk-teste-123", "conteúdo diferente");
            Ok(format!("{} bytes cifrados, ida e volta íntegra", enc.len()))
        })());
    }

    if want("mic") {
        ok &= step("Microfone", (|| {
            let devices = crate::audio::list_input_devices();
            let audio = crate::audio::AudioService::start();
            audio.begin(None)?;
            std::thread::sleep(Duration::from_millis(1500));
            let rec = audio.end().ok_or_else(|| anyhow::anyhow!("sem gravação"))?;
            let wav = rec.to_wav();
            Ok(format!(
                "{} dispositivo(s) {:?}; gravou {} ms a 16 kHz, pico {:.4}, WAV {} bytes",
                devices.len(),
                devices,
                rec.duration_ms,
                rec.peak,
                wav.len()
            ))
        })());
    }

    if want("overlay") {
        let level = crate::audio::Level::default();
        let ov = crate::overlay::Overlay::start(level, args.iter().all(|a| a != "light"));
        use crate::overlay::Phase;
        for (phase, ms) in [
            (Phase::Recording { locked: false, command: false }, 2500),
            (Phase::Recording { locked: true, command: false }, 2000),
            (Phase::Recording { locked: false, command: true }, 2000),
            (Phase::Processing, 2000),
            (Phase::Success, 1500),
            (Phase::Error, 2000),
        ] {
            println!("       overlay → {phase:?}");
            ov.set(phase);
            std::thread::sleep(Duration::from_millis(ms));
        }
        ov.set(Phase::Hidden);
        std::thread::sleep(Duration::from_millis(500));
        println!("[OK]   Overlay: sequência exibida");
    }

    if want("providers") {
        // Requer o servidor simulado em http://127.0.0.1:8765 (tools/mock_ai.py).
        let mut s = Settings::default();
        s.asr_provider = AsrProvider::Custom;
        s.custom_asr_url = "http://127.0.0.1:8765/v1".into();
        s.llm_provider = LlmProvider::Custom;
        s.custom_llm_url = "http://127.0.0.1:8765/v1".into();
        s.set_llm_model("mock-llm".into());
        s.dictionary = vec!["PickForge".into()];
        let ctx = crate::context::AppContext { app: "slack".into(), title: "#geral".into(), before: "Oi pessoal,".into(), ..Default::default() };
        let wav = crate::audio::Recording { samples: vec![0.1; 16000], duration_ms: 1000, peak: 0.1 }.to_wav();
        ok &= step("ASR (mock)", (|| {
            let hint = crate::prompts::asr_hint(&s, &ctx);
            crate::providers::transcribe(&s, &crate::providers::AsrInput { wav: &wav, language: Some("pt"), prompt: &hint })
        })());
        ok &= step("LLM (mock)", (|| {
            let style = s.style_for(&ctx.app, &ctx.title);
            let sys = crate::prompts::dictation_system(&s, style);
            let user = crate::prompts::dictation_user(&s, &ctx, "hum então tipo vamos fazer a reunião amanhã não quer dizer sexta");
            let out = crate::providers::complete(&s, &sys, &user)?;
            Ok(format!("{out} (estilo {:?})", style))
        })());
        // Erro real de autenticação (sem chave válida) para validar as mensagens.
        let mut bad = Settings::default();
        bad.asr_provider = AsrProvider::OpenAI;
        bad.set_secret("openai", "sk-invalida");
        let r = crate::providers::test_asr(&bad);
        println!("       OpenAI com chave inválida → {}", r.err().map(|e| format!("{e:#}")).unwrap_or("sucesso?!".into()));
        let mut bad = Settings::default();
        bad.llm_provider = LlmProvider::Anthropic;
        bad.set_secret("anthropic", "sk-ant-invalida");
        let r = crate::providers::test_llm(&bad);
        println!("       Claude com chave inválida → {}", r.err().map(|e| format!("{e:#}")).unwrap_or("sucesso?!".into()));
        let mut bad = Settings::default();
        bad.llm_provider = LlmProvider::Gemini;
        bad.set_secret("gemini", "invalida");
        let r = crate::providers::test_llm(&bad);
        println!("       Gemini com chave inválida → {}", r.err().map(|e| format!("{e:#}")).unwrap_or("sucesso?!".into()));
    }

    if want("insert") {
        // Insere texto no app em foco (o script de teste abre uma caixa de texto e a foca).
        std::thread::sleep(Duration::from_millis(2500));
        let ctx0 = crate::context::capture(true, Duration::from_millis(800));
        println!("       foco: app={} título={:?}", ctx0.app, ctx0.title);
        let before_clip = crate::insert::get_text();
        ok &= step("Colar", crate::insert::paste("Olá do Wisper, ação ✓ 123.").map(|_| "Ctrl+V enviado".into()));
        std::thread::sleep(Duration::from_millis(400));
        ok &= step("Restaurar clipboard", (|| {
            let after = crate::insert::get_text();
            anyhow::ensure!(after == before_clip, "antes {before_clip:?} depois {after:?}");
            Ok(format!("conteúdo original preservado: {after:?}"))
        })());
        ok &= step("Digitar", crate::insert::type_text(" Digitado: São Paulo!").map(|_| "SendInput unicode".into()));
        std::thread::sleep(Duration::from_millis(400));
        let ctx = crate::context::capture(true, Duration::from_millis(800));
        ok &= step("Contexto (UI Automation)", (|| {
            anyhow::ensure!(ctx.before.contains("Olá do Wisper"), "texto antes do cursor: {:?}", ctx.before);
            Ok(format!("app={} antes do cursor={:?}", ctx.app, ctx.before))
        })());
    }

    if args.iter().any(|a| a == "hook") {
        let (tx, rx) = crossbeam_channel::unbounded();
        crate::hotkey::start(tx, vec![crate::hotkey::vk::CONTROL, crate::hotkey::vk::WIN], vec![]);
        if args.iter().any(|a| a == "capture") {
            std::thread::sleep(Duration::from_millis(300));
            crate::hotkey::begin_capture();
        }
        println!("       hook ativo por 8 s");
        let end = std::time::Instant::now() + Duration::from_secs(8);
        while let Ok(ev) = rx.recv_deadline(end) {
            println!("       evento: {ev:?}");
        }
    }

    if args.iter().any(|a| a == "mic-stress") {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        for i in 0..12 {
            let t = std::time::Instant::now();
            println!("  #{i:02} host…");
            let host = cpal::default_host();
            println!("  #{i:02} dispositivo padrão…");
            let dev = host.default_input_device().expect("sem microfone");
            let t1 = t.elapsed().as_millis();
            println!("  #{i:02} descrição…");
            let name = dev.description().map(|d| d.name().to_string()).unwrap_or_default();
            println!("  #{i:02} config de {name}…");
            let cfg = dev.default_input_config().expect("config");
            println!("  #{i:02} build…");
            let t2 = t.elapsed().as_millis();
            let stream = dev
                .build_input_stream::<f32, _, _>(cfg.config(), |_d: &[f32], _| {}, |e| eprintln!("erro {e}"), None)
                .expect("stream");
            let t3 = t.elapsed().as_millis();
            stream.play().expect("play");
            let t4 = t.elapsed().as_millis();
            std::thread::sleep(Duration::from_millis(300));
            drop(stream);
            let t5 = t.elapsed().as_millis();
            println!("  #{i:02} {name}: device {t1}ms · config {t2}ms · build {t3}ms · play {t4}ms · drop {t5}ms ({:?} {}Hz)", cfg.sample_format(), cfg.sample_rate());
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    if args.iter().any(|a| a == "mic-each") {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        let host = cpal::default_host();
        for dev in host.input_devices().expect("dispositivos") {
            let name = dev.description().map(|d| d.name().to_string()).unwrap_or_default();
            let (tx, rx) = crossbeam_channel::bounded(1);
            std::thread::spawn(move || {
                let t = std::time::Instant::now();
                let r = (|| -> anyhow::Result<String> {
                    let cfg = dev.default_input_config()?;
                    let st = dev.build_input_stream::<f32, _, _>(cfg.config(), |_d: &[f32], _| {}, |_e| {}, None)?;
                    st.play()?;
                    std::thread::sleep(Duration::from_millis(200));
                    Ok(format!("{:?} {}Hz {}ch", cfg.sample_format(), cfg.sample_rate(), cfg.channels()))
                })();
                let _ = tx.send((r.map_err(|e| e.to_string()), t.elapsed().as_millis()));
            });
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok((r, ms)) => println!("  {name}: {r:?} em {ms} ms"),
                Err(_) => println!("  {name}: TRAVOU (>5 s)"),
            }
        }
    }

    if args.iter().any(|a| a == "autostart") {
        let read = || {
            std::process::Command::new("reg")
                .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "Wisper"])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).lines().find(|l| l.contains("Wisper")).unwrap_or("").trim().to_string())
                .unwrap_or_default()
        };
        crate::autostart::set(true);
        let on = read();
        crate::autostart::set(false);
        let off = read();
        ok &= step("Iniciar com o Windows", if on.contains("--minimized") && off.is_empty() {
            Ok(format!("ligado → {on} · desligado → (removido)"))
        } else {
            Err(anyhow::anyhow!("ligado={on:?} desligado={off:?}"))
        });
    }

    if args.iter().any(|a| a == "chatgpt-flow") {
        // Simula o retorno do navegador para testar o callback, a validação e a troca do código.
        for (case, make_query) in [
            ("state errado", Box::new(|_st: &str| "code=x&state=errado".to_string()) as Box<dyn Fn(&str) -> String>),
            ("usuário recusou", Box::new(|st: &str| format!("error=access_denied&state={st}"))),
            ("código inválido", Box::new(|st: &str| format!("code=codigo-invalido&state={st}&client_id=oaiapp_teste"))),
        ] {
            let url_file = crate::settings::data_dir().join("chatgpt-auth-url.txt");
            let _ = std::fs::remove_file(&url_file);
            let h = std::thread::spawn(|| {
                let mut s = Settings::default();
                crate::chatgpt::sign_in(&mut s)
            });
            let mut url = String::new();
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(100));
                if let Ok(u) = std::fs::read_to_string(&url_file) {
                    url = u;
                    break;
                }
            }
            let state = url.split('&').find_map(|kv| kv.strip_prefix("state=")).unwrap_or("").to_string();
            let redirect = url.split('&').find_map(|kv| kv.strip_prefix("redirect_uri=")).unwrap_or("");
            let port = redirect.split("%3A").nth(2).and_then(|p| p.split("%2F").next()).unwrap_or("1455").to_string();
            let page = reqwest::blocking::get(format!("http://127.0.0.1:{port}/auth/callback?{}", make_query(&state)))
                .and_then(|r| r.text())
                .unwrap_or_default();
            let r = h.join().unwrap();
            let shown = page.contains("Não foi possível conectar");
            println!(
                "       {case}: {} | página de erro exibida: {shown}",
                match &r {
                    Ok(e) => format!("logou?! {e}"),
                    Err(e) => format!("recusado corretamente — {e:#}"),
                }
            );
            ok &= r.is_err() && shown;
        }
        let url = std::fs::read_to_string(crate::settings::data_dir().join("chatgpt-auth-url.txt")).unwrap_or_default();
        println!("       parâmetros enviados: {}", url.split('?').nth(1).unwrap_or("").split('&').map(|kv| kv.split('=').next().unwrap_or("")).collect::<Vec<_>>().join(", "));
    }

    if args.iter().any(|a| a == "chatgpt-probe") {
        ok &= step("ChatGPT (autorização)", crate::chatgpt::probe_authorize().map(|(st, loc)| {
            format!("HTTP {st} → {}", loc.chars().take(160).collect::<String>())
        }));
    }

    if args.iter().any(|a| a == "local") {
        let lm = crate::local::manager();
        println!("       hardware: {:?}", lm.hardware);
        let s = Settings::default();
        let w = s.local_whisper();
        let l = s.local_llm();
        println!("       recomendados: {} / {}", w.label, l.label);
        let t0 = std::time::Instant::now();
        ok &= step("Whisper local (carregar)", lm.ensure_whisper(w, false).map(|u| format!("{u} em {:.1}s", t0.elapsed().as_secs_f64())));
        let t0 = std::time::Instant::now();
        ok &= step("llama.cpp local (carregar)", lm.ensure_llama(l).map(|u| format!("{u} em {:.1}s", t0.elapsed().as_secs_f64())));
        println!("       estados: {:?} / {:?}", lm.whisper_state(), lm.llama_state());
    }

    if args.iter().any(|a| a == "gemini-lab") {
        gemini_lab(args);
    }

    if args.iter().any(|a| a == "real") {
        ok &= real_providers(args);
    }

    if args.iter().any(|a| a == "history") {
        ok &= replay_history(args);
    }

    if ok { 0 } else { 1 }
}

/// Testes com as configurações e chaves reais do usuário (não grava histórico).
/// Uso: `--selftest real [asr=Local] [llm=ChatGpt] arquivos.wav...`
fn real_providers(args: &[String]) -> bool {
    use crate::engine::{Mode, process};
    let mut s = Settings::load();
    for a in args {
        if let Some(v) = a.strip_prefix("asr=") {
            s.asr_provider = serde_json::from_value(serde_json::Value::String(v.into())).expect("asr inválido");
        }
        if a == "cpu" {
            s.whisper_force_cpu = true;
        }
        if let Some(v) = a.strip_prefix("asrurl=") {
            s.custom_asr_url = v.into();
        }
        if let Some(v) = a.strip_prefix("llmurl=") {
            s.custom_llm_url = v.into();
        }
        if let Some(v) = a.strip_prefix("asrmodel=") {
            s.set_asr_model(v.into());
        }
        if let Some(v) = a.strip_prefix("llmmodel=") {
            s.set_llm_model(v.into());
        }
        if let Some(v) = a.strip_prefix("llm=") {
            s.llm_provider = serde_json::from_value(serde_json::Value::String(v.into())).expect("llm inválido");
        }
    }
    println!("       provedores: ASR={:?} ({}) · LLM={:?} ({})", s.asr_provider, s.asr_model(), s.llm_provider, s.llm_model());
    let mut ok = true;
    ok &= step("Teste de reconhecimento", crate::providers::test_asr(&s));
    ok &= step("Teste de formatação", crate::providers::test_llm(&s));
    for path in args.iter().filter(|a| a.ends_with(".wav")) {
        let name = std::path::Path::new(path).file_stem().unwrap().to_string_lossy().to_string();
        let samples = match crate::audio::read_wav_16k(std::path::Path::new(path)) {
            Ok(x) => x,
            Err(e) => {
                ok &= step(&name, Err(e));
                continue;
            }
        };
        let rec = crate::audio::Recording { duration_ms: samples.len() as i64 / 16, peak: 1.0, samples };
        let wav = rec.to_wav();
        let (mode, ctx) = if name.starts_with("comando") {
            (
                Mode::Command,
                crate::context::AppContext {
                    app: "outlook".into(),
                    title: "Nova mensagem".into(),
                    selected: if name.contains("vazio") { String::new() } else { "oi joão, manda o relatório aí até amanhã blz? valeu".into() },
                    ..Default::default()
                },
            )
        } else {
            (Mode::Dictate, crate::context::AppContext { app: "slack".into(), title: "#planejamento".into(), ..Default::default() })
        };
        let t0 = std::time::Instant::now();
        let r = process(&s, &wav, &ctx, mode).map(|p| match p {
            Some(p) => format!(
                "{:.1}s de áudio em {:.2}s
         bruto: {}
         final: {}{}",
                rec.duration_ms as f64 / 1000.0,
                t0.elapsed().as_secs_f64(),
                p.raw,
                p.text,
                p.warning.map(|w| format!("
         aviso: {w}")).unwrap_or_default()
            ),
            None => "(nenhuma fala reconhecida)".into(),
        });
        ok &= step(&format!("{name} [{:?}]", mode), r);
    }
    ok
}

/// Teste de ponta a ponta do motor: atalho simulado → gravação → ASR/LLM (mock) → inserção.
/// Requer `tools/mock_ai.py` e uma caixa de texto em foco (`tools/textbox.ps1`).
pub fn engine_e2e() -> i32 {
    use crate::hotkey::HotkeyEvent;
    use std::sync::Arc;
    unsafe {
        let _ = windows::Win32::System::Console::AttachConsole(windows::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
    let mut s = Settings::default();
    s.asr_provider = AsrProvider::Custom;
    s.custom_asr_url = "http://127.0.0.1:8765/v1".into();
    s.llm_provider = LlmProvider::Custom;
    s.custom_llm_url = "http://127.0.0.1:8765/v1".into();
    s.set_llm_model("mock-llm".into());
    s.snippets.push(crate::settings::Snippet { trigger: "sexta".into(), expansion: "sexta-feira".into() });

    let history = crate::history::History::open().expect("histórico");
    let audio = crate::audio::AudioService::start();
    let overlay = crate::overlay::Overlay::start(audio.level.clone(), true);
    let status = Arc::new(parking_lot::Mutex::new(crate::engine::Status::default()));
    let shared = crate::engine::Shared {
        settings: Arc::new(parking_lot::RwLock::new(s)),
        history: history.clone(),
        audio,
        overlay,
        status: status.clone(),
        repaint: eframe::egui::Context::default(),
    };
    let (hk_tx, hk_rx) = crossbeam_channel::unbounded();
    let (_cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
    crate::engine::spawn(shared, hk_rx, cmd_rx);
    std::thread::sleep(Duration::from_millis(2500));

    let wait_idle = || {
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            if status.lock().phase == crate::engine::UiPhase::Idle {
                break;
            }
        }
    };
    // 1) Segurar e soltar.
    println!("       segurar 1,2 s e soltar");
    hk_tx.send(HotkeyEvent::DictateDown).unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    hk_tx.send(HotkeyEvent::DictateUp).unwrap();
    wait_idle();
    let st = status.lock().clone();
    println!("       status: texto={:?} erro={:?}", st.last_text, st.last_error);
    // 2) Toque rápido = mãos-livres; novo toque encerra.
    println!("       toque rápido (mãos-livres) e novo toque para encerrar");
    hk_tx.send(HotkeyEvent::DictateDown).unwrap();
    std::thread::sleep(Duration::from_millis(120));
    hk_tx.send(HotkeyEvent::DictateUp).unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    let locked_still_recording = status.lock().phase == crate::engine::UiPhase::Recording;
    hk_tx.send(HotkeyEvent::DictateDown).unwrap();
    std::thread::sleep(Duration::from_millis(80));
    hk_tx.send(HotkeyEvent::DictateUp).unwrap();
    wait_idle();
    // 3) Esc cancela.
    hk_tx.send(HotkeyEvent::DictateDown).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    hk_tx.send(HotkeyEvent::Cancel).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let cancelled = status.lock().phase == crate::engine::UiPhase::Idle;

    let entries = history.list("", 10);
    let ok = entries.len() == 2 && locked_still_recording && cancelled;
    println!(
        "[{}] Motor: {} entradas no histórico, mãos-livres manteve gravação={}, Esc cancelou={}",
        if ok { "OK  " } else { "FAIL" },
        entries.len(),
        locked_still_recording,
        cancelled
    );
    for e in entries {
        println!("       histórico: {:?} → {:?}", e.raw_text, e.final_text);
    }
    if ok { 0 } else { 1 }
}

/// Experimento: lista modelos Gemini e mede latência com diferentes níveis de raciocínio.
fn gemini_lab(args: &[String]) {
    let s = Settings::load();
    let key = s.secret("gemini").expect("sem chave gemini");
    let c = reqwest::blocking::Client::new();
    let v: serde_json::Value = c
        .get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=200")
        .header("x-goog-api-key", &key)
        .send()
        .unwrap()
        .json()
        .unwrap();
    for m in v["models"].as_array().unwrap() {
        let name = m["name"].as_str().unwrap_or("");
        if name.contains("flash") || name.contains("transcribe") || name.contains("latest") {
            println!("  {name} | {} | thinking={}", m["displayName"].as_str().unwrap_or(""), m["thinking"]);
        }
    }
    let wav_path = args.iter().find(|a| a.ends_with(".wav")).expect("wav");
    let samples = crate::audio::read_wav_16k(std::path::Path::new(wav_path)).unwrap();
    let wav = crate::audio::Recording { duration_ms: 0, peak: 1.0, samples }.to_wav();
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &wav);
    for model in args.iter().filter_map(|a| a.strip_prefix("model=")) {
        for cfg in [
            serde_json::json!(null),
            serde_json::json!({"thinkingConfig": {"thinkingBudget": 0}}),
            serde_json::json!({"thinkingConfig": {"thinkingLevel": "minimal"}}),
            serde_json::json!({"thinkingConfig": {"thinkingLevel": "low"}}),
        ] {
            let mut body = serde_json::json!({
                "systemInstruction": {"parts": [{"text": "Transcreva o áudio e limpe vícios de fala. Responda só o texto."}]},
                "contents": [{"role": "user", "parts": [{"inlineData": {"mimeType": "audio/wav", "data": b64}}, {"text": "Transcreva."}]}]
            });
            if !cfg.is_null() {
                body["generationConfig"] = cfg.clone();
            }
            let t0 = std::time::Instant::now();
            let r = c
                .post(format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"))
                .header("x-goog-api-key", &key)
                .json(&body)
                .send()
                .unwrap();
            let st = r.status();
            let j: serde_json::Value = r.json().unwrap_or_default();
            let text = j.pointer("/candidates/0/content/parts/0/text").and_then(|t| t.as_str()).unwrap_or("");
            let err = j.pointer("/error/message").and_then(|t| t.as_str()).unwrap_or("");
            println!(
                "  {model} cfg={cfg} → {st} {:.2}s modelVersion={} {} {}",
                t0.elapsed().as_secs_f64(),
                j["modelVersion"],
                text.chars().take(60).collect::<String>(),
                err.chars().take(100).collect::<String>()
            );
        }
    }
}

/// Reformata as últimas transcrições do histórico com o prompt e o acabamento atuais,
/// para comparar com o que foi inserido. Uso: `--selftest history [n=20] [out=arquivo.txt]`.
fn replay_history(args: &[String]) -> bool {
    use crate::context::AppContext;
    let s = Settings::load();
    let n: i64 = args.iter().find_map(|a| a.strip_prefix("n=")).and_then(|v| v.parse().ok()).unwrap_or(20);
    let out_path = args.iter().find_map(|a| a.strip_prefix("out=")).unwrap_or("replay.txt");
    let conn = rusqlite::Connection::open_with_flags(
        crate::settings::data_dir().join("history.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("histórico");
    let mut stmt = conn
        .prepare("SELECT id, app, title, raw_text, final_text FROM history WHERE mode = 'dictate' ORDER BY id DESC LIMIT ?1")
        .unwrap();
    let rows: Vec<(i64, String, String, String, String)> = stmt
        .query_map([n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    let only: Vec<i64> = args
        .iter()
        .find_map(|a| a.strip_prefix("ids="))
        .map(|v| v.split(',').filter_map(|x| x.parse().ok()).collect())
        .unwrap_or_default();
    let mut report = String::new();
    let mut ok = true;
    for (id, app, title, raw, old) in rows.into_iter().rev().filter(|r| only.is_empty() || only.contains(&r.0)) {
        let ctx = AppContext { app: app.clone(), title, ..Default::default() };
        let style = s.style_for(&ctx.app, &ctx.title);
        let t0 = std::time::Instant::now();
        let sys = crate::prompts::dictation_system(&s, style);
        let user = crate::prompts::dictation_user(&s, &ctx, &crate::textfix::tidy_raw(&raw));
        let new = match crate::providers::complete(&s, &sys, &user) {
            Ok(t) => crate::textfix::polish(&crate::prompts::clean_output(&t), &raw, &ctx, style, true),
            Err(e) => {
                ok = false;
                format!("ERRO: {e:#}")
            }
        };
        let line = format!(
            "#{id} [{app} · {style:?} · {:.1}s]
BRUTO: {raw}
ANTES: {old}
AGORA: {new}

",
            t0.elapsed().as_secs_f64()
        );
        println!("       #{id} ok em {:.1}s", t0.elapsed().as_secs_f64());
        report.push_str(&line);
    }
    std::fs::write(out_path, report).expect("gravar relatório");
    println!("       relatório em {out_path}");
    ok
}
