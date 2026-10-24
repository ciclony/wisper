//! Janela principal do Wisper.

use std::collections::HashMap;
use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Stroke, TextEdit,
    ThemePreference, Vec2, ViewportCommand,
};
use parking_lot::Mutex;

use super::theme::{self, Palette, icon, palette};
use super::widgets::*;
use crate::audio;
use crate::engine::{EngineCmd, Shared, UiPhase};
use crate::history::{Entry, Stats};
use crate::hotkey::{self, key_name};
use crate::providers;
use crate::settings::{AsrProvider, InsertMethod, LlmProvider, Settings, Snippet, Style, StyleRule, ThemeChoice};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Home,
    History,
    Meetings,
    Dictionary,
    Snippets,
    Styles,
    Ai,
    Settings,
    About,
}

impl Page {
    const ALL: [(Page, char, &'static str); 9] = [
        (Page::Home, icon::HOME, "Início"),
        (Page::History, icon::HISTORY, "Histórico"),
        (Page::Meetings, icon::PEOPLE, "Reuniões"),
        (Page::Dictionary, icon::BOOK, "Dicionário"),
        (Page::Snippets, icon::SNIPPET, "Atalhos de texto"),
        (Page::Styles, icon::STYLE, "Estilos"),
        (Page::Ai, icon::AI, "Contas e IA"),
        (Page::Settings, icon::SETTINGS, "Configurações"),
        (Page::About, icon::INFO, "Sobre"),
    ];
}

pub enum TrayMsg {
    Show,
    Retry,
    Quit,
}

#[derive(Clone, Copy, PartialEq)]
enum HotkeyTarget {
    Dictate,
    Command,
    Meeting,
}

impl HotkeyTarget {
    const ALL: [HotkeyTarget; 3] = [Self::Dictate, Self::Command, Self::Meeting];

    fn keys(self, s: &Settings) -> &Vec<u32> {
        match self {
            Self::Dictate => &s.hotkey_dictate,
            Self::Command => &s.hotkey_command,
            Self::Meeting => &s.hotkey_meeting,
        }
    }

    /// Teclas como aparecem para o usuário. No Linux valem as que o sistema confirmou.
    fn caps(self, s: &Settings) -> Vec<String> {
        #[cfg(target_os = "linux")]
        {
            let id = match self {
                Self::Dictate => "dictate",
                Self::Command => "command",
                Self::Meeting => "meeting",
            };
            if let Some(d) = hotkey::bound(id).filter(|d| !d.trim().is_empty()) {
                return d.split('+').map(|k| k.trim().to_string()).collect();
            }
        }
        self.keys(s).iter().map(|k| key_name(*k)).collect()
    }
}

/// O nome do sistema nos textos da interface.
const OS: &str = if cfg!(windows) { "Windows" } else { "sistema" };

type TestSlot = Arc<Mutex<Option<Result<String, String>>>>;

pub struct WisperApp {
    shared: Shared,
    cmd_tx: Sender<EngineCmd>,
    tray_rx: Receiver<TrayMsg>,
    _tray: Option<Box<dyn std::any::Any>>,
    logo: Option<egui::TextureHandle>,
    page: Page,
    quitting: bool,

    history_query: String,
    history: Vec<Entry>,
    recent: Vec<Entry>,
    stats: Stats,
    seen_gen: u64,
    expanded: Option<i64>,
    confirm_clear: bool,

    new_word: String,
    new_trigger: String,
    new_expansion: String,
    new_rule: String,
    new_rule_style: Style,

    key_inputs: HashMap<&'static str, String>,
    test_asr: TestSlot,
    test_llm: TestSlot,

    capturing: Option<HotkeyTarget>,
    devices: Vec<String>,
    /// Quadros restantes para reesconder a janela ao iniciar com `--minimized`
    /// (o eframe sempre a mostra depois do primeiro quadro).
    hide_frames: u8,
    notice_seen: (Option<String>, std::time::Instant),
    /// Modelos locais a ativar assim que o download terminar: (é whisper?, id).
    pending_use: Vec<(bool, &'static str)>,
    /// Volta a rolagem ao topo na próxima renderização (troca de página).
    scroll_top: bool,
    chat: Arc<Mutex<ChatState>>,
    /// Pessoa da reunião com o nome em edição: (índice, texto).
    meeting_rename: Option<(usize, String)>,
    meeting_query: String,
    /// Reuniões salvas que contêm `meeting_query`, com o trecho encontrado (calculado só quando a busca muda).
    meeting_hits: Option<(String, Vec<(std::path::PathBuf, String)>)>,
}

#[derive(Default)]
struct ChatState {
    busy: Option<String>,
    models: Option<Vec<crate::chatgpt::ChatModel>>,
    loading_models: bool,
}

const KEY_LINKS: [(&str, &str, &str); 4] = [
    ("openai", "OpenAI", "https://platform.openai.com/api-keys"),
    ("anthropic", "Anthropic (Claude)", "https://console.anthropic.com/settings/keys"),
    ("gemini", "Google Gemini", "https://aistudio.google.com/apikey"),
    ("groq", "Groq", "https://console.groq.com/keys"),
];

impl WisperApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        shared: Shared,
        cmd_tx: Sender<EngineCmd>,
        tray_rx: Receiver<TrayMsg>,
        tray: Option<Box<dyn std::any::Any>>,
        start_hidden: bool,
    ) -> Self {
        theme::install(&cc.egui_ctx);
        let s = shared.settings.read().clone();
        apply_theme(&cc.egui_ctx, s.theme);
        let logo = {
            let size = 96;
            let img = egui::ColorImage::from_rgba_unmultiplied([size, size], &crate::gfx::app_icon(size));
            Some(cc.egui_ctx.load_texture("logo", img, egui::TextureOptions::LINEAR))
        };
        let first_run = !s.secrets.values().any(|_| true);
        Self {
            shared,
            cmd_tx,
            tray_rx,
            _tray: tray,
            logo,
            page: if first_run { Page::Ai } else { Page::Home },
            quitting: false,
            history_query: String::new(),
            history: Vec::new(),
            recent: Vec::new(),
            stats: Stats::default(),
            seen_gen: u64::MAX,
            expanded: None,
            confirm_clear: false,
            new_word: String::new(),
            new_trigger: String::new(),
            new_expansion: String::new(),
            new_rule: String::new(),
            new_rule_style: Style::Casual,
            key_inputs: HashMap::new(),
            test_asr: Arc::default(),
            test_llm: Arc::default(),
            capturing: None,
            devices: audio::list_input_devices(),
            hide_frames: if start_hidden { 4 } else { 0 },
            notice_seen: (None, std::time::Instant::now()),
            pending_use: Vec::new(),
            scroll_top: false,
            chat: Arc::default(),
            meeting_rename: None,
            meeting_query: String::new(),
            meeting_hits: None,
        }
    }

    fn settings(&self) -> Settings {
        self.shared.settings.read().clone()
    }

    /// Altera, salva e aplica efeitos colaterais das configurações.
    fn edit(&self, ctx: &egui::Context, f: impl FnOnce(&mut Settings)) {
        let snapshot = {
            let mut s = self.shared.settings.write();
            let before = s.clone();
            f(&mut s);
            s.save();
            (before, s.clone())
        };
        let (before, after) = snapshot;
        if (&before.hotkey_dictate, &before.hotkey_command, &before.hotkey_meeting) != (&after.hotkey_dictate, &after.hotkey_command, &after.hotkey_meeting) {
            hotkey::set_hotkeys(after.hotkey_dictate.clone(), after.hotkey_command.clone(), after.hotkey_meeting.clone());
        }
        if before.theme != after.theme {
            apply_theme(ctx, after.theme);
        }
        if before.autostart != after.autostart {
            crate::autostart::set(after.autostart);
        }
    }

    fn refresh_history(&mut self, force: bool) {
        let generation = self.shared.status.lock().history_gen;
        if force || generation != self.seen_gen {
            self.seen_gen = generation;
            self.history = self.shared.history.list(&self.history_query, 300);
            self.recent = self.shared.history.list("", 4);
            self.stats = self.shared.history.stats();
        }
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.tray_rx.try_recv() {
            match msg {
                TrayMsg::Show => {
                    self.hide_frames = 0;
                    show_window(ctx);
                }
                TrayMsg::Retry => {
                    let _ = self.cmd_tx.send(EngineCmd::RetryLast);
                }
                TrayMsg::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
    }
}

/// Abre um arquivo, pasta ou endereço no app padrão do sistema.
pub fn open_path(target: impl AsRef<std::ffi::OsStr>) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let target = target.as_ref();
        // Endereços abrem no navegador; arquivos e pastas, no Explorer.
        let url = target.to_str().is_some_and(|t| t.starts_with("http"));
        let mut cmd = if url { std::process::Command::new("rundll32") } else { std::process::Command::new("explorer") };
        if url {
            cmd.arg("url.dll,FileProtocolHandler").creation_flags(0x0800_0000);
        }
        cmd.arg(target).spawn().map(|_| ())
    }
    #[cfg(target_os = "linux")]
    {
        // No Flatpak o xdg-open repassa ao portal OpenURI.
        std::process::Command::new("xdg-open").arg(target).spawn().map(|_| ())
    }
}

fn apply_theme(ctx: &egui::Context, t: ThemeChoice) {
    ctx.set_theme(match t {
        ThemeChoice::System => ThemePreference::System,
        ThemeChoice::Light => ThemePreference::Light,
        ThemeChoice::Dark => ThemePreference::Dark,
    });
}

pub fn show_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(ViewportCommand::Focus);
}

