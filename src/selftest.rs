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
    #[cfg(windows)]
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
        crate::hotkey::start(tx, vec![crate::hotkey::vk::CONTROL, crate::hotkey::vk::WIN], vec![], vec![]);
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

    if args.iter().any(|a| a == "live-lab") {
        live_lab(args);
    }

    if args.iter().any(|a| a == "opus") {
        for path in args.iter().filter(|a| a.ends_with(".wav")) {
            let samples = crate::audio::read_wav_16k(std::path::Path::new(path)).unwrap_or_default();
            let wav = crate::audio::Recording { duration_ms: 0, peak: 1.0, samples: samples.clone() }.to_wav();
            let t0 = std::time::Instant::now();
            ok &= step(
                &format!("Opus ({})", crate::opus::version()),
                crate::opus::encode_ogg(&samples).map(|ogg| {
                    format!(
                        "{:.1}s de áudio: WAV {} KB → Opus {} KB ({:.0}x menor) em {} ms",
                        samples.len() as f64 / 16_000.0,
                        wav.len() / 1024,
                        ogg.len() / 1024,
                        wav.len() as f64 / ogg.len() as f64,
                        t0.elapsed().as_millis()
                    )
                }),
            );
        }
    }

    if args.iter().any(|a| a == "opus-levels") {
        for path in args.iter().filter(|a| a.ends_with(".wav")) {
            let samples = crate::audio::read_wav_16k(std::path::Path::new(path)).unwrap_or_default();
            for c in [0, 3, 5, 8, 10] {
                let t0 = std::time::Instant::now();
                let ogg = crate::opus::encode_ogg_with(&samples, c).unwrap();
                println!("       complexidade {c:2}: {} KB em {} ms", ogg.len() / 1024, t0.elapsed().as_millis());
            }
        }
    }

    if args.iter().any(|a| a == "realtime-mock") {
        ok &= realtime_mock();
    }

    if args.iter().any(|a| a == "chatgpt-lab") {
        chatgpt_lab();
    }

    if args.iter().any(|a| a == "install") {
        ok &= step("Instalação em pasta de teste", crate::install::selftest());
    }

    if args.iter().any(|a| a == "eval") {
        ok &= eval_formatting(args);
    }

    if args.iter().any(|a| a == "history") {
        ok &= replay_history(args);
    }

    if ok { 0 } else { 1 }
}

