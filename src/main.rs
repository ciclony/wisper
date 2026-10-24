#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Wisper — ditado por voz com IA para Windows e Linux.
//!
//! Os módulos ligados ao sistema (atalhos, inserção de texto, barra flutuante...) têm uma
//! versão Linux em `src/linux/` com a mesma interface.

mod audio;
#[cfg_attr(target_os = "linux", path = "linux/autostart.rs")]
mod autostart;
#[cfg_attr(target_os = "linux", path = "linux/calls.rs")]
mod calls;
mod chatgpt;
#[cfg_attr(target_os = "linux", path = "linux/context.rs")]
mod context;
mod engine;
mod gfx;
mod history;
mod hotkey;
#[cfg_attr(target_os = "linux", path = "linux/insert.rs")]
mod insert;
#[cfg_attr(target_os = "linux", path = "linux/install.rs")]
mod install;
#[cfg_attr(target_os = "linux", path = "linux/keys.rs")]
mod keys;
mod learn;
#[cfg(target_os = "linux")]
mod linux;
mod local;
mod meeting;
mod livefmt;
mod opus;
#[cfg_attr(target_os = "linux", path = "linux/overlay.rs")]
mod overlay;
mod prompts;
mod providers;
mod selftest;
mod settings;
mod speakers;
mod stream;
mod textfix;
mod ui;

use std::io::Write as _;
use std::sync::Arc;

use crossbeam_channel::unbounded;
use eframe::egui;
use parking_lot::{Mutex, RwLock};

use crate::engine::{Shared, Status};
use crate::ui::app::{TrayMsg, WisperApp};

/// Logger mínimo que grava em %APPDATA%\Wisper\wisper.log.
struct FileLogger(Mutex<std::fs::File>);

impl log::Log for FileLogger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info && m.target().starts_with("wisper")
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            let line = format!("{} [{}] {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), r.level(), r.args());
            let _ = self.0.lock().write_all(line.as_bytes());
            #[cfg(debug_assertions)]
            eprint!("{line}");
        }
    }
    fn flush(&self) {}
}

/// Nos autotestes o log vai para o terminal, sem misturar com o wisper.log do usuário.
struct StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info && m.target().starts_with("wisper")
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("       log [{}] {}", r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

fn init_logging() {
    let path = settings::data_dir().join("wisper.log");
    if std::fs::metadata(&path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = log::set_boxed_logger(Box::new(FileLogger(Mutex::new(f))));
        log::set_max_level(log::LevelFilter::Info);
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a.starts_with("--selftest")) {
        let _ = log::set_logger(&StderrLogger);
        log::set_max_level(log::LevelFilter::Info);
    }
    if args.first().map(String::as_str) == Some("--selftest") {
        std::process::exit(selftest::run(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("--selftest-engine") {
        std::process::exit(selftest::engine_e2e());
    }
    if args.first().map(String::as_str) == Some("--install") {
        std::process::exit(install::run_install());
    }
    if args.first().map(String::as_str) == Some("--uninstall") {
        std::process::exit(install::run_uninstall(args.iter().any(|a| a == "--quiet")));
    }
    if install::is_setup_exe() {
        std::process::exit(install::run_setup());
    }
    // Uma única instância (o atalho global e a bandeja não podem duplicar).
    if !single_instance() {
        return Ok(());
    }
    init_logging();
    log::info!("Wisper {} iniciando", env!("CARGO_PKG_VERSION"));
    install::cleanup_old();

    let start_minimized = std::env::args().any(|a| a == "--minimized");
    let settings = Settings::load();
    let history = history::History::open().expect("não foi possível abrir o histórico");

    let audio = audio::AudioService::start();
    let overlay = overlay::Overlay::start(audio.level.clone(), true);
    let (hk_tx, hk_rx) = unbounded();
    let hotkeys = (settings.hotkey_dictate.clone(), settings.hotkey_command.clone(), settings.hotkey_meeting.clone());
    if settings.autostart {
        autostart::set(true); // mantém o caminho do executável atualizado
    }

    let icon_rgba = gfx::app_icon(64);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Wisper")
            .with_inner_size([1080.0, 740.0])
            .with_min_inner_size([860.0, 560.0])
            .with_visible(!start_minimized)
            .with_icon(Arc::new(egui::IconData { rgba: icon_rgba, width: 64, height: 64 })),
        ..Default::default()
    };

    let settings = Arc::new(RwLock::new(settings));
    settings::set_global(settings.clone());
    eframe::run_native(
        "Wisper",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let (cmd_tx, cmd_rx) = unbounded();
            let (tray_tx, tray_rx) = unbounded();

            let shared = Shared {
                settings,
                history,
                audio,
                overlay,
                status: Arc::new(Mutex::new(Status::default())),
                repaint: ctx.clone(),
                meeting: Default::default(),
            };
            engine::spawn(shared.clone(), hk_rx, cmd_rx);
            calls::watch(shared.clone());
            // O hook é instalado só depois da janela existir: hooks de teclado formam uma
            // corrente (o mais recente é chamado primeiro) e o winit instala o seu próprio,
            // que não repassa as teclas quando a nossa janela está em foco.
            #[cfg(windows)]
            unregister_raw_keyboard();
            hotkey::start(hk_tx, hotkeys.0, hotkeys.1, hotkeys.2);

            let tray = tray(&tray_tx, &ctx);
            let (tx, c) = (tray_tx.clone(), ctx.clone());
            let _ = overlay::SHOW_REQUEST.set(Box::new(move || {
                let _ = tx.send(TrayMsg::Show);
                c.request_repaint();
            }));
            let (tx, c) = (tray_tx, ctx.clone());
            let _ = overlay::QUIT_REQUEST.set(Box::new(move || {
                let _ = tx.send(TrayMsg::Quit);
                c.request_repaint();
            }));
            // Modelos locais em uso já sobem para a GPU ao abrir o app.
            ui::app::preload_local(shared.settings.read().clone(), ctx.clone(), false);

            Ok(Box::new(WisperApp::new(cc, shared, cmd_tx, tray_rx, tray, start_minimized)))
        }),
    )
}

use settings::Settings;

#[cfg(windows)]
fn single_instance() -> bool {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LPARAM, WPARAM};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
    use windows::core::w;
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mutex = CreateMutexW(None, true, install::INSTANCE_MUTEX);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Já está aberto (talvez só na bandeja): pede à instância existente para aparecer.
            if let Ok(h) = FindWindowW(w!("WisperOverlay"), None) {
                let _ = PostMessageW(Some(h), overlay::WM_SHOW_REQUEST, WPARAM(0), LPARAM(0));
            }
            return false;
        }
        std::mem::forget(mutex);
    }
    true
}