impl eframe::App for WisperApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.hide_frames > 0 {
            self.hide_frames -= 1;
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            ctx.request_repaint();
        }
        self.handle_tray(ctx);
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            // Fechar a janela só a esconde: o ditado continua ativo na bandeja.
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        let dark = ctx.global_style().visuals.dark_mode;
        self.shared.overlay.set_dark(dark);

        // Resultado do modo "gravar atalho" (só consome `capturing` quando chega uma captura).
        if let Some(target) = self.capturing {
            let captured = self.shared.status.lock().captured_hotkey.take();
            if let Some(keys) = captured {
                self.capturing = None;
                let s = self.settings();
                let problem = if keys.is_empty() {
                    None // Esc: captura cancelada
                } else if !hotkey::is_valid_combo(&keys) {
                    Some(format!(
                        "\"{}\" não pode ser usado sozinho, pois atrapalharia a digitação. Combine com Ctrl, Alt, Shift ou Win, ou use uma tecla F.",
                        keys.iter().map(|k| key_name(*k)).collect::<Vec<_>>().join(" + ")
                    ))
                } else if HotkeyTarget::ALL.iter().any(|t| *t != target && hotkey::same_combo(&keys, t.keys(&s))) {
                    Some("Esse atalho já está em uso por outra função.".into())
                } else {
                    let label = keys.iter().map(|k| key_name(*k)).collect::<Vec<_>>().join(" + ");
                    self.edit(ctx, |s| match target {
                        HotkeyTarget::Dictate => s.hotkey_dictate = keys,
                        HotkeyTarget::Command => s.hotkey_command = keys,
                        HotkeyTarget::Meeting => s.hotkey_meeting = keys,
                    });
                    self.shared.status.lock().notice = Some(format!("Atalho alterado para {label}."));
                    None
                };
                if let Some(msg) = problem {
                    self.shared.status.lock().last_error = Some(msg);
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.refresh_history(false);
        let p = palette(&ctx);
        let phase = self.shared.status.lock().phase;
        if phase != UiPhase::Idle || self.capturing.is_some() || self.shared.meeting.lock().recording {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        egui::Panel::left("nav")
            .exact_size(236.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(p.sidebar).inner_margin(Margin { left: 14, right: 14, top: 18, bottom: 14 }))
            .show(ui, |ui| self.sidebar(ui, phase));

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin { left: 36, right: 28, top: 22, bottom: 8 }))
            .show(ui, |ui| {
                let mut area = ScrollArea::vertical().auto_shrink([false, false]);
                if std::mem::take(&mut self.scroll_top) {
                    area = area.vertical_scroll_offset(0.0);
                }
                area.show(ui, |ui| {
                    let w = ui.available_width().min(880.0);
                    ui.set_max_width(w);
                    match self.page {
                        Page::Home => self.page_home(ui, phase),
                        Page::History => self.page_history(ui),
                        Page::Meetings => self.page_meetings(ui),
                        Page::Dictionary => self.page_dictionary(ui),
                        Page::Snippets => self.page_snippets(ui),
                        Page::Styles => self.page_styles(ui),
                        Page::Ai => self.page_ai(ui),
                        Page::Settings => self.page_settings(ui),
                        Page::About => self.page_about(ui),
                    }
                    ui.add_space(24.0);
                });
            });
        self.toasts(&ctx);
    }
}

// ----------------------------------------------------------------------- layout

impl WisperApp {
    fn sidebar(&mut self, ui: &mut egui::Ui, phase: UiPhase) {
        let p = palette(ui.ctx());
        ui.horizontal(|ui| {
            if let Some(logo) = &self.logo {
                ui.add(egui::Image::new(logo).fit_to_exact_size(Vec2::splat(34.0)).corner_radius(8.0));
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(semibold("Wisper", 19.0).color(p.text));
                ui.label(RichText::new("ditado com IA").size(12.0).color(p.text_muted));
            });
        });
        ui.add_space(22.0);

