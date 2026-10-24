//! Tema visual: paletas clara e escura, tipografia Segoe UI e ícones Segoe Fluent
//! (no Linux, a fonte do sistema e ícones Phosphor).

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke,
    TextStyle, Theme, Visuals,
};

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub sidebar: Color32,
    pub card: Color32,
    pub card_hover: Color32,
    pub stroke: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_text: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub input: Color32,
}

pub const DARK: Palette = Palette {
    bg: Color32::from_rgb(0x0F, 0x11, 0x15),
    sidebar: Color32::from_rgb(0x14, 0x16, 0x1B),
    card: Color32::from_rgb(0x1A, 0x1D, 0x24),
    card_hover: Color32::from_rgb(0x21, 0x25, 0x2D),
    stroke: Color32::from_rgb(0x2A, 0x2F, 0x39),
    text: Color32::from_rgb(0xE8, 0xEA, 0xEE),
    text_muted: Color32::from_rgb(0x95, 0x9C, 0xA8),
    accent: Color32::from_rgb(0x8B, 0x6C, 0xFF),
    accent_soft: Color32::from_rgb(0x2A, 0x23, 0x4D),
    accent_text: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    success: Color32::from_rgb(0x34, 0xD3, 0x99),
    warning: Color32::from_rgb(0xFB, 0xBF, 0x24),
    danger: Color32::from_rgb(0xF8, 0x71, 0x71),
    input: Color32::from_rgb(0x12, 0x14, 0x19),
};

pub const LIGHT: Palette = Palette {
    bg: Color32::from_rgb(0xF6, 0xF7, 0xF9),
    sidebar: Color32::from_rgb(0xEE, 0xF0, 0xF4),
    card: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    card_hover: Color32::from_rgb(0xF7, 0xF5, 0xFF),
    stroke: Color32::from_rgb(0xE3, 0xE6, 0xEC),
    text: Color32::from_rgb(0x1B, 0x1F, 0x26),
    text_muted: Color32::from_rgb(0x67, 0x6F, 0x7C),
    accent: Color32::from_rgb(0x6D, 0x4A, 0xFF),
    accent_soft: Color32::from_rgb(0xEE, 0xEA, 0xFF),
    accent_text: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    success: Color32::from_rgb(0x05, 0x96, 0x69),
    warning: Color32::from_rgb(0xB4, 0x53, 0x09),
    danger: Color32::from_rgb(0xDC, 0x26, 0x26),
    input: Color32::from_rgb(0xFA, 0xFB, 0xFC),
};

pub fn palette(ctx: &egui::Context) -> Palette {
    if ctx.global_style().visuals.dark_mode { DARK } else { LIGHT }
}

/// Ícones Segoe Fluent (Windows 11) / MDL2 (Windows 10).
#[cfg(windows)]
pub mod icon {
    pub const HOME: char = '\u{E80F}';
    pub const HISTORY: char = '\u{E81C}';
    pub const BOOK: char = '\u{E82D}';
    pub const SNIPPET: char = '\u{E8C1}';
    pub const STYLE: char = '\u{E790}';
    pub const AI: char = '\u{E99A}';
    pub const SETTINGS: char = '\u{E713}';
    pub const MIC: char = '\u{E720}';
    pub const COPY: char = '\u{E8C8}';
    pub const DELETE: char = '\u{E74D}';
    pub const SEARCH: char = '\u{E721}';
    pub const ADD: char = '\u{E710}';
    pub const CHECK: char = '\u{E73E}';
    pub const WARNING: char = '\u{E7BA}';
    pub const INFO: char = '\u{E946}';
    pub const KEYBOARD: char = '\u{E765}';
    pub const GLOBE: char = '\u{E774}';
    pub const KEY: char = '\u{E8D7}';
    pub const SUN: char = '\u{E706}';
    pub const MOON: char = '\u{E708}';
    pub const SYSTEM: char = '\u{E7F8}';
    pub const CLOCK: char = '\u{E823}';
    pub const SPEED: char = '\u{EC4A}';
    pub const WORDS: char = '\u{E8D2}';
    pub const REFRESH: char = '\u{E72C}';
    pub const CLOSE: char = '\u{E711}';
    pub const SHIELD: char = '\u{E83D}';
    pub const LINK: char = '\u{E71B}';
    pub const BOLT: char = '\u{E945}';
    pub const PEOPLE: char = '\u{E716}';
    pub const EDIT: char = '\u{E70F}';
    pub const FORWARD: char = '\u{E72A}';
    pub const MONITOR: char = '\u{E7F4}';
    pub const DOWNLOAD: char = '\u{E896}';
}

/// Ícones Phosphor (MIT), embutidos: o Linux não tem as fontes de ícones do Windows.
#[cfg(not(windows))]
pub mod icon {
    pub const HOME: char = '\u{E2C2}';
    pub const HISTORY: char = '\u{E1A0}';
    pub const BOOK: char = '\u{E0E6}';
    pub const SNIPPET: char = '\u{E6EE}';
    pub const STYLE: char = '\u{E6C8}';
    pub const AI: char = '\u{E6A2}';
    pub const SETTINGS: char = '\u{E270}';
    pub const MIC: char = '\u{E326}';
    pub const COPY: char = '\u{E1CA}';
    pub const DELETE: char = '\u{E4A6}';
    pub const SEARCH: char = '\u{E30C}';
    pub const ADD: char = '\u{E3D4}';
    pub const CHECK: char = '\u{E182}';
    pub const WARNING: char = '\u{E4E0}';
    pub const INFO: char = '\u{E2CE}';
    pub const KEYBOARD: char = '\u{E2D8}';
    pub const GLOBE: char = '\u{E288}';
    pub const KEY: char = '\u{E2D6}';
    pub const SUN: char = '\u{E472}';
    pub const MOON: char = '\u{E330}';
    pub const SYSTEM: char = '\u{E32E}';
    pub const CLOCK: char = '\u{E19A}';
    pub const SPEED: char = '\u{E628}';
    pub const WORDS: char = '\u{E484}';
    pub const REFRESH: char = '\u{E094}';
    pub const CLOSE: char = '\u{E4F6}';
    pub const SHIELD: char = '\u{E40C}';
    pub const LINK: char = '\u{E2E2}';
    pub const BOLT: char = '\u{E2DE}';
    pub const PEOPLE: char = '\u{E4D6}';
    pub const EDIT: char = '\u{E3B4}';
    pub const FORWARD: char = '\u{E06C}';
    pub const MONITOR: char = '\u{E32E}';
    pub const DOWNLOAD: char = '\u{E20C}';
}