#[cfg(target_os = "linux")]
fn single_instance() -> bool {
    linux::instance::acquire()
}

/// Ícone na bandeja do sistema (fica vivo enquanto o valor devolvido existir).
#[cfg(windows)]
fn tray(tray_tx: &crossbeam_channel::Sender<TrayMsg>, ctx: &egui::Context) -> Option<Box<dyn std::any::Any>> {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    let menu = Menu::new();
    let open = MenuItem::new("Abrir o Wisper", true, None);
    let retry = MenuItem::new("Reprocessar última gravação", true, None);
    let quit = MenuItem::new("Sair", true, None);
    let _ = menu.append_items(&[&open, &retry, &PredefinedMenuItem::separator(), &quit]);
    let tray_icon = tray_icon::Icon::from_rgba(gfx::app_icon(32), 32, 32).ok();
    let mut builder = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("Wisper — ditado com IA");
    if let Some(i) = tray_icon {
        builder = builder.with_icon(i);
    }
    let tray = builder.with_menu_on_left_click(false).build().ok();

    let (open_id, retry_id, quit_id) = (open.id().clone(), retry.id().clone(), quit.id().clone());
    let (tx, c) = (tray_tx.clone(), ctx.clone());
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        let msg = if e.id == open_id {
            TrayMsg::Show
        } else if e.id == retry_id {
            TrayMsg::Retry
        } else if e.id == quit_id {
            TrayMsg::Quit
        } else {
            return;
        };
        let _ = tx.send(msg);
        c.request_repaint();
    }));
    let (tx, c) = (tray_tx.clone(), ctx.clone());
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            let _ = tx.send(TrayMsg::Show);
            c.request_repaint();
        }
    }));
    tray.map(|t| Box::new(t) as Box<dyn std::any::Any>)
}

#[cfg(target_os = "linux")]
fn tray(tray_tx: &crossbeam_channel::Sender<TrayMsg>, ctx: &egui::Context) -> Option<Box<dyn std::any::Any>> {
    linux::tray::start(tray_tx.clone(), ctx.clone())
}

/// O winit registra o teclado em "raw input" para a janela. Com esse registro ativo, o
/// Windows deixa de chamar o nosso hook WH_KEYBOARD_LL enquanto a janela do Wisper está
/// em foco (o atalho e o botão "Alterar atalho" paravam de funcionar). O egui não usa
/// eventos raw do teclado, então removemos o registro.
#[cfg(windows)]
fn unregister_raw_keyboard() {
    use windows::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_REMOVE, RegisterRawInputDevices};
    let dev = RAWINPUTDEVICE { usUsagePage: 0x01, usUsage: 0x06, dwFlags: RIDEV_REMOVE, hwndTarget: Default::default() };
    unsafe {
        if let Err(e) = RegisterRawInputDevices(&[dev], std::mem::size_of::<RAWINPUTDEVICE>() as u32) {
            log::warn!("não foi possível remover o raw input do teclado: {e}");
        }
    }
}