        for (page, ic, label) in Page::ALL {
            let selected = self.page == page;
            let (fill, color) = if selected { (p.accent_soft, p.accent) } else { (Color32::TRANSPARENT, p.text) };
            let resp = Frame::new()
                .fill(fill)
                .corner_radius(CornerRadius::same(9))
                .inner_margin(Margin::symmetric(12, 9))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(icon_text(ic, 15.0, color));
                        ui.add_space(4.0);
                        let text = if selected { semibold(label, 14.5).color(color) } else { RichText::new(label).size(14.5).color(color) };
                        ui.label(text);
                    });
                })
                .response
                .interact(egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.hovered() && !selected {
                ui.painter().rect_filled(resp.rect, CornerRadius::same(9), p.card_hover.gamma_multiply(0.6));
            }
            if resp.clicked() {
                self.page = page;
                self.scroll_top = true;
                self.refresh_history(true);
            }
            ui.add_space(-6.0);
        }

        ui.add_space((ui.available_height() - 100.0).max(8.0));
        {
            let (dot, label) = match phase {
                UiPhase::Idle => (p.success, "Pronto para ditar"),
                UiPhase::Recording => (Color32::from_rgb(0xFF, 0x4D, 0x4F), "Gravando…"),
                UiPhase::Processing => (p.accent, "Processando…"),
            };
            let s = self.settings();
            Frame::new()
                .fill(p.card)
                .stroke(Stroke::new(1.0, p.stroke))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                            ui.painter().circle_filled(r.center(), 4.5, dot);
                            ui.label(RichText::new(label).size(13.0).color(p.text));
                        });
                        ui.add_space(2.0);
                        keycaps(ui, &HotkeyTarget::Dictate.caps(&s));
                    });
                });
        }
    }

    /// Notificações flutuantes no canto inferior direito (não deslocam o conteúdo).
    /// Avisos somem sozinhos após alguns segundos; erros ficam até serem fechados.
    fn toasts(&mut self, ctx: &egui::Context) {
        let (err, notice) = {
            let s = self.shared.status.lock();
            (s.last_error.clone(), s.notice.clone())
        };
        if notice != self.notice_seen.0 {
            self.notice_seen = (notice.clone(), std::time::Instant::now());
        }
        if notice.is_some() {
            if self.notice_seen.1.elapsed() > std::time::Duration::from_secs(5) {
                self.shared.status.lock().notice = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
        if err.is_none() && notice.is_none() {
            return;
        }
        let p = palette(ctx);
        let shadow = ctx.global_style().visuals.popup_shadow;
        egui::Area::new(egui::Id::unique("toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-20.0, -20.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.set_max_width(440.0);
                for (kind, text, is_err) in [
                    (BannerKind::Error, err.as_deref(), true),
                    (BannerKind::Info, notice.as_deref(), false),
                ] {
                    let Some(text) = text else { continue };
                    Frame::new().fill(p.card).corner_radius(CornerRadius::same(10)).shadow(shadow).show(ui, |ui| {
                        ui.set_width(440.0);
                        if banner(ui, kind, text) {
                            let mut st = self.shared.status.lock();
                            if is_err {
                                st.last_error = None;
                            } else {
                                st.notice = None;
                            }
                        }
                    });
                    ui.add_space(8.0);
                }
            });
    }

    // ------------------------------------------------------------------- Início

    fn page_home(&mut self, ui: &mut egui::Ui, phase: UiPhase) {
        let p = palette(ui.ctx());
        let s = self.settings();
        let hour = chrono::Local::now().format("%H").to_string().parse::<u32>().unwrap_or(12);
        let greeting = match hour {
            5..=11 => "Bom dia!",
            12..=17 => "Boa tarde!",
            _ => "Boa noite!",
        };
        page_header(ui, greeting, "Fale em qualquer app — o Wisper transcreve, formata e insere o texto onde está o cursor.");

        if s.needs_ai_setup() {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(icon_text(icon::KEY, 22.0, p.warning));
                    ui.vertical(|ui| {
                        ui.set_max_width(ui.available_width() - 150.0);
                        ui.label(semibold("Conecte uma IA para começar", 16.0).color(p.text));
                        ui.add(egui::Label::new(
                            RichText::new("Escolha quem transcreve sua voz e quem formata o texto — OpenAI, Gemini, Claude, Groq ou um servidor local.")
                                .color(p.text_muted)
                                .size(13.5),
                        ).wrap());
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button(ui, "Configurar IA").clicked() {
                            self.page = Page::Ai;
                            self.scroll_top = true;
                        }
                    });
                });
            });
            ui.add_space(12.0);
        }

        // Cartão principal com instruções e estado.
        let (ring, title) = match phase {
            UiPhase::Idle => (p.accent, "Pronto para ditar"),
            UiPhase::Recording => (Color32::from_rgb(0xFF, 0x4D, 0x4F), "Ouvindo…"),
            UiPhase::Processing => (p.accent, "Transcrevendo e formatando…"),
        };
        Frame::new()
            .fill(p.card)
            .stroke(Stroke::new(1.0, p.stroke))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(24))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(76.0), egui::Sense::hover());
                    let t = ui.input(|i| i.time) as f32;
                    let pulse = if phase == UiPhase::Idle { 0.0 } else { (t * 3.0).sin().abs() };
                    ui.painter().circle_filled(rect.center(), 34.0 + pulse * 4.0, ring.gamma_multiply(0.15));
                    ui.painter().circle_filled(rect.center(), 27.0, ring);
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        icon::MIC.to_string(),
                        egui::FontId::new(24.0, egui::FontFamily::Name("icons".into())),
                        Color32::WHITE,
                    );
                    ui.add_space(14.0);
                    ui.vertical(|ui| {
                        ui.label(semibold(title, 20.0).color(p.text));
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Segure").color(p.text_muted));
                            keycaps(ui, &HotkeyTarget::Dictate.caps(&s));
                            ui.label(RichText::new("e fale. Solte para inserir.").color(p.text_muted));
                        });
                        ui.add_space(2.0);
                        muted(ui, "Toque rápido ou Espaço (segurando o atalho) = modo mãos-livres  •  Esc cancela");
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Modo comando:").color(p.text_muted).size(13.5));
                            keycaps(ui, &HotkeyTarget::Command.caps(&s));
                            ui.label(RichText::new("— selecione um texto e diga o que fazer com ele.").color(p.text_muted).size(13.5));
                        });
                    });
                });
            });

        ui.add_space(14.0);
        let st = self.stats.clone();
        let w = (ui.available_width() - 30.0) / 4.0;
        ui.horizontal(|ui| {
            stat_tile(ui, icon::WORDS, &fmt_num(st.words), "palavras ditadas", w);
            stat_tile(ui, icon::SPEED, &format!("{:.0}", st.wpm()), "palavras/minuto", w);
            stat_tile(ui, icon::CLOCK, &fmt_minutes(st.minutes_saved()), "economizados", w);
            stat_tile(ui, icon::BOLT, &fmt_num(st.today_words), "palavras hoje", w);
        });

        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.label(semibold("Recentes", 17.0).color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ghost_button(ui, Some(icon::HISTORY), "Ver tudo").clicked() {
                    self.page = Page::History;
                    self.scroll_top = true;
                }
            });
        });
        ui.add_space(4.0);
        if self.recent.is_empty() {
            card(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(8.0);
                    ui.label(icon_text(icon::MIC, 26.0, p.text_muted));
                    muted(ui, "Suas transcrições aparecerão aqui.");
                    ui.add_space(8.0);
                });
            });
        }
        let recent = self.recent.clone();
        for e in &recent {
            self.entry_card(ui, e, false);
        }
    }

    fn entry_card(&mut self, ui: &mut egui::Ui, e: &Entry, actions: bool) {
        let p = palette(ui.ctx());
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(e.created_at.format("%d/%m %H:%M").to_string()).size(12.5).color(p.text_muted));
                if !e.app.is_empty() {
                    Frame::new()
                        .fill(p.accent_soft)
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(8, 1))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&e.app).size(12.0).color(p.accent));
                        });
                }
                if e.mode == "command" {
                    ui.label(RichText::new("comando").size(12.0).color(p.warning));
                }
                ui.label(
                    RichText::new(format!("{:.1}s de fala · {:.1}s de processamento", e.duration_ms as f64 / 1000.0, e.latency_ms as f64 / 1000.0))
                        .size(12.0)
                        .color(p.text_muted),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if actions && icon_button(ui, icon::DELETE, "Excluir").clicked() {
                        self.shared.history.delete(e.id);
                        self.refresh_history(true);
                    }
                    if actions && e.raw_text != e.final_text {
                        let open = self.expanded == Some(e.id);
                        if icon_button(ui, icon::INFO, if open { "Ocultar original" } else { "Ver transcrição original" }).clicked() {
                            self.expanded = if open { None } else { Some(e.id) };
                        }
                    }
                    if icon_button(ui, icon::COPY, "Copiar").clicked() {
                        ui.ctx().copy_text(e.final_text.clone());
                        self.shared.status.lock().notice = Some("Texto copiado.".into());
                    }
                });
            });
            ui.add(egui::Label::new(RichText::new(&e.final_text).size(14.5).color(p.text)).wrap());
            if self.expanded == Some(e.id) {
                ui.add_space(4.0);
                Frame::new()
                    .fill(p.input)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("Transcrição original").size(12.0).color(p.text_muted));
                        ui.add(egui::Label::new(RichText::new(&e.raw_text).size(13.5).color(p.text_muted)).wrap());
                    });
            }
        });
        ui.add_space(8.0);
    }

    // ------------------------------------------------------------------- Histórico

    fn page_history(&mut self, ui: &mut egui::Ui) {
        let p = palette(ui.ctx());
        page_header(ui, "Histórico", "Tudo fica salvo apenas neste computador.");
        ui.horizontal(|ui| {
            Frame::new()
                .fill(p.input)
                .stroke(Stroke::new(1.0, p.stroke))
                .corner_radius(CornerRadius::same(9))
                .inner_margin(Margin::symmetric(10, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(icon_text(icon::SEARCH, 13.0, p.text_muted));
                        let r = ui.add(
                            TextEdit::singleline(&mut self.history_query)
                                .hint_text("Buscar no texto ou no app…")
                                .frame(egui::Frame::NONE)
                                .desired_width(320.0),
                        );
                        if r.changed() {
                            self.refresh_history(true);
                        }
                    });
                });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.confirm_clear {
                    if ghost_button(ui, None, "Cancelar").clicked() {
                        self.confirm_clear = false;
                    }
                    let b = egui::Button::new(RichText::new("Confirmar exclusão").color(Color32::WHITE)).fill(p.danger);
                    if ui.add(b).clicked() {
                        self.shared.history.clear();
                        self.confirm_clear = false;
                        self.refresh_history(true);
                    }
                } else if ghost_button(ui, Some(icon::DELETE), "Limpar histórico").clicked() {
                    self.confirm_clear = true;
                }
                if ghost_button(ui, Some(icon::REFRESH), "Reprocessar última gravação").on_hover_text("Envia de novo o último áudio e copia o resultado").clicked() {
                    let _ = self.cmd_tx.send(EngineCmd::RetryLast);
                }
            });
        });
        ui.add_space(10.0);
        if self.history.is_empty() {
            muted(ui, "Nenhuma transcrição encontrada.");
        }
        let items = self.history.clone();
        for e in &items {
            self.entry_card(ui, e, true);
        }
    }

    // ------------------------------------------------------------------- Reuniões

    fn page_meetings(&mut self, ui: &mut egui::Ui) {
        use crate::meeting;
        let ctx = ui.ctx().clone();
        let p = palette(&ctx);
        page_header(
            ui,
            "Reuniões",
            "Grava o seu microfone e o som do computador, transcreve, identifica quem fala e resume. Funciona com Teams, Zoom, Meet ou qualquer outro app.",
        );
        let (recording, busy, started, error) = {
            let l = self.shared.meeting.lock();
            (l.recording, l.busy.clone(), l.started, l.error.clone())
        };
        card(ui, |ui| {
            ui.horizontal(|ui| {
                if recording {
                    let secs = started.map_or(0, |t| (chrono::Local::now() - t).num_seconds().max(0));
                    ui.label(RichText::new("●").size(16.0).color(p.danger));
                    ui.label(semibold(format!("Gravando · {:02}:{:02}", secs / 60, secs % 60), 15.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button(ui, "Parar e resumir").clicked() {
                            meeting::stop(&self.shared.meeting);
                        }
                    });
                } else if let Some(step) = &busy {
                    ui.spinner();
                    ui.label(RichText::new(step).color(p.text_muted));
                } else {
                    if primary_button(ui, "Iniciar gravação").clicked() {
                        self.meeting_rename = None;
                        meeting::start(&self.shared.meeting, self.shared.overlay.clone(), ctx.clone());
                    }
                    ui.add_space(8.0);
                    ui.label(RichText::new("ou").color(p.text_muted));
                    keycaps(ui, &HotkeyTarget::Meeting.caps(&self.settings()));
                    ui.label(RichText::new("de qualquer lugar").color(p.text_muted));
                }
            });
            ui.add_space(4.0);
            muted(ui, "Avise os participantes de que a reunião está sendo gravada. O Wisper tira do microfone o som que sai das caixas, mas com fone de ouvido o resultado é melhor.");
            if recording || busy.is_some() {
                return;
            }
            ui.add_space(6.0);
            let s = self.settings();
            if s.llm_provider != LlmProvider::None {
                let mut cleanup = s.meeting_cleanup;
                setting_row(ui, "Revisar o texto com a IA", "No final, corrige pontuação, nomes e palavras mal reconhecidas antes do resumo.", |ui| {
                    toggle(ui, &mut cleanup);
                });
                if cleanup != s.meeting_cleanup {
                    self.edit(&ctx, |x| x.meeting_cleanup = cleanup);
                }
            }
            #[cfg(windows)]
            {
                let mut detect = s.meeting_detect;
                setting_row(ui, "Avisar quando uma chamada começar", "Quando Teams, Zoom, Meet, Webex ou Slack começam a usar o microfone, o Wisper lembra do atalho para gravar.", |ui| {
                    toggle(ui, &mut detect);
                });
                if detect != s.meeting_detect {
                    self.edit(&ctx, |x| x.meeting_detect = detect);
                }
            }
            if s.asr_provider == AsrProvider::Local {
                self.meeting_model_row(ui, &s);
            }
        });
        if let Some(e) = &error {
            ui.add_space(8.0);
            if banner(ui, BannerKind::Error, e) {
                self.shared.meeting.lock().error = None;
            }
        }
        let (lines, people, names): (Vec<_>, Vec<_>, Vec<String>) = {
            let l = self.shared.meeting.lock();
            let names = l.lines.iter().map(|x| l.name(x).to_string()).collect();
            (l.lines.clone(), l.speakers.clone(), names)
        };
        if !lines.is_empty() {
            ui.add_space(12.0);
            card(ui, |ui| {
                section_title(ui, icon::HISTORY, "Transcrição");
                if !people.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                        for (i, sp) in people.iter().enumerate() {
                            if let Some((idx, text)) = &mut self.meeting_rename
                                && *idx == i
                            {
                                let r = ui.add(TextEdit::singleline(text).desired_width(160.0));
                                r.request_focus();
                                if ui.input(|inp| inp.key_pressed(egui::Key::Escape)) {
                                    self.meeting_rename = None;
                                } else if r.lost_focus() {
                                    let name = text.clone();
                                    self.meeting_rename = None;
                                    meeting::rename(&self.shared.meeting, i, &name);
                                }
                                continue;
                            }
                            ui.label(RichText::new("●").size(12.0).color(speaker_color(&p, i, sp.me)));
                            ui.label(semibold(&sp.name, 13.5).color(p.text));
                            if icon_button(ui, icon::EDIT, "Corrigir o nome (o Wisper lembra desta voz nas próximas reuniões)").clicked() {
                                self.meeting_rename = Some((i, sp.name.clone()));
                            }
                        }
                    });
                    ui.add_space(4.0);
                }
                for (l, name) in lines.iter().zip(&names) {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format!("{:02}:{:02}", l.at / 60, l.at % 60)).size(12.5).color(p.text_muted));
                        let color = match l.speaker.and_then(|i| people.get(i).map(|s| (i, s.me))) {
                            Some((i, me)) => speaker_color(&p, i, me),
                            None if l.who == meeting::Who::Me => p.accent,
                            None => p.success,
                        };
                        ui.label(semibold(name, 13.5).color(color));
                        ui.label(RichText::new(&l.text).size(14.0).color(p.text));
                    });
                }
            });
        }
        let voices = crate::speakers::known();
        if !voices.is_empty() {
            ui.add_space(12.0);
            card(ui, |ui| {
                section_title(ui, icon::PEOPLE, "Vozes conhecidas");
                muted(ui, "Pessoas que o Wisper reconhece pela voz. Remova uma voz se o nome estiver aparecendo para a pessoa errada.");
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                    for v in &voices {
                        if chip(ui, &v.name) {
                            crate::speakers::forget(&v.name);
                        }
                    }
                });
            });
        }
        ui.add_space(12.0);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                section_title(ui, icon::BOOK, "Reuniões salvas");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ghost_button(ui, Some(icon::LINK), "Abrir pasta").clicked() {
                        let _ = std::fs::create_dir_all(meeting::dir());
                        let _ = open_path(meeting::dir());
                    }
                });
            });
            let mut files: Vec<_> = std::fs::read_dir(meeting::dir())
                .map(|d| d.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect())
                .unwrap_or_default();
            files.sort();
            files.reverse();
            if files.is_empty() {
                muted(ui, "Nenhuma reunião gravada ainda.");
            } else {
                ui.add(TextEdit::singleline(&mut self.meeting_query).hint_text("Buscar nas reuniões (nome, assunto, palavra…)").desired_width(f32::INFINITY));
                ui.add_space(4.0);
            }
            let query = self.meeting_query.trim().to_string();
            let found: Vec<(std::path::PathBuf, String)> = if query.is_empty() {
                files.iter().take(30).map(|f| (f.clone(), String::new())).collect()
            } else {
                if self.meeting_hits.as_ref().is_none_or(|(q, _)| *q != query) {
                    self.meeting_hits = Some((query.clone(), meeting::search(&files, &query)));
                }
                self.meeting_hits.as_ref().unwrap().1.clone()
            };
            if !query.is_empty() && found.is_empty() {
                muted(ui, "Nenhuma reunião com esse texto.");
            }
            for (f, snippet) in &found {
                let name = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                setting_row(ui, &name, snippet, |ui| {
                    if icon_button(ui, icon::COPY, "Copiar").clicked() {
                        ui.ctx().copy_text(std::fs::read_to_string(f).unwrap_or_default());
                        self.shared.status.lock().notice = Some("Reunião copiada.".into());
                    }
                    if icon_button(ui, icon::LINK, "Abrir").clicked() {
                        let _ = open_path(f);
                    }
                });
            }
        });
    }

    // ------------------------------------------------------------------- Dicionário

    fn page_dictionary(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        page_header(
            ui,
            "Dicionário",
            "Nomes, siglas e termos que a IA deve escrever exatamente assim (ex.: nomes de clientes, produtos, jargões).",
        );
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let r = ui.add(TextEdit::singleline(&mut self.new_word).hint_text("Ex.: Kubernetes, Dra. Lívia, PickForge").desired_width(380.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if primary_button(ui, "Adicionar").clicked() || enter {
                    let words: Vec<String> = self
                        .new_word
                        .split([',', ';', '\n'])
                        .map(|w| w.trim().to_string())
                        .filter(|w| !w.is_empty())
                        .collect();
                    if !words.is_empty() {
                        self.edit(&ctx, |s| {
                            for w in words {
                                if !s.dictionary.iter().any(|x| x.eq_ignore_ascii_case(&w)) {
                                    s.dictionary.push(w);
                                }
                            }
                        });
                        self.new_word.clear();
                        r.request_focus();
                    }
                }
            });
            muted(ui, "Dica: separe várias palavras com vírgula.");
        });
        ui.add_space(12.0);
        let words = self.settings().dictionary;
        if words.is_empty() {
            muted(ui, "Seu dicionário está vazio.");
        }
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            for (i, w) in words.iter().enumerate() {
                if chip(ui, w) {
                    remove = Some(i);
                }
            }
        });
        if let Some(i) = remove {
            self.edit(&ctx, |s| {
                let w = s.dictionary.remove(i);
                s.dictionary_ignored.push(w);
            });
        }
    }

    // ------------------------------------------------------------------- Snippets

    fn page_snippets(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = palette(&ctx);
        page_header(
            ui,
            "Atalhos de texto",
            "Diga a frase-gatilho e o Wisper insere o texto completo (assinaturas, endereços, links…).",
        );
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Quando eu disser").size(13.0).color(p.text_muted));
                    ui.add(TextEdit::singleline(&mut self.new_trigger).hint_text("ex.: minha assinatura").desired_width(220.0));
                });
                ui.vertical(|ui| {
                    ui.label(RichText::new("Inserir").size(13.0).color(p.text_muted));
                    ui.add(TextEdit::multiline(&mut self.new_expansion).hint_text("Texto completo…").desired_rows(2).desired_width(380.0));
                });
            });
            if primary_button(ui, "Adicionar atalho").clicked()
                && !self.new_trigger.trim().is_empty()
                && !self.new_expansion.trim().is_empty()
            {
                let sn = Snippet { trigger: self.new_trigger.trim().into(), expansion: self.new_expansion.clone() };
                self.edit(&ctx, |s| s.snippets.push(sn));
                self.new_trigger.clear();
                self.new_expansion.clear();
            }
        });
        ui.add_space(10.0);
        let snippets = self.settings().snippets;
        let mut remove = None;
        for (i, sn) in snippets.iter().enumerate() {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(semibold(format!("“{}”", sn.trigger), 14.5).color(p.accent));
                    ui.label(icon_text(icon::FORWARD, 12.0, p.text_muted));
                    ui.add(egui::Label::new(RichText::new(&sn.expansion).color(p.text)).truncate());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, icon::DELETE, "Excluir").clicked() {
                            remove = Some(i);
                        }
                    });
                });
            });
            ui.add_space(6.0);
        }
        if let Some(i) = remove {
            self.edit(&ctx, |s| {
                s.snippets.remove(i);
            });
        }
    }

    // ------------------------------------------------------------------- Estilos

    fn page_styles(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = palette(&ctx);
        page_header(ui, "Estilos", "O tom do texto se adapta ao app em que você está ditando.");
        let s = self.settings();

        card(ui, |ui| {
            section_title(ui, icon::STYLE, "Estilo padrão");
            let mut default = s.default_style;
            ui.horizontal_wrapped(|ui| {
                for st in Style::ALL {
                    if ui.selectable_label(default == st, st.label()).on_hover_text(st.description()).clicked() {
                        default = st;
                    }
                }
            });
            muted(ui, default.description());
            if default != s.default_style {
                self.edit(&ctx, |x| x.default_style = default);
            }
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            section_title(ui, icon::GLOBE, "Regras por aplicativo");
            muted(ui, "O trecho é procurado no nome do programa (ex.: slack, outlook) ou no título da janela (ex.: Gmail).");
            ui.add_space(6.0);
            let mut rules = s.style_rules.clone();
            let mut changed = false;
            let mut remove = None;
            egui::Grid::new("rules").num_columns(3).spacing([12.0, 8.0]).striped(false).show(ui, |ui| {
                ui.label(RichText::new("App ou site").size(12.5).color(p.text_muted));
                ui.label(RichText::new("Estilo").size(12.5).color(p.text_muted));
                ui.label("");
                ui.end_row();
                for (i, r) in rules.iter_mut().enumerate() {
                    changed |= ui.add_sized([240.0, 30.0], TextEdit::singleline(&mut r.pattern)).lost_focus();
                    {
                        let combo = egui::ComboBox::from_id_salt(("style", i)).selected_text(r.style.label()).width(200.0).show_ui(ui, |ui| {
                            for st in Style::ALL {
                                changed |= ui.selectable_value(&mut r.style, st, st.label()).clicked();
                            }
                        });
                        a11y_name(&combo.response, egui::Role::ComboBox, "Estilo da regra");
                    }
                    if icon_button(ui, icon::DELETE, "Remover regra").clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
                ui.add_sized([240.0, 30.0], TextEdit::singleline(&mut self.new_rule).hint_text("ex.: notion"));
                {
                    let combo = egui::ComboBox::from_id_salt("new-style").selected_text(self.new_rule_style.label()).width(200.0).show_ui(ui, |ui| {
                        for st in Style::ALL {
                            ui.selectable_value(&mut self.new_rule_style, st, st.label());
                        }
                    });
                    a11y_name(&combo.response, egui::Role::ComboBox, "Estilo da nova regra");
                }
                if icon_button(ui, icon::ADD, "Adicionar regra").clicked() && !self.new_rule.trim().is_empty() {
                    rules.push(StyleRule { pattern: self.new_rule.trim().to_lowercase(), style: self.new_rule_style });
                    self.new_rule.clear();
                    changed = true;
                }
                ui.end_row();
            });
            if let Some(i) = remove {
                rules.remove(i);
                changed = true;
            }
            if changed || rules != s.style_rules {
                self.edit(&ctx, |x| x.style_rules = rules);
            }
        });
    }

    // ------------------------------------------------------------------- Contas e IA

    fn page_ai(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = palette(&ctx);
        page_header(
            ui,
            "Contas e IA",
            if cfg!(windows) {
                "Escolha quais IAs transcrevem sua voz e formatam o texto. Suas chaves ficam cifradas neste computador (DPAPI do Windows)."
            } else {
                "Escolha quais IAs transcrevem sua voz e formatam o texto. Suas chaves ficam no chaveiro do sistema."
            },
        );

        self.local_card(ui);
        ui.add_space(12.0);
        self.chatgpt_card(ui);
        ui.add_space(12.0);

        let s = self.settings();

        // --- Reconhecimento de voz
        card(ui, |ui| {
            section_title(ui, icon::MIC, "1. Reconhecimento de voz (voz → texto)");
            let mut asr = s.asr_provider;
            setting_row(ui, "Provedor", "Quem converte o áudio em texto.", |ui| {
                {
                    let combo = egui::ComboBox::from_id_salt("asr").selected_text(asr.label()).width(260.0).show_ui(ui, |ui| {
                        for a in AsrProvider::ALL {
                            ui.selectable_value(&mut asr, a, a.label());
                        }
                    });
                    a11y_name(&combo.response, egui::Role::ComboBox, "Reconhecimento de voz");
                }
            });
            if asr != s.asr_provider {
                self.edit(&ctx, |x| x.asr_provider = asr);
            }
            let s = self.settings();
            if s.asr_provider == AsrProvider::Local {
                let m = s.local_whisper();
                let installed = crate::local::manager().model_installed(m);
                muted(
                    ui,
                    &if installed {
                        format!("Usando {} no seu computador (escolha o modelo em \"IA local\", acima).", m.label)
                    } else {
                        format!("Baixe o {} em \"IA local\", acima, para começar.", m.label)
                    },
                );
            } else {
                let mut model = s.asr_model();
                setting_row(ui, "Modelo", "", |ui| {
                    model_picker(ui, "asr-model", &mut model, s.asr_provider.suggested_models());
                });
                if model != s.asr_model() {
                    self.edit(&ctx, |x| x.set_asr_model(model));
                }
            }
            if s.asr_provider == AsrProvider::Custom {
                let mut url = s.custom_asr_url.clone();
                setting_row(ui, "Endereço do servidor", "Compatível com /v1/audio/transcriptions (faster-whisper-server, LocalAI, whisper.cpp…).", |ui| {
                    ui.add(TextEdit::singleline(&mut url).desired_width(260.0));
                });
                if url != s.custom_asr_url {
                    self.edit(&ctx, |x| x.custom_asr_url = url);
                }
            }
            let key_id = s.asr_provider.key_id();
            self.key_row(ui, key_id, s.asr_provider == AsrProvider::Custom);
            let st = self.shared.settings.clone();
            test_row(ui, &self.test_asr, "Testar reconhecimento", move || providers::test_asr(&st.read().clone()));
        });
        ui.add_space(12.0);

        // --- Formatação
        card(ui, |ui| {
            section_title(ui, icon::AI, "2. Formatação com IA (texto bruto → texto final)");
            let s = self.settings();
            let mut llm = s.llm_provider;
            setting_row(ui, "Provedor", "Remove vícios de fala, pontua, aplica correções e o estilo do app.", |ui| {
                {
                    let combo = egui::ComboBox::from_id_salt("llm").selected_text(llm.label()).width(260.0).show_ui(ui, |ui| {
                        for l in LlmProvider::ALL {
                            ui.selectable_value(&mut llm, l, l.label());
                        }
                    });
                    a11y_name(&combo.response, egui::Role::ComboBox, "Modelo de linguagem");
                }
            });
            if llm != s.llm_provider {
                self.edit(&ctx, |x| x.llm_provider = llm);
            }
            let s = self.settings();
            if !matches!(s.llm_provider, LlmProvider::None | LlmProvider::Local | LlmProvider::ChatGpt) {
                let mut model = s.llm_model();
                setting_row(ui, "Modelo", "", |ui| {
                    model_picker(ui, "llm-model", &mut model, s.llm_provider.suggested_models());
                });
                if model != s.llm_model() {
                    self.edit(&ctx, |x| x.set_llm_model(model));
                }
            }
            match s.llm_provider {
                LlmProvider::Ollama => {
                    let mut url = s.ollama_url.clone();
                    setting_row(ui, "Endereço do Ollama", "", |ui| {
                        ui.add(TextEdit::singleline(&mut url).desired_width(260.0));
                    });
                    if url != s.ollama_url {
                        self.edit(&ctx, |x| x.ollama_url = url);
                    }
                }
                LlmProvider::Custom => {
                    let mut url = s.custom_llm_url.clone();
                    setting_row(ui, "Endereço do servidor", "Compatível com /v1/chat/completions (LM Studio, OpenRouter, vLLM…).", |ui| {
                        ui.add(TextEdit::singleline(&mut url).desired_width(260.0));
                    });
                    if url != s.custom_llm_url {
                        self.edit(&ctx, |x| x.custom_llm_url = url);
                    }
                    self.key_row(ui, "custom", true);
                }
                LlmProvider::None => {
                    muted(ui, "O texto será inserido exatamente como foi transcrito. O modo comando fica indisponível.");
                }
                LlmProvider::Local => {
                    let m = s.local_llm();
                    let installed = crate::local::manager().model_installed(m);
                    muted(
                        ui,
                        &if installed {
                            format!("Usando {} no seu computador (escolha o modelo em \"IA local\", acima).", m.label)
                        } else {
                            format!("Baixe o {} em \"IA local\", acima, para começar.", m.label)
                        },
                    );
                }
                LlmProvider::ChatGpt => match crate::chatgpt::credentials(&s) {
                    Some(c) => {
                        muted(ui, &format!("Conectado como {} · modelo {}.", c.email, if s.chatgpt_model.is_empty() { "—" } else { &s.chatgpt_model }));
                    }
                    None => {
                        muted(ui, "Entre com sua conta no cartão \"ChatGPT\", acima.");
                    }
                },
                other => {
                    if other.key_id() != s.asr_provider.key_id() {
                        self.key_row(ui, other.key_id(), false);
                    } else {
                        muted(ui, "Usa a mesma chave do reconhecimento de voz.");
                    }
                }
            }
            if s.asr_provider == AsrProvider::Gemini && s.llm_provider == LlmProvider::Gemini {
                ui.add_space(4.0);
                banner(ui, BannerKind::Success, "Gemini nas duas etapas: o áudio é transcrito e formatado numa única chamada (mais rápido).");
            }
            let st = self.shared.settings.clone();
            test_row(ui, &self.test_llm, "Testar formatação", move || providers::test_llm(&st.read().clone()));
        });
        ui.add_space(12.0);

        // --- Chaves salvas
        card(ui, |ui| {
            section_title(ui, icon::KEY, "Chaves de API");
            let s = self.settings();
            for (id, name, url) in KEY_LINKS {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if s.has_secret(id) {
                            if ghost_button(ui, Some(icon::DELETE), "Remover").clicked() {
                                self.edit(&ctx, |x| x.set_secret(id, ""));
                            }
                            ui.label(RichText::new("salva").color(p.success));
                            ui.label(icon_text(icon::CHECK, 12.0, p.success));
                        } else {
                            if ui.link("Obter chave").clicked() {
                                ctx.open_url(egui::OpenUrl::new_tab(url));
                            }
                            ui.label(RichText::new("não configurada").color(p.text_muted));
                        }
                    });
                });
            }
        });
    }

    // ------------------------------------------------------------------- IA local

    fn local_card(&mut self, ui: &mut egui::Ui) {
        use crate::local::{LLM_MODELS, ServerState, WHISPER_MODELS};
        let ctx = ui.ctx().clone();
        let p = palette(&ctx);
        let lm = crate::local::manager();
        let s = self.settings();

        // Ativa modelos cujo download acabou de terminar.
        let mut activated = Vec::new();
        self.pending_use.retain(|(whisper, id)| {
            let m = if *whisper { crate::local::whisper_model(id) } else { crate::local::llm_model(id) };
            let engine_ok = if *whisper {
                lm.engine_installed(lm.hardware.whisper_engine(s.whisper_force_cpu)) || lm.engine_installed(crate::local::Engine::WhisperCpu)
            } else {
                lm.engine_installed(crate::local::Engine::LlamaVulkan)
            };
            if lm.model_installed(m) && engine_ok {
                activated.push((*whisper, *id));
                false
            } else {
                !lm.download_of(&format!("model:{id}")).is_some_and(|d| d.finished && d.error.is_some())
            }
        });
        for (whisper, id) in activated {
            self.use_local(&ctx, whisper, id);
        }

        let busy = lm.downloads().values().any(|d| !d.finished)
            || matches!(lm.whisper_state(), ServerState::Loading)
            || matches!(lm.llama_state(), ServerState::Loading);
        if busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }

        card(ui, |ui| {
            section_title(ui, icon::BOLT, "IA local — offline, grátis e privada");
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Roda no seu computador: whisper.cpp transcreve a voz e llama.cpp (Gemma 4) formata o texto. \
                         Nada sai da sua máquina e não precisa de assinatura nem chave.",
                    )
                    .size(13.5)
                    .color(p.text_muted),
                )
                .wrap(),
            );
            ui.add_space(4.0);
            Frame::new().fill(p.accent_soft).corner_radius(CornerRadius::same(8)).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(icon_text(icon::MONITOR, 14.0, p.accent));
                    ui.add(egui::Label::new(RichText::new(lm.hardware.summary()).size(13.0).color(p.text)).wrap());
                });
            });

            let whisper_rec = crate::local::whisper_model(lm.hardware.recommended_whisper());
            let llm_rec = crate::local::llm_model(lm.hardware.recommended_llm());
            let all_ready = s.asr_provider == AsrProvider::Local
                && s.llm_provider == LlmProvider::Local
                && lm.model_installed(s.local_whisper())
                && lm.model_installed(s.local_llm());
            if !all_ready {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let missing: u64 = [whisper_rec, llm_rec].iter().filter(|m| !lm.model_installed(m)).map(|m| m.size_mb).sum();
                    let label = if missing == 0 {
                        "Ativar a IA local (modelos já baixados)".to_string()
                    } else {
                        format!("Configurar tudo automaticamente (≈{})", format_size(missing))
                    };
                    if primary_button(ui, label)
                        .on_hover_text(format!("Baixa e ativa {} + {}, os recomendados para o seu computador.", whisper_rec.label, llm_rec.label))
                        .clicked()
                    {
                        self.download_local(&ctx, true, whisper_rec);
                        self.download_local(&ctx, false, llm_rec);
                    }
                    muted(ui, &format!("{} + {}", whisper_rec.label, llm_rec.label));
                });
            }

            ui.add_space(10.0);
            ui.label(semibold("Reconhecimento de voz (whisper.cpp)", 14.5).color(p.text));
            for m in WHISPER_MODELS.iter() {
                self.local_model_row(ui, true, m, m.id == whisper_rec.id);
            }
            ui.add_space(8.0);
            ui.label(semibold("Formatação do texto (llama.cpp)", 14.5).color(p.text));
            for m in LLM_MODELS.iter() {
                self.local_model_row(ui, false, m, m.id == llm_rec.id);
            }

            ui.add_space(8.0);
            let state_text = |st: ServerState| match st {
                ServerState::Stopped => ("não carregado".to_string(), p.text_muted),
                ServerState::Loading => ("carregando…".to_string(), p.accent),
                ServerState::Ready(d) => (d, p.success),
                ServerState::Failed(e) => (format!("falhou: {e}"), p.danger),
            };
            ui.horizontal_wrapped(|ui| {
                let (w, wc) = state_text(lm.whisper_state());
                let (l, lc) = state_text(lm.llama_state());
                ui.label(RichText::new("Whisper:").size(13.0).color(p.text_muted));
                ui.label(RichText::new(w).size(13.0).color(wc));
                ui.label(RichText::new("  ·  Formatação:").size(13.0).color(p.text_muted));
                ui.label(RichText::new(l).size(13.0).color(lc));
            });
            ui.horizontal(|ui| {
                if ghost_button(ui, Some(icon::BOLT), "Carregar agora").on_hover_text("Carrega os modelos em uso na memória da GPU").clicked() {
                    preload_local(self.shared.settings.read().clone(), ctx.clone(), true);
                }
                if ghost_button(ui, Some(icon::CLOSE), "Liberar memória").on_hover_text("Descarrega os modelos (recarregam no próximo ditado)").clicked() {
                    lm.unload_all();
                }
                if ghost_button(ui, Some(icon::LINK), "Abrir pasta").clicked() {
                    let _ = open_path(lm.root());
                }
                muted(ui, &format!("{} em disco", format_size(lm.disk_usage_mb())));
            });
            let mut preload = s.preload_local;
            setting_row(ui, "Carregar ao abrir o Wisper", "O primeiro ditado sai instantâneo (usa memória da GPU enquanto o app está aberto).", |ui| {
                toggle(ui, &mut preload);
            });
            if preload != s.preload_local {
                self.edit(&ctx, |x| x.preload_local = preload);
            }
            if lm.hardware.gpu_name.is_some() {
                let mut cpu = s.whisper_force_cpu;
                setting_row(ui, "Rodar o Whisper no processador", "Use se a placa de vídeo estiver ocupada (ex.: jogos). Bem mais lento.", |ui| {
                    toggle(ui, &mut cpu);
                });
                if cpu != s.whisper_force_cpu {
                    self.edit(&ctx, |x| x.whisper_force_cpu = cpu);
                    lm.unload_all();
                }
            }
        });
    }

    /// Modelo do Whisper local só para as reuniões (mais preciso; a velocidade importa menos).
    fn meeting_model_row(&mut self, ui: &mut egui::Ui, s: &Settings) {
        let ctx = ui.ctx().clone();
        let p = palette(&ctx);
        let lm = crate::local::manager();
        let dictation = s.local_whisper();
        let chosen = (!s.meeting_whisper_model.is_empty()).then(|| crate::local::whisper_model(&s.meeting_whisper_model));
        let label = |m: Option<&crate::local::ModelInfo>| match m {
            Some(m) => m.label.to_string(),
            None => format!("Mesmo do ditado ({})", dictation.label),
        };
        let mut pick = None;
        setting_row(ui, "Modelo de transcrição", "Um modelo maior erra menos; fica carregado só durante a reunião.", |ui| {
            let combo = egui::ComboBox::from_id_salt("meeting-model").selected_text(label(chosen)).width(240.0).show_ui(ui, |ui| {
                if ui.selectable_label(chosen.is_none(), label(None)).clicked() {
                    pick = Some(String::new());
                }
                for m in crate::local::WHISPER_MODELS.iter().filter(|m| m.id != dictation.id) {
                    if ui.selectable_label(chosen.is_some_and(|c| c.id == m.id), m.label).clicked() {
                        pick = Some(m.id.to_string());
                    }
                }
            });
            a11y_name(&combo.response, egui::Role::ComboBox, "Modelo de transcrição das reuniões");
        });
        if let Some(m) = chosen.filter(|m| !lm.model_installed(m)) {
            ui.horizontal(|ui| {
                muted(ui, format!("O {} ainda não foi baixado; até lá, as reuniões usam o modelo do ditado.", m.label));
                match lm.download_of(&format!("model:{}", m.id)) {
                    Some(d) if !d.finished => {
                        ui.add(egui::ProgressBar::new(d.fraction()).desired_width(120.0).text(RichText::new(format!("{:.0}%", d.fraction() * 100.0)).size(12.0)));
                    }
                    d => {
                        if ghost_button(ui, Some(icon::DOWNLOAD), &format!("Baixar ({})", format_size(m.size_mb))).clicked() {
                            let c = ctx.clone();
                            lm.install(lm.hardware.whisper_engine(s.whisper_force_cpu), m, move || c.request_repaint());
                        }
                        if let Some(e) = d.and_then(|d| d.error) {
                            ui.label(icon_text(icon::WARNING, 13.0, p.danger)).on_hover_text(e);
                        }
                    }
                }
            });
        }
        if let Some(id) = pick {
            self.edit(&ctx, |x| x.meeting_whisper_model = id);
        }
    }

    fn local_model_row(&mut self, ui: &mut egui::Ui, whisper: bool, m: &'static crate::local::ModelInfo, recommended: bool) {
        let ctx = ui.ctx().clone();
        let p = palette(&ctx);
        let lm = crate::local::manager();
        let s = self.settings();
        let installed = lm.model_installed(m);
        let in_use = if whisper {
            s.asr_provider == AsrProvider::Local && s.local_whisper().id == m.id
        } else {
            s.llm_provider == LlmProvider::Local && s.local_llm().id == m.id
        };
        let engine = if whisper { lm.hardware.whisper_engine(s.whisper_force_cpu) } else { crate::local::Engine::LlamaVulkan };
        let dl = lm.download_of(&format!("model:{}", m.id));
        let engine_dl = lm.download_of(&engine.download_id());
        let pending = self.pending_use.iter().any(|(w, id)| *w == whisper && *id == m.id);

        Frame::new()
            .fill(if in_use { p.accent_soft } else { p.card_hover.gamma_multiply(0.5) })
            .stroke(Stroke::new(1.0, if in_use { p.accent.gamma_multiply(0.5) } else { p.stroke }))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - 250.0).max(220.0));
                        ui.horizontal(|ui| {
                            ui.label(semibold(m.label, 14.0).color(p.text));
                            ui.label(RichText::new(format_size(m.size_mb)).size(12.0).color(p.text_muted));
                            if recommended {
                                ui.label(RichText::new("recomendado para seu PC").size(11.5).color(p.accent));
                            }
                        });
                        ui.add(egui::Label::new(RichText::new(m.description).size(12.5).color(p.text_muted)).wrap());
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let downloading = dl.as_ref().is_some_and(|d| !d.finished) || (pending && engine_dl.as_ref().is_some_and(|d| !d.finished));
                        if downloading {
                            if icon_button(ui, icon::CLOSE, "Cancelar download").clicked() {
                                lm.cancel(&format!("model:{}", m.id));
                                self.pending_use.retain(|(w, id)| !(*w == whisper && *id == m.id));
                            }
                            let (frac, label) = match (&dl, &engine_dl) {
                                (Some(d), _) if !d.finished => (d.fraction(), format!("{:.0}% de {}", d.fraction() * 100.0, format_size(m.size_mb))),
                                (_, Some(e)) if !e.finished => (e.fraction(), format!("motor {:.0}%", e.fraction() * 100.0)),
                                _ => (1.0, "concluindo…".into()),
                            };
                            ui.add(egui::ProgressBar::new(frac).desired_width(190.0).text(RichText::new(label).size(12.0)));
                        } else if let Some(err) = dl.as_ref().and_then(|d| d.error.clone()).filter(|_| !installed) {
                            if ghost_button(ui, Some(icon::REFRESH), "Tentar de novo").clicked() {
                                self.download_local(&ctx, whisper, m);
                            }
                            ui.label(icon_text(icon::WARNING, 13.0, p.danger)).on_hover_text(err);
                        } else if !installed {
                            if ghost_button(ui, Some(icon::DOWNLOAD), "Baixar e usar").clicked() {
                                self.download_local(&ctx, whisper, m);
                            }
                        } else {
                            if icon_button(ui, icon::DELETE, "Excluir do disco").clicked() {
                                if let Err(e) = lm.remove_model(m) {
                                    self.shared.status.lock().last_error = Some(format!("{e:#}"));
                                }
                            }
                            if in_use {
                                ui.label(RichText::new("em uso").color(p.success).size(13.0));
                                ui.label(icon_text(icon::CHECK, 13.0, p.success));
                            } else if primary_button(ui, "Usar").clicked() {
                                self.use_local(&ctx, whisper, m.id);
                            }
                        }
                    });
                });
            });
        ui.add_space(6.0);
    }

    fn download_local(&mut self, ctx: &egui::Context, whisper: bool, m: &'static crate::local::ModelInfo) {
        let lm = crate::local::manager();
        let engine = if whisper {
            lm.hardware.whisper_engine(self.settings().whisper_force_cpu)
        } else {
            crate::local::Engine::LlamaVulkan
        };
        let c = ctx.clone();
        lm.install(engine, m, move || c.request_repaint());
        if !self.pending_use.iter().any(|(w, id)| *w == whisper && *id == m.id) {
            self.pending_use.push((whisper, m.id));
        }
    }

    fn use_local(&mut self, ctx: &egui::Context, whisper: bool, id: &'static str) {
        self.edit(ctx, |x| {
            if whisper {
                x.asr_provider = AsrProvider::Local;
                x.local_whisper_model = id.to_string();
            } else {
                x.llm_provider = LlmProvider::Local;
                x.local_llm_model = id.to_string();
            }
        });
        self.shared.status.lock().notice = Some(format!(
            "{} ativado. Carregando na memória…",
            if whisper { crate::local::whisper_model(id).label } else { crate::local::llm_model(id).label }
        ));
        preload_local(self.shared.settings.read().clone(), ctx.clone(), true);
    }

    // ------------------------------------------------------------------- ChatGPT

    fn chatgpt_card(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = palette(&ctx);
        let s = self.settings();
        let creds = crate::chatgpt::credentials(&s);
        let busy = self.chat.lock().busy.clone();
        if busy.is_some() || self.chat.lock().loading_models {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
        card(ui, |ui| {
            section_title(ui, icon::AI, "ChatGPT — use sua assinatura Plus/Pro");
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Entre com sua conta e o Wisper usa o seu plano do ChatGPT para formatar o texto e no modo comando, sem chave de API. \
                         A OpenAI não permite transcrever áudio pelo plano, então combine com o Whisper local (ou outro reconhecimento).",
                    )
                    .size(13.5)
                    .color(p.text_muted),
                )
                .wrap(),
            );
            ui.add_space(6.0);
            match (&creds, &busy) {
                (_, Some(msg)) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(msg).color(p.text));
                    });
                }
                (None, None) => {
                    ui.horizontal(|ui| {
                        if primary_button(ui, "Entrar com ChatGPT").clicked() {
                            self.chatgpt_sign_in(&ctx);
                        }
                        muted(ui, "Abre o login da OpenAI no seu navegador.");
                    });
                }
                (Some(c), None) => {
                    if self.chat.lock().models.is_none() && !self.chat.lock().loading_models {
                        self.chatgpt_load_models(&ctx);
                    }
                    ui.horizontal(|ui| {
                        ui.label(icon_text(icon::CHECK, 14.0, p.success));
                        ui.label(RichText::new(format!("Conectado como {}", if c.email.is_empty() { &c.subject } else { &c.email })).color(p.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ghost_button(ui, None, "Sair").clicked() {
                                let mut tmp = self.settings();
                                let confirmed = crate::chatgpt::sign_out(&mut tmp);
                                self.edit(&ctx, |x| {
                                    x.secrets = tmp.secrets.clone();
                                    if x.llm_provider == LlmProvider::ChatGpt {
                                        x.llm_provider = LlmProvider::None;
                                    }
                                });
                                self.chat.lock().models = None;
                                self.shared.status.lock().notice = Some(if confirmed {
                                    "Você saiu da conta do ChatGPT.".into()
                                } else {
                                    "Credenciais apagadas, mas a revogação na OpenAI não foi confirmada. Você pode desconectar o Wisper nas configurações do ChatGPT.".into()
                                });
                            }
                        });
                    });
                    let models = self.chat.lock().models.clone();
                    let mut chosen = s.chatgpt_model.clone();
                    setting_row(ui, "Modelo", "Modelos liberados para a sua conta.", |ui| match &models {
                        Some(list) if !list.is_empty() => {
                            let current = list.iter().find(|m| m.slug == chosen).map(|m| m.name.clone()).unwrap_or_else(|| chosen.clone());
                            {
                                let combo = egui::ComboBox::from_id_salt("chatgpt-model").selected_text(current).width(260.0).show_ui(ui, |ui| {
                                    for m in list {
                                        ui.selectable_value(&mut chosen, m.slug.clone(), &m.name);
                                    }
                                });
                                a11y_name(&combo.response, egui::Role::ComboBox, "Modelo do ChatGPT");
                            }
                        }
                        _ => {
                            ui.spinner();
                        }
                    });
                    if chosen != s.chatgpt_model {
                        self.edit(&ctx, |x| x.chatgpt_model = chosen);
                    }
                    if s.llm_provider != LlmProvider::ChatGpt && primary_button(ui, "Usar o ChatGPT para formatar").clicked() {
                        self.edit(&ctx, |x| x.llm_provider = LlmProvider::ChatGpt);
                    }
                }
            }
            ui.add_space(4.0);
            muted(ui, "Claude Pro/Max e Google AI Pro: os termos da Anthropic e do Google não permitem o uso da assinatura por outros apps — use uma chave de API (o Gemini tem nível gratuito).");
        });
    }

    fn chatgpt_sign_in(&mut self, ctx: &egui::Context) {
        self.chat.lock().busy = Some("Aguardando você entrar no navegador…".into());
        let chat = self.chat.clone();
        let status = self.shared.status.clone();
        let global = self.shared.settings.clone();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let mut tmp = global.read().clone();
            let result = crate::chatgpt::sign_in(&mut tmp);
            {
                let mut g = global.write();
                g.chatgpt_host_id = tmp.chatgpt_host_id.clone();
                g.chatgpt_client_id = tmp.chatgpt_client_id.clone();
                match tmp.secrets.get("chatgpt") {
                    Some(v) => {
                        g.secrets.insert("chatgpt".into(), v.clone());
                    }
                    None => {
                        g.secrets.remove("chatgpt");
                    }
                }
                g.save();
            }
            let mut st = chat.lock();
            st.busy = None;
            st.models = None;
            drop(st);
            match result {
                Ok(email) => status.lock().notice = Some(format!("ChatGPT conectado: {email}.")),
                Err(e) => status.lock().last_error = Some(format!("Login do ChatGPT: {e:#}")),
            }
            c.request_repaint();
        });
    }

    fn chatgpt_load_models(&mut self, ctx: &egui::Context) {
        self.chat.lock().loading_models = true;
        let chat = self.chat.clone();
        let status = self.shared.status.clone();
        let global = self.shared.settings.clone();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let r = crate::chatgpt::access_token(&global).and_then(|t| crate::chatgpt::models(&t));
            let mut st = chat.lock();
            st.loading_models = false;
            match r {
                Ok(list) => {
                    if global.read().chatgpt_model.is_empty() {
                        if let Some(first) = list.first() {
                            let mut g = global.write();
                            g.chatgpt_model = first.slug.clone();
                            g.save();
                        }
                    }
                    st.models = Some(list);
                }
                Err(e) => {
                    st.models = Some(Vec::new());
                    status.lock().last_error = Some(format!("ChatGPT: {e:#}"));
                }
            }
            c.request_repaint();
        });
    }

    fn key_row(&mut self, ui: &mut egui::Ui, key_id: &'static str, optional: bool) {
        if key_id.is_empty() {
            return;
        }
        let ctx = ui.ctx().clone();
        let p = palette(&ctx);
        let has = self.settings().has_secret(key_id);
        let link = KEY_LINKS.iter().find(|(id, _, _)| *id == key_id).map(|(_, _, u)| *u);
        let desc = if optional { "Opcional para servidores locais." } else { "Cifrada e guardada só neste computador." };
        setting_row(ui, "Chave de API", desc, |ui| {
            if has && !self.key_inputs.contains_key(key_id) {
                if ghost_button(ui, None, "Alterar").clicked() {
                    self.key_inputs.insert(key_id, String::new());
                }
                ui.label(RichText::new("••••••••  salva").color(p.success));
            } else {
                let mut save = false;
                if primary_button(ui, "Salvar").clicked() {
                    save = true;
                }
                let buf = self.key_inputs.entry(key_id).or_default();
                let r = ui.add(TextEdit::singleline(buf).password(true).hint_text("cole a chave aqui").desired_width(200.0));
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    save = true;
                }
                if save {
                    let value = self.key_inputs.remove(key_id).unwrap_or_default();
                    if !value.trim().is_empty() {
                        self.edit(&ctx, |x| x.set_secret(key_id, &value));
                    }
                }
                if let Some(url) = link {
                    if ui.link("Obter chave").clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(url));
                    }
                }
            }
        });
    }

    // ------------------------------------------------------------------- Configurações

    fn page_settings(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = palette(&ctx);
        page_header(ui, "Configurações", "");
        let s = self.settings();

        card(ui, |ui| {
            section_title(ui, icon::SUN, "Aparência");
            let mut theme = s.theme;
            setting_row(ui, "Tema", &format!("Siga o {OS} ou escolha manualmente."), |ui| {
                segmented(
                    ui,
                    &mut theme,
                    &[(ThemeChoice::System, icon::SYSTEM, "Sistema"), (ThemeChoice::Light, icon::SUN, "Claro"), (ThemeChoice::Dark, icon::MOON, "Escuro")],
                );
            });
            if theme != s.theme {
                self.edit(&ctx, |x| x.theme = theme);
            }
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            section_title(ui, icon::KEYBOARD, "Atalhos");
            for (target, title, desc) in [
                (HotkeyTarget::Dictate, "Ditar", "Segure para falar; solte para inserir. Toque rápido = mãos-livres."),
                (HotkeyTarget::Command, "Modo comando", "Edite o texto selecionado por voz (\"deixe mais formal\", \"traduza para inglês\")."),
                (HotkeyTarget::Meeting, "Gravar reunião", "Inicia ou para a gravação de uma reunião, sem abrir o Wisper."),
            ] {
                setting_row(ui, title, desc, |ui| {
                    if cfg!(target_os = "linux") {
                        keycaps(ui, &target.caps(&s));
                    } else if self.capturing == Some(target) {
                        if ghost_button(ui, None, "Cancelar").clicked() {
                            hotkey::cancel_capture();
                            self.capturing = None;
                        }
                        ui.label(RichText::new("Pressione a nova combinação… (Esc cancela)").color(p.accent));
                    } else {
                        if ghost_button(ui, Some(icon::KEYBOARD), "Alterar").clicked() {
                            self.capturing = Some(target);
                            self.shared.status.lock().captured_hotkey = None;
                            hotkey::begin_capture();
                        }
                        keycaps(ui, &target.caps(&s));
                    }
                });
            }
            #[cfg(target_os = "linux")]
            match hotkey::error() {
                Some(e) => muted(ui, &format!("Atalhos globais indisponíveis neste sistema ({e}). Eles precisam do portal GlobalShortcuts (KDE Plasma, GNOME 48 ou mais novo, Hyprland).")),
                None => muted(ui, "No Linux, as teclas são definidas pelo sistema: altere em Configurações do sistema → Teclado → Atalhos (aplicativos)."),
            };
            let mut tap = s.tap_to_lock;
            setting_row(ui, "Toque rápido ativa mãos-livres", "Um toque no atalho começa a gravar; outro toque termina.", |ui| {
                toggle(ui, &mut tap);
            });
            if tap != s.tap_to_lock {
                self.edit(&ctx, |x| x.tap_to_lock = tap);
            }
            let mut max = s.max_recording_secs;
            setting_row(ui, "Duração máxima", "A gravação é encerrada automaticamente.", |ui| {
                let slider = ui.add(egui::Slider::new(&mut max, 30..=1200).show_value(false));
                a11y_name(&slider, egui::Role::Slider, "Duração máxima");
                let value = ui.add(egui::DragValue::new(&mut max).range(30..=1200).suffix(" s"));
                a11y_name(&value, egui::Role::SpinButton, "Duração máxima em segundos");
            });
            if max != s.max_recording_secs {
                self.edit(&ctx, |x| x.max_recording_secs = max);
            }
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            section_title(ui, icon::MIC, "Voz e idioma");
            let mut mic = s.microphone.clone();
            setting_row(ui, "Microfone", "", |ui| {
                if icon_button(ui, icon::REFRESH, "Atualizar lista").clicked() {
                    self.devices = audio::list_input_devices();
                }
                {
                    let combo = egui::ComboBox::from_id_salt("mic")
                        .selected_text(mic.clone().unwrap_or_else(|| format!("Padrão do {OS}")))
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut mic, None, format!("Padrão do {OS}"));
                            for d in &self.devices {
                                ui.selectable_value(&mut mic, Some(d.clone()), d);
                            }
                        });
                    a11y_name(&combo.response, egui::Role::ComboBox, "Microfone");
                }
            });
            if mic != s.microphone {
                self.edit(&ctx, |x| x.microphone = mic);
            }
            let langs = [
                ("auto", "Detectar automaticamente"),
                ("pt", "Português"),
                ("en", "English"),
                ("es", "Español"),
                ("fr", "Français"),
                ("de", "Deutsch"),
                ("it", "Italiano"),
                ("ja", "日本語"),
                ("zh", "中文"),
            ];
            let mut lang = s.language.clone();
            setting_row(ui, "Idioma principal", "Ajuda o reconhecimento; você pode misturar idiomas no modo automático.", |ui| {
                let current = langs.iter().find(|(c, _)| *c == lang).map(|(_, n)| *n).unwrap_or("Personalizado");
                {
                    let combo = egui::ComboBox::from_id_salt("lang").selected_text(current).width(260.0).show_ui(ui, |ui| {
                        for (code, name) in langs {
                            ui.selectable_value(&mut lang, code.to_string(), name);
                        }
                    });
                    a11y_name(&combo.response, egui::Role::ComboBox, "Idioma principal");
                }
            });
            if lang != s.language {
                self.edit(&ctx, |x| x.language = lang);
            }
            let mut method = s.insert_method;
            setting_row(ui, "Como inserir o texto", "Colar é instantâneo e preserva sua área de transferência. Digitar funciona em apps que bloqueiam colagem.", |ui| {
                segmented(ui, &mut method, &[(InsertMethod::Paste, icon::COPY, "Colar"), (InsertMethod::Type, icon::KEYBOARD, "Digitar")]);
            });
            if method != s.insert_method {
                self.edit(&ctx, |x| x.insert_method = method);
            }
            let mut stream = s.stream_audio;
            setting_row(
                ui,
                "Transcrever enquanto você fala",
                "O áudio vai para a IA durante a fala (Gemini Live, OpenAI Realtime ou trechos a cada pausa), e o texto fica pronto quase no instante em que você solta a tecla.",
                |ui| {
                    toggle(ui, &mut stream);
                },
            );
            if stream != s.stream_audio {
                self.edit(&ctx, |x| x.stream_audio = stream);
            }
            let mut compress = s.compress_audio;
            setting_row(ui, "Comprimir o áudio (Opus)", "Envia cerca de 10 vezes menos dados para a nuvem. A IA local sempre recebe o áudio original.", |ui| {
                toggle(ui, &mut compress);
            });
            if compress != s.compress_audio {
                self.edit(&ctx, |x| x.compress_audio = compress);
            }
            let mut skip = s.skip_format_when_clean;
            setting_row(
                ui,
                "Pular a formatação quando o texto já vem pronto",
                "Com o Gemini Live, o texto chega pontuado e sem vícios de fala; a IA de formatação só entra nos estilos formal, muito casual e técnico. Cerca de 1 s mais rápido.",
                |ui| {
                    toggle(ui, &mut skip);
                },
            );
            if skip != s.skip_format_when_clean {
                self.edit(&ctx, |x| x.skip_format_when_clean = skip);
            }
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            section_title(ui, icon::SHIELD, "Privacidade");
            let mut use_ctx = s.use_context;
            setting_row(
                ui,
                "Usar contexto da tela",
                "Envia à IA o nome do app, o título da janela e o texto ao redor do cursor para acertar nomes e o tom. Campos de senha nunca são lidos.",
                |ui| {
                    toggle(ui, &mut use_ctx);
                },
            );
            if use_ctx != s.use_context {
                self.edit(&ctx, |x| x.use_context = use_ctx);
            }
            let mut keep = s.keep_last_audio;
            setting_row(ui, "Guardar a última gravação", "Permite reenviar o áudio se a internet falhar.", |ui| {
                toggle(ui, &mut keep);
            });
            if keep != s.keep_last_audio {
                self.edit(&ctx, |x| x.keep_last_audio = keep);
            }
            let mut learn = s.learn_corrections;
            setting_row(
                ui,
                "Aprender com suas correções",
                "Depois de um ditado, relê o campo por até 1 minuto. Palavras que você corrigir entram sozinhas no Dicionário (remova as que não quiser). O texto lido não é salvo nem enviado.",
                |ui| {
                    toggle(ui, &mut learn);
                },
            );
            if learn != s.learn_corrections {
                self.edit(&ctx, |x| x.learn_corrections = learn);
            }
            setting_row(ui, "Pasta de dados", "Configurações, histórico e logs.", |ui| {
                if ghost_button(ui, Some(icon::LINK), "Abrir pasta").clicked() {
                    let _ = open_path(crate::settings::data_dir());
                }
            });
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            section_title(ui, icon::SETTINGS, "Sistema");
            let mut auto = s.autostart;
            setting_row(ui, &format!("Iniciar com o {OS}"), "Abre minimizado na bandeja do sistema.", |ui| {
                toggle(ui, &mut auto);
            });
            if auto != s.autostart {
                self.edit(&ctx, |x| x.autostart = auto);
            }
            setting_row(ui, "Versão", "", |ui| {
                ui.label(RichText::new(env!("CARGO_PKG_VERSION")).color(p.text_muted));
            });
        });
    }

    // ---------------------------------------------------------------------- Sobre

    fn page_about(&mut self, ui: &mut egui::Ui) {
        let p = palette(ui.ctx());
        let s = self.settings();
        let data = crate::settings::data_dir();
        let exe = std::env::current_exe().map(|e| e.display().to_string()).unwrap_or_default();
        let version = format!("{} ({})", env!("CARGO_PKG_VERSION"), env!("WISPER_COMMIT"));
        page_header(ui, "Sobre", if cfg!(windows) { "Ditado por voz com IA para Windows." } else { "Ditado por voz com IA para Linux." });
        card(ui, |ui| {
            ui.label(semibold("Wisper", 22.0));
            setting_row(ui, "Versão", "", |ui| {
                ui.label(RichText::new(&version).color(p.text_muted));
            });
            setting_row(ui, "Instalado em", &exe, |_| {});
            setting_row(ui, "Registro de eventos", "Útil para entender um erro.", |ui| {
                if ghost_button(ui, Some(icon::LINK), "Abrir log").clicked() {
                    let _ = open_path(data.join("wisper.log"));
                }
            });
            setting_row(ui, "Pasta de dados", &data.display().to_string(), |ui| {
                if ghost_button(ui, Some(icon::LINK), "Abrir pasta").clicked() {
                    let _ = open_path(&data);
                }
            });
            setting_row(ui, "Informações para suporte", "Versão e provedores em uso, sem chaves nem textos.", |ui| {
                if ghost_button(ui, Some(icon::COPY), "Copiar").clicked() {
                    ui.ctx().copy_text(format!(
                        "Wisper {version}\nVoz: {}\nFormatação: {}\nExecutável: {exe}",
                        s.asr_provider.label(),
                        s.llm_provider.label()
                    ));
                }
            });
        });
        ui.add_space(12.0);
        card(ui, |ui| {
            section_title(ui, icon::INFO, "Componentes de terceiros");
            muted(ui, "Interface com egui (MIT/Apache-2.0). Áudio comprimido com Opus (BSD). IA local com whisper.cpp e llama.cpp (MIT).");
        });
    }
}

