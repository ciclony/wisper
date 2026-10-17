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

    if ok { 0 } else { 1 }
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