fn load(path: &str) -> Option<Vec<u8>> {
    std::fs::read(path).ok()
}

/// Arquivos de fonte: texto normal, seminegrito, ícones e símbolos (os que existirem).
#[cfg(windows)]
fn font_files() -> [Option<Vec<u8>>; 4] {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let f = |name: &str| load(&format!("{windir}\\Fonts\\{name}"));
    [
        f("segoeui.ttf"),
        f("seguisb.ttf").or_else(|| f("segoeuib.ttf")),
        f("SegoeIcons.ttf").or_else(|| f("segmdl2.ttf")),
        f("seguisym.ttf"),
    ]
}

/// No Linux: a fonte de interface do sistema (fontconfig) e os ícones embutidos.
#[cfg(not(windows))]
fn font_files() -> [Option<Vec<u8>>; 4] {
    let find = |pattern: &str| {
        let out = std::process::Command::new("fc-match").args(["-f", "%{file}", pattern]).output().ok()?;
        load(String::from_utf8_lossy(&out.stdout).trim())
    };
    [
        find("sans-serif:weight=regular"),
        find("sans-serif:weight=semibold"),
        Some(include_bytes!("../../assets/fonts/Phosphor.ttf").to_vec()),
        // Setas e símbolos (→, ●) que nem toda fonte de interface tem.
        find("sans-serif:charset=2192 25cf"),
    ]
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let [regular, semibold, icons, symbols] = font_files();

    if let Some(bytes) = regular {
        fonts.font_data.insert("segoe".into(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe".into());
    }
    let mut sb_family = Vec::new();
    if let Some(bytes) = semibold {
        fonts.font_data.insert("segoe-sb".into(), Arc::new(FontData::from_owned(bytes)));
        sb_family.push("segoe-sb".to_string());
    }
    sb_family.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(FontFamily::Name("semibold".into()), sb_family);

    let mut icon_family = Vec::new();
    if let Some(bytes) = icons {
        fonts.font_data.insert("icons".into(), Arc::new(FontData::from_owned(bytes)));
        icon_family.push("icons".to_string());
    }
    icon_family.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(FontFamily::Name("icons".into()), icon_family);

    // Emojis/símbolos coloridos como último recurso.
    if let Some(bytes) = symbols {
        fonts.font_data.insert("symbols".into(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Proportional).or_default().push("symbols".into());
    }
    ctx.set_fonts(fonts);
}

fn visuals(p: &Palette, dark: bool) -> Visuals {
    let mut v = if dark { Visuals::dark() } else { Visuals::light() };
    let r = CornerRadius::same(8);
    v.panel_fill = p.bg;
    v.window_fill = p.card;
    v.window_stroke = Stroke::new(1.0, p.stroke);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.window_shadow = Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(if dark { 110 } else { 40 }) };
    v.popup_shadow = Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(if dark { 100 } else { 30 }) };
    v.extreme_bg_color = p.input;
    v.text_edit_bg_color = Some(p.input);
    v.faint_bg_color = p.card_hover;
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = p.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.danger;
    v.override_text_color = None;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.card;
    w.noninteractive.weak_bg_fill = p.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.stroke);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.noninteractive.corner_radius = r;

    w.inactive.bg_fill = p.card_hover;
    w.inactive.weak_bg_fill = p.card_hover;
    w.inactive.bg_stroke = Stroke::new(1.0, p.stroke);
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.inactive.corner_radius = r;

    w.hovered.bg_fill = p.accent_soft;
    w.hovered.weak_bg_fill = p.accent_soft;
    w.hovered.bg_stroke = Stroke::new(1.0, p.accent.gamma_multiply(0.6));
    w.hovered.fg_stroke = Stroke::new(1.5, p.text);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = p.accent;
    w.active.weak_bg_fill = p.accent;
    w.active.bg_stroke = Stroke::new(1.0, p.accent);
    w.active.fg_stroke = Stroke::new(1.5, p.accent_text);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;

    w.open = w.hovered;
    v
}

pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_visuals_of(Theme::Dark, visuals(&DARK, true));
    ctx.set_visuals_of(Theme::Light, visuals(&LIGHT, false));
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(10.0, 10.0);
        style.spacing.button_padding = egui::vec2(14.0, 7.0);
        style.spacing.interact_size.y = 32.0;
        style.spacing.window_margin = Margin::same(16);
        style.spacing.menu_margin = Margin::same(8);
        style.spacing.combo_width = 220.0;
        style.spacing.text_edit_width = 320.0;
        style.text_styles = [
            (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.5, FontFamily::Monospace)),
            (TextStyle::Heading, FontId::new(24.0, FontFamily::Name("semibold".into()))),
        ]
        .into();
    });
}