fn model_picker(ui: &mut egui::Ui, id: &str, model: &mut String, suggestions: &[&str]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        {
            let combo = egui::ComboBox::from_id_salt(id).selected_text("").width(28.0).show_ui(ui, |ui| {
                for m in suggestions {
                    if ui.selectable_label(model == m, *m).clicked() {
                        *model = m.to_string();
                    }
                }
            });
            a11y_name(&combo.response, egui::Role::ComboBox, "Sugestões de modelo");
        }
        ui.add(TextEdit::singleline(model).desired_width(226.0));
    });
}

fn test_row(ui: &mut egui::Ui, slot: &TestSlot, label: &str, run: impl FnOnce() -> anyhow::Result<String> + Send + 'static) {
    let p = palette(ui.ctx());
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let busy = matches!(&*slot.lock(), Some(Err(e)) if e == "…");
        if ui.add_enabled(!busy, egui::Button::new(RichText::new(label).color(p.text))).clicked() {
            *slot.lock() = Some(Err("…".into()));
            let slot = slot.clone();
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let r = run().map_err(|e| format!("{e:#}"));
                *slot.lock() = Some(r);
                ctx.request_repaint();
            });
        }
        match &*slot.lock() {
            Some(Err(e)) if e == "…" => {
                ui.spinner();
                ui.label(RichText::new("testando…").color(p.text_muted));
            }
            Some(Ok(msg)) => {
                ui.label(icon_text(icon::CHECK, 13.0, p.success));
                ui.add(egui::Label::new(RichText::new(msg).color(p.success).size(13.0)).wrap());
            }
            Some(Err(e)) => {
                ui.label(icon_text(icon::WARNING, 13.0, p.danger));
                ui.add(egui::Label::new(RichText::new(e).color(p.danger).size(13.0)).wrap());
            }
            None => {}
        }
    });
}