/// Configurações do usuário com trocas pela linha de comando (asr=, llm=, localllm=…).
fn settings_from_args(args: &[String]) -> Settings {
    let mut s = Settings::load();
    for a in args {
        if let Some(v) = a.strip_prefix("asr=") {
            s.asr_provider = serde_json::from_value(serde_json::Value::String(v.into())).expect("asr inválido");
        }
        if a == "cpu" {
            s.whisper_force_cpu = true;
        }
        if a == "wav" {
            s.compress_audio = false;
        }
        if a == "nostream" {
            s.stream_audio = false;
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
        if let Some(v) = a.strip_prefix("localllm=") {
            s.local_llm_model = v.into();
        }
        if let Some(v) = a.strip_prefix("llmmodel=") {
            s.set_llm_model(v.into());
        }
        if let Some(v) = a.strip_prefix("llm=") {
            s.llm_provider = serde_json::from_value(serde_json::Value::String(v.into())).expect("llm inválido");
        }
    }
    s
}

/// Avaliação da formatação: casos difíceis (autocorreções, listas, vícios de fala, nomes)
/// com o que o texto final precisa ter ou não ter. Mede qualidade e tempo do modelo.
fn eval_formatting(args: &[String]) -> bool {
    use crate::context::AppContext;
    let s = settings_from_args(args);
    let path = args.iter().find_map(|a| a.strip_prefix("casos=")).unwrap_or("tools/eval/casos.json");
    let cases: Vec<serde_json::Value> = match std::fs::read_to_string(path).map_err(anyhow::Error::from).and_then(|t| Ok(serde_json::from_str(&t)?)) {
        Ok(c) => c,
        Err(e) => return step(&format!("ler {path}"), Err::<String, _>(e)),
    };
    let think = match args.iter().find_map(|a| a.strip_prefix("think=")) {
        Some("on") => Some(true),
        Some("off") => Some(false),
        _ => None,
    };
    println!("       formatação: {:?} ({})", s.llm_provider, s.llm_model());
    let strs = |v: &serde_json::Value| -> Vec<String> {
        v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
    };
    let (mut passed, mut total_ms) = (0, 0u128);
    for case in &cases {
        let id = case["id"].as_str().unwrap_or("?");
        let raw = case["raw"].as_str().unwrap_or_default();
        let ctx = AppContext { app: case["app"].as_str().unwrap_or("notepad").into(), ..Default::default() };
        let style = s.style_for(&ctx.app, &ctx.title);
        let t0 = std::time::Instant::now();
        let out = crate::engine::format_dictation(&s, &ctx, style, raw, think)
            .map(|t| crate::textfix::polish(&t, raw, &ctx, style, true));
        let ms = t0.elapsed().as_millis();
        total_ms += ms;
        let r = out.and_then(|out| {
            let lower = out.to_lowercase();
            let mut problems = Vec::new();
            for want in strs(&case["tem"]) {
                if !want.split('|').any(|alt| out.contains(alt)) {
                    problems.push(format!("faltou {want:?}"));
                }
            }
            for bad in strs(&case["sem"]) {
                if lower.contains(&bad.to_lowercase()) {
                    problems.push(format!("sobrou {bad:?}"));
                }
            }
            if let Some(n) = case["linhas_min"].as_u64() {
                let lines = out.lines().filter(|l| !l.trim().is_empty()).count() as u64;
                if lines < n {
                    problems.push(format!("{lines} linha(s), esperava {n}"));
                }
            }
            if crate::textfix::looks_broken(raw, &out) {
                problems.push("saída quebrada".into());
            }
            let shown = out.replace('\n', " ⏎ ");
            if problems.is_empty() {
                Ok(format!("{ms} ms · {shown}"))
            } else {
                Err(anyhow::anyhow!("{} · {shown}", problems.join(", ")))
            }
        });
        passed += r.is_ok() as usize;
        step(id, r);
    }
    println!(
        "       {passed}/{} casos certos; formatação média {} ms",
        cases.len(),
        total_ms / cases.len().max(1) as u128
    );
    passed == cases.len()
}

/// Testes com as configurações e chaves reais do usuário (não grava histórico).
/// Uso: `--selftest real [asr=Local] [llm=ChatGpt] arquivos.wav...`
fn real_providers(args: &[String]) -> bool {
    use crate::engine::{Mode, process};
    let s = settings_from_args(args);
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
        // Streaming: fala simulada em tempo real (blocos de 100 ms); o tempo conta do fim da fala.
        let nolive = args.iter().any(|a| a == "nolivefmt");
        if !args.iter().any(|a| a == "noprewarm") {
            crate::providers::prewarm(&s);
        }
        let live = crate::stream::open_with_segments(&s).map(|(mut stream, label, segments)| {
            // Formatação durante a fala, como o motor faz.
            let formatter = segments
                .filter(|_| mode == Mode::Dictate && !nolive && s.llm_provider != crate::settings::LlmProvider::None)
                .and_then(|seg| {
                    let (ctx_tx, ctx_rx) = crossbeam_channel::bounded(1);
                    let _ = ctx_tx.send(ctx.clone());
                    crate::livefmt::LiveFormatter::start(s.clone(), ctx_rx, seg)
                });
            let start = std::time::Instant::now();
            let (mut shown, mut updates) = (String::new(), Vec::new());
            for (i, chunk) in rec.samples.chunks(1600).enumerate() {
                stream.push(chunk);
                let p = stream.preview();
                if p != shown {
                    updates.push(format!("{:.1}s:{}", start.elapsed().as_secs_f64(), p.split_whitespace().count()));
                    shown = p;
                }
                let next = std::time::Duration::from_millis(100 * (i as u64 + 1));
                if let Some(wait) = next.checked_sub(start.elapsed()) {
                    std::thread::sleep(wait);
                }
            }
            println!("       prévias na tela (instante:palavras): {}", updates.join(" "));
            let mut pending = crate::stream::PendingStream::new(stream, label);
            pending.formatter = formatter;
            pending
        });
        let t0 = std::time::Instant::now();
        let r = process(&s, &wav, &ctx, mode, live).map(|p| match p {
            Some(p) => format!(
                "{:.1}s de áudio; texto final {:.2}s depois do fim da fala ({})
         bruto: {}
         final: {}{}",
                rec.duration_ms as f64 / 1000.0,
                t0.elapsed().as_secs_f64(),
                p.asr_label,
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
    #[cfg(windows)]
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
        meeting: Default::default(),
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
        let think = match args.iter().find_map(|a| a.strip_prefix("think=")) {
            Some("on") => Some(true),
            Some("off") => Some(false),
            _ => None,
        };
        let new = match crate::engine::format_dictation(&s, &ctx, style, &raw, think) {
            Ok(t) => crate::textfix::polish(&t, &raw, &ctx, style, true),
            Err(e) => {
                ok = false;
                format!("ERRO: {e:#}")
            }
        };
        let line = format!(
            "#{id} [{app} · {style:?} · {:.1}s · raciocínio {:?}]
BRUTO: {raw}
ANTES: {old}
AGORA: {new}

",
            t0.elapsed().as_secs_f64(),
            think.unwrap_or_else(|| crate::textfix::needs_reasoning(&raw))
        );
        println!("       #{id} ok em {:.1}s", t0.elapsed().as_secs_f64());
        report.push_str(&line);
    }
    std::fs::write(out_path, report).expect("gravar relatório");
    println!("       relatório em {out_path}");
    ok
}

/// Experimento com o Gemini Live: lista modelos e registra cada mensagem do servidor.
fn live_lab(args: &[String]) {
    use std::time::Instant;
    use tungstenite::Message;
    let s = Settings::load();
    let key = s.secret("gemini").expect("sem chave gemini");
    let v: serde_json::Value = reqwest::blocking::Client::new()
        .get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=300")
        .header("x-goog-api-key", &key)
        .send()
        .unwrap()
        .json()
        .unwrap();
    for m in v["models"].as_array().unwrap() {
        let methods = m["supportedGenerationMethods"].to_string();
        if methods.contains("bidi") {
            println!("  {} {}", m["name"].as_str().unwrap_or(""), methods);
        }
    }
    let Some(model) = args.iter().find_map(|a| a.strip_prefix("model=")) else {
        return;
    };
    let wav_path = args.iter().find(|a| a.ends_with(".wav")).expect("wav");
    let samples = crate::audio::read_wav_16k(std::path::Path::new(wav_path)).unwrap();
    let manual = !args.iter().any(|a| a == "auto");
    let url = format!(
        "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key={key}"
    );
    let t0 = Instant::now();
    let (mut ws, _) = tungstenite::connect(url.as_str()).expect("conectar");
    println!("  conectado em {:.2}s", t0.elapsed().as_secs_f64());
    let mode = args
        .iter()
        .find_map(|a| a.strip_prefix("mode="))
        .unwrap_or("VERBATIM");
    let mut setup = serde_json::json!({"setup": {
        "model": format!("models/{model}"),
        "generationConfig": {"responseModalities": ["TEXT"]},
        "inputAudioTranscription": {"languageCodes": ["pt-BR"], "mode": mode, "customVocabulary": ["Wisper", "Gemini"]},
    }});
    if manual {
        setup["setup"]["realtimeInputConfig"] =
            serde_json::json!({"automaticActivityDetection": {"disabled": true}});
    }
    ws.send(Message::text(setup.to_string())).unwrap();
    let show = |m: &Message, t: f64| {
        let txt = match m {
            Message::Text(t) => t.to_string(),
            Message::Binary(b) => String::from_utf8_lossy(b).to_string(),
            other => format!("{other:?}"),
        };
        let mut v: serde_json::Value =
            serde_json::from_str(&txt).unwrap_or(serde_json::Value::String(txt.clone()));
        if let Some(parts) = v.pointer_mut("/serverContent/modelTurn/parts") {
            *parts = serde_json::Value::String("<áudio>".into());
        }
        println!(
            "  [{t:6.2}s] {}",
            v.to_string().chars().take(400).collect::<String>()
        );
    };
    let first = ws.read().unwrap();
    show(&first, t0.elapsed().as_secs_f64());
    if let tungstenite::stream::MaybeTlsStream::NativeTls(t) = ws.get_mut() {
        t.get_mut()
            .set_read_timeout(Some(std::time::Duration::from_millis(5)))
            .ok();
    }
    if manual {
        ws.send(Message::text(r#"{"realtimeInput":{"activityStart":{}}}"#))
            .unwrap();
    }
    let b64 = |c: &[f32]| {
        let pcm: Vec<u8> = c
            .iter()
            .flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
            .collect();
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, pcm)
    };
    let start = Instant::now();
    for (i, chunk) in samples.chunks(1600).enumerate() {
        let msg = serde_json::json!({"realtimeInput": {"audio": {"data": b64(chunk), "mimeType": "audio/pcm;rate=16000"}}});
        ws.send(Message::text(msg.to_string())).unwrap();
        // ritmo de tempo real: 100 ms por bloco
        while start.elapsed() < std::time::Duration::from_millis(100 * (i as u64 + 1)) {
            if let Ok(m) = ws.read() {
                show(&m, t0.elapsed().as_secs_f64());
            }
        }
    }
    let end = t0.elapsed().as_secs_f64();
    println!("  fim do áudio em {end:.2}s");
    if manual {
        ws.send(Message::text(r#"{"realtimeInput":{"activityEnd":{}}}"#))
            .unwrap();
    } else {
        ws.send(Message::text(
            r#"{"realtimeInput":{"audioStreamEnd":true}}"#,
        ))
        .unwrap();
    }
    let until = Instant::now();
    while until.elapsed() < std::time::Duration::from_secs(8) {
        match ws.read() {
            Ok(m) => show(&m, t0.elapsed().as_secs_f64()),
            Err(tungstenite::Error::Io(_)) => {}
            Err(e) => {
                println!("  erro: {e}");
                break;
            }
        }
    }
}

/// Servidor falso do OpenAI Realtime (sessão de transcrição), seguindo o protocolo documentado.
/// Confere autenticação, configuração e o áudio recebido; responde com o total de áudio ouvido.
fn realtime_mock() -> bool {
    use std::net::TcpListener;
    use tungstenite::Message;
    use tungstenite::handshake::server::{Request, Response};

    fn serve(listener: TcpListener, fail: bool) -> std::thread::JoinHandle<anyhow::Result<String>> {
        std::thread::spawn(move || -> anyhow::Result<String> {
            let (tcp, _) = listener.accept()?;
            let seen = std::sync::Arc::new(parking_lot::Mutex::new((String::new(), String::new())));
            let seen2 = seen.clone();
            let mut ws = tungstenite::accept_hdr(tcp, move |req: &Request, resp: Response| {
                let auth = req
                    .headers()
                    .get("Authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                *seen2.lock() = (auth, req.uri().to_string());
                Ok(resp)
            })?;
            let (auth, uri) = seen.lock().clone();
            anyhow::ensure!(
                auth == "Bearer sk-teste",
                "cabeçalho Authorization incorreto: {auth:?}"
            );
            anyhow::ensure!(
                uri.contains("intent=transcription"),
                "URL sem intent=transcription: {uri}"
            );
            let mut bytes = 0usize;
            let mut configured = false;
            loop {
                let msg = ws.read()?;
                let Message::Text(t) = msg else { continue };
                let v: serde_json::Value = serde_json::from_str(t.as_str())?;
                match v["type"].as_str().unwrap_or("") {
                    "session.update" => {
                        let sess = &v["session"];
                        anyhow::ensure!(
                            sess["type"] == "transcription",
                            "session.type: {}",
                            sess["type"]
                        );
                        let input = &sess["audio"]["input"];
                        anyhow::ensure!(
                            input["format"]["type"] == "audio/pcm"
                                && input["format"]["rate"] == 24000,
                            "formato: {}",
                            input["format"]
                        );
                        anyhow::ensure!(
                            input["transcription"]["model"] == crate::stream::OPENAI_REALTIME_MODEL,
                            "modelo"
                        );
                        anyhow::ensure!(
                            input.get("turn_detection").is_some_and(|t| t.is_null()),
                            "turn_detection deveria ser null"
                        );
                        configured = true;
                        ws.send(Message::text(r#"{"type":"session.updated"}"#))?;
                    }
                    "input_audio_buffer.append" => {
                        anyhow::ensure!(configured, "áudio antes da configuração");
                        let b = base64::Engine::decode(
                            &base64::engine::general_purpose::STANDARD,
                            v["audio"].as_str().unwrap_or(""),
                        )?;
                        bytes += b.len();
                    }
                    "input_audio_buffer.commit" => {
                        if fail {
                            ws.send(Message::text(
                                r#"{"type":"error","error":{"message":"falha simulada"}}"#,
                            ))?;
                        } else {
                            let secs = bytes as f64 / 2.0 / 24_000.0;
                            let item = r#""item_id":"item_1","content_index":0"#;
                            ws.send(Message::text(format!(r#"{{"type":"conversation.item.input_audio_transcription.delta",{item},"delta":"recebi "}}"#)))?;
                            ws.send(Message::text(format!(
                                r#"{{"type":"conversation.item.input_audio_transcription.completed",{item},"transcript":"recebi {secs:.1} segundos"}}"#
                            )))?;
                        }
                        // O cliente fecha depois da resposta.
                        let _ = ws.read();
                        return Ok(format!("{secs:.1}", secs = bytes as f64 / 2.0 / 24_000.0));
                    }
                    _ => {}
                }
            }
        })
    }

    if !cfg!(debug_assertions) {
        // O endereço do servidor simulado só é aceito em builds de debug.
        println!("[SKIP] OpenAI Realtime (simulado): rode com o build de debug");
        return true;
    }
    let mut ok = true;
    for fail in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // SAFETY: autoteste de uma thread só neste ponto; a variável é lida pelo cliente abaixo.
        unsafe {
            std::env::set_var(
                "WISPER_OPENAI_REALTIME_URL",
                format!("ws://127.0.0.1:{port}/v1/realtime?intent=transcription"),
            )
        };
        let server = serve(listener, fail);
        let mut s = Settings::default();
        s.asr_provider = crate::settings::AsrProvider::OpenAI;
        s.set_secret("openai", "sk-teste");
        s.stream_audio = true;
        let (mut stream, label) = crate::stream::open(&s).expect("streaming OpenAI");
        // 3 s de "fala" em blocos de 100 ms, sem esperar o tempo real.
        let samples: Vec<f32> = (0..48_000).map(|i| 0.2 * (i as f32 * 0.05).sin()).collect();
        for c in samples.chunks(1600) {
            stream.push(c);
        }
        let t0 = std::time::Instant::now();
        let result = crate::stream::PendingStream::new(stream, label).finish();
        let served = server.join().unwrap();
        if fail {
            ok &= step(
                "OpenAI Realtime (simulado): erro do servidor vira fallback",
                match result {
                    Err(e) if format!("{e:#}").contains("falha simulada") => {
                        Ok(format!("erro propagado: {e:#}"))
                    }
                    other => Err(anyhow::anyhow!("esperava erro, veio {other:?}")),
                },
            );
        } else {
            ok &= step(
                "OpenAI Realtime (simulado): transcrição",
                served.and_then(|secs| {
                    let text = result?;
                    anyhow::ensure!(
                        text == format!("recebi {secs} segundos"),
                        "texto inesperado: {text}"
                    );
                    anyhow::ensure!(
                        secs == "3.0",
                        "áudio a 24 kHz deveria somar 3,0 s, somou {secs}"
                    );
                    Ok(format!("\"{text}\" em {} ms", t0.elapsed().as_millis()))
                }),
            );
        }
    }
    ok
}

/// Mede a latência do ChatGPT (assinatura) com cada nível de raciocínio.
fn chatgpt_lab() {
    let s = Settings::load();
    let token = match crate::chatgpt::access_token(&parking_lot::RwLock::new(s.clone())) {
        Ok(t) => t,
        Err(e) => return println!("       sem login do ChatGPT: {e:#}"),
    };
    let resp = crate::chatgpt::raw_models(&token);
    if let Ok(v) = &resp {
        for m in v["models"].as_array().into_iter().flatten() {
            let keys: Vec<String> = m
                .as_object()
                .map(|o| {
                    o.iter()
                        .filter(|(k, _)| k.contains("reason") || k.contains("effort") || k.contains("verbos"))
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect()
                })
                .unwrap_or_default();
            println!("       {} {}", m["slug"].as_str().unwrap_or("?"), keys.join(" "));
        }
    }
    let sys = crate::prompts::dictation_system(&s, crate::settings::Style::Default);
    let ctx = crate::context::AppContext { app: "slack".into(), ..Default::default() };
    let raw = "mano fiz algumas alterações no software agora os áudios são enviados em opus para IA então 10 vezes menos dados";
    let user = crate::prompts::dictation_user(&s, &ctx, raw);
    for effort in [None, Some("none"), Some("minimal"), Some("low")] {
        for _ in 0..2 {
            let t0 = std::time::Instant::now();
            let r = crate::chatgpt::complete_with(&token, &s.chatgpt_model, &sys, &user, effort);
            println!(
                "       {:<8} {:>5} ms  {}",
                effort.unwrap_or("padrão"),
                t0.elapsed().as_millis(),
                match r {
                    Ok(t) => t,
                    Err(e) => format!("ERRO {e:#}"),
                }
            );
        }
    }
}