/// Cor de cada pessoa na transcrição da reunião (o usuário fica com a cor de destaque).
fn speaker_color(p: &Palette, index: usize, me: bool) -> Color32 {
    let colors = [p.success, p.warning, Color32::from_rgb(0x38, 0xBD, 0xF8), Color32::from_rgb(0xF4, 0x72, 0xB6), Color32::from_rgb(0xFB, 0x92, 0x3C)];
    if me { p.accent } else { colors[index % colors.len()] }
}

fn format_size(mb: u64) -> String {
    if mb >= 1024 { format!("{:.1} GB", mb as f64 / 1024.0).replace('.', ",") } else { format!("{mb} MB") }
}

/// Carrega em segundo plano os modelos locais em uso (para o 1º ditado não esperar).
pub fn preload_local(s: Settings, ctx: egui::Context, force: bool) {
    if !force && !s.preload_local {
        return;
    }
    let lm = crate::local::manager();
    if s.asr_provider == AsrProvider::Local && lm.model_installed(s.local_whisper()) {
        let (m, cpu, c) = (s.local_whisper(), s.whisper_force_cpu, ctx.clone());
        std::thread::spawn(move || {
            if let Err(e) = lm.ensure_whisper(m, cpu) {
                log::error!("pré-carregar whisper: {e:#}");
            }
            c.request_repaint();
        });
    }
    if s.llm_provider == LlmProvider::Local && lm.model_installed(s.local_llm()) {
        let (m, c) = (s.local_llm(), ctx.clone());
        std::thread::spawn(move || {
            if let Err(e) = lm.ensure_llama(m) {
                log::error!("pré-carregar llama: {e:#}");
            }
            c.request_repaint();
        });
    }
    ctx.request_repaint();
}

fn fmt_num(n: i64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

fn fmt_minutes(m: f64) -> String {
    if m >= 60.0 { format!("{:.1} h", m / 60.0) } else { format!("{:.0} min", m) }
}

#[cfg(test)]
mod screenshots {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use parking_lot::RwLock;

    /// Ícone do pacote Linux, desenhado pelo mesmo código do ícone da janela:
    /// `cargo test flatpak_icon -- --ignored`.
    #[test]
    #[ignore = "gera o ícone do Flatpak"]
    fn flatpak_icon() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging/flatpak/io.github.ciclony.Wisper.png");
        image::RgbaImage::from_raw(256, 256, crate::gfx::app_icon(256)).unwrap().save(path).unwrap();
    }

    /// O app numa janela fora da tela (sem abrir janela nem mexer em teclado e mouse).
    fn harness(settings: Settings, page: Page, height: f32) -> egui_kittest::Harness<'static, WisperApp> {
        let theme = settings.theme;
        let settings = Arc::new(RwLock::new(settings));
        crate::settings::set_global(settings.clone());
        let (cmd_tx, _cmd_rx) = crossbeam_channel::unbounded();
        let (_tray_tx, tray_rx) = crossbeam_channel::unbounded();
        let mut harness = egui_kittest::Harness::builder()
            .with_size([1080.0, height])
            // O harness força um tema próprio; usa o mesmo que o app aplicaria.
            .with_theme(if theme == ThemeChoice::Light { egui::Theme::Light } else { egui::Theme::Dark })
            .wgpu()
            .build_eframe(|cc| {
                let audio = audio::AudioService::start();
                let shared = Shared {
                    settings,
                    history: crate::history::History::open().unwrap(),
                    overlay: crate::overlay::Overlay::start(audio.level.clone(), true),
                    audio,
                    status: Default::default(),
                    repaint: cc.egui_ctx.clone(),
                    meeting: Default::default(),
                };
                let mut app = WisperApp::new(cc, shared, cmd_tx, tray_rx, None, false);
                app.page = page;
                app
            });
        harness.run_steps(6);
        harness
    }

    /// Capturas com as configurações do usuário (sem salvá-las) em `target/screenshots`,
    /// depois cliques nos interruptores com configurações temporárias.
    /// Rodar com `cargo test screenshots -- --ignored`.
    #[test]
    #[ignore = "gera capturas de tela"]
    fn settings_page() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/screenshots");
        std::fs::create_dir_all(&dir).unwrap();
        for (theme, file) in [(ThemeChoice::Light, "configuracoes-claro.png"), (ThemeChoice::Dark, "configuracoes-escuro.png")] {
            let mut settings = Settings::load();
            settings.theme = theme;
            let mut h = harness(settings, Page::Settings, 2400.0);
            h.render().expect("render").save(dir.join(file)).unwrap();
        }

        // Cliques: cada interruptor novo precisa mudar e ser salvo.
        let tmp = std::env::temp_dir().join(format!("wisper-ui-test-{}", std::process::id()));
        // SAFETY: este teste roda sozinho (ignorado por padrão) e nada mais lê a variável agora.
        unsafe { std::env::set_var("WISPER_DATA_DIR", &tmp) };
        let mut h = harness(Settings::default(), Page::Settings, 2400.0);
        let switches = [
            "Transcrever enquanto você fala",
            "Comprimir o áudio (Opus)",
            "Pular a formatação quando o texto já vem pronto",
        ];
        for name in switches {
            h.get_by_role_and_label(egui::Role::Switch, name).click();
            h.run_steps(3);
        }
        let saved = Settings::load();
        drop(h);
        unsafe { std::env::remove_var("WISPER_DATA_DIR") };
        let _ = std::fs::remove_dir_all(&tmp);
        assert!(!saved.stream_audio, "streaming não foi desligado");
        assert!(!saved.compress_audio, "compressão não foi desligada");
        assert!(!saved.skip_format_when_clean, "pular formatação não foi desligado");
    }

    /// Página "Sobre" e Dicionário, em `target/screenshots`.
    #[test]
    #[ignore = "gera capturas de tela"]
    fn about_and_suggestions() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/screenshots");
        std::fs::create_dir_all(&dir).unwrap();
        let mut settings = Settings::default();
        settings.dictionary = vec!["PickForge".into(), "Kubernetes".into(), "Lívia".into()];
        let mut h = harness(settings.clone(), Page::About, 740.0);
        h.render().expect("render").save(dir.join("sobre.png")).unwrap();
        let mut h = harness(settings, Page::Dictionary, 740.0);
        h.render().expect("render").save(dir.join("dicionario.png")).unwrap();
        // Início com as configurações do usuário (sem salvá-las).
        let mut h = harness(Settings::load(), Page::Home, 740.0);
        h.render().expect("render").save(dir.join("inicio.png")).unwrap();
        // Reunião em andamento.
        let mut h = harness(Settings::default(), Page::Meetings, 740.0);
        {
            use crate::meeting::{Line, Speaker, Who};
            let mut l = h.state_mut().shared.meeting.lock();
            l.recording = true;
            l.started = Some(chrono::Local::now() - chrono::Duration::seconds(754));
            l.speakers = vec![Speaker::named("Mariana", false), Speaker::named("Você", true), Speaker::named("Pessoa 1", false)];
            l.lines = vec![
                Line::new(2, Who::Others, Some(0), "Bom dia a todos. Vamos revisar o lançamento da versão 2."),
                Line::new(9, Who::Others, Some(2), "Eu ainda preciso fechar as notas de versão."),
                Line::new(14, Who::Me, Some(1), "Concordo com sexta-feira, eu reviso os testes até quinta."),
            ];
        }
        h.run_steps(2);
        h.render().expect("render").save(dir.join("reunioes.png")).unwrap();
        // Antes de gravar, com a IA local: opções de revisão e de modelo.
        let local = Settings { asr_provider: AsrProvider::Local, llm_provider: LlmProvider::Local, meeting_whisper_model: "large".into(), ..Settings::default() };
        let mut h = harness(local, Page::Meetings, 1100.0);
        h.render().expect("render").save(dir.join("reunioes-opcoes.png")).unwrap();
        // Busca nas reuniões salvas (as do usuário, se houver).
        h.state_mut().meeting_query = "a".into();
        h.run_steps(2);
        h.render().expect("render").save(dir.join("reunioes-busca.png")).unwrap();
    }
}
