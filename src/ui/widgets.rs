//! Componentes visuais reutilizáveis.

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, Response, RichText,
    Sense, Stroke, Ui, Vec2, WidgetText,
};

use super::theme::{Palette, palette};

pub fn icon_text(ch: char, size: f32, color: Color32) -> RichText {
    RichText::new(ch.to_string())
        .family(FontFamily::Name("icons".into()))
        .size(size)
        .color(color)
}

pub fn semibold(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).family(FontFamily::Name("semibold".into())).size(size)
}

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette(ui.ctx());
    Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.stroke))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Título de página com subtítulo.
pub fn page_header(ui: &mut Ui, title: &str, subtitle: &str) {
    let p = palette(ui.ctx());
    ui.add_space(6.0);
    ui.label(semibold(title, 26.0).color(p.text));
    if !subtitle.is_empty() {
        ui.add_space(-4.0);
        ui.label(RichText::new(subtitle).size(14.5).color(p.text_muted));
    }
    ui.add_space(12.0);
}

pub fn section_title(ui: &mut Ui, ic: char, title: &str) {
    let p = palette(ui.ctx());
    ui.horizontal(|ui| {
        ui.label(icon_text(ic, 16.0, p.accent));
        ui.label(semibold(title, 16.0).color(p.text));
    });
    ui.add_space(4.0);
}

pub fn muted(ui: &mut Ui, text: impl Into<String>) -> Response {
    let p = palette(ui.ctx());
    ui.label(RichText::new(text).color(p.text_muted).size(13.5))
}

/// Botão principal (cor de destaque).
pub fn primary_button(ui: &mut Ui, text: impl Into<String>) -> Response {
    let p = palette(ui.ctx());
    let b = egui::Button::new(semibold(text, 14.0).color(p.accent_text))
        .fill(p.accent)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 34.0));
    ui.add(b)
}

pub fn ghost_button(ui: &mut Ui, ic: Option<char>, text: &str) -> Response {
    let p = palette(ui.ctx());
    let mut job = egui::text::LayoutJob::default();
    if let Some(ic) = ic {
        job.append(
            &ic.to_string(),
            0.0,
            egui::TextFormat { font_id: FontId::new(13.0, FontFamily::Name("icons".into())), color: p.text, valign: Align::Center, ..Default::default() },
        );
        if !text.is_empty() {
            job.append("  ", 0.0, egui::TextFormat::default());
        }
    }
    job.append(
        text,
        0.0,
        egui::TextFormat { font_id: FontId::proportional(13.5), color: p.text, valign: Align::Center, ..Default::default() },
    );
    let b = egui::Button::new(WidgetText::LayoutJob(job.into()))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, p.stroke))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 30.0));
    ui.add(b)
}

pub fn icon_button(ui: &mut Ui, ic: char, tooltip: &str) -> Response {
    let p = palette(ui.ctx());
    let b = egui::Button::new(icon_text(ic, 13.0, p.text_muted))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::splat(28.0));
    ui.add(b).on_hover_text(tooltip)
}

/// Interruptor estilo iOS/Windows 11.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let p = palette(ui.ctx());
    let size = Vec2::new(40.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    // Leitores de tela: interruptor com o título da linha de configuração em que está.
    let name = ui.ctx().data(|d| d.get_temp::<String>(row_title_id())).unwrap_or_default();
    let value = *on;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, resp.enabled(), value, &name));
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let bg = if *on { p.accent } else { p.stroke };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(11), bg);
    let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
    painter.circle_filled(egui::pos2(x, rect.center().y), 8.0, Color32::WHITE);
    resp
}

fn row_title_id() -> egui::Id {
    egui::Id::unique("setting-row-title")
}

/// Linha de configuração: título + descrição à esquerda, controle à direita.
pub fn setting_row(ui: &mut Ui, title: &str, desc: &str, control: impl FnOnce(&mut Ui)) {
    let p = palette(ui.ctx());
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width((ui.available_width() - 260.0).max(200.0));
            ui.label(RichText::new(title).color(p.text).size(14.5));
            if !desc.is_empty() {
                ui.label(RichText::new(desc).color(p.text_muted).size(12.5));
            }
        });
        ui.ctx().data_mut(|d| d.insert_temp(row_title_id(), title.to_string()));
        ui.with_layout(Layout::right_to_left(Align::Center), control);
        ui.ctx().data_mut(|d| d.remove::<String>(row_title_id()));
    });
}

/// Teclas desenhadas como "keycaps".
pub fn keycaps(ui: &mut Ui, keys: &[String]) {
    let p = palette(ui.ctx());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        // Em layouts da direita para a esquerda, desenha na ordem inversa para ler "Ctrl + Win".
        let mut keys: Vec<&String> = keys.iter().collect();
        if ui.layout().prefer_right_to_left() {
            keys.reverse();
        }
        for (i, k) in keys.into_iter().enumerate() {
            if i > 0 {
                ui.label(RichText::new("+").color(p.text_muted));
            }
            Frame::new()
                .fill(p.input)
                .stroke(Stroke::new(1.0, p.stroke))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.label(semibold(k.clone(), 13.0).color(p.text));
                });
        }
    });
}

pub fn chip(ui: &mut Ui, text: &str) -> bool {
    let p = palette(ui.ctx());
    let mut remove = false;
    Frame::new()
        .fill(p.accent_soft)
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin { left: 12, right: 4, top: 2, bottom: 2 })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.label(RichText::new(text).color(p.text).size(13.5));
                let b = egui::Button::new(icon_text(super::theme::icon::CLOSE, 9.0, p.text_muted))
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::NONE)
                    .min_size(Vec2::splat(22.0));
                if ui.add(b).on_hover_text("Remover").clicked() {
                    remove = true;
                }
            });
        });
    remove
}

pub fn stat_tile(ui: &mut Ui, ic: char, value: &str, label: &str, width: f32) {
    let p = palette(ui.ctx());
    Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.stroke))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(width - 34.0);
            ui.set_min_height(46.0);
            ui.horizontal_centered(|ui| {
                Frame::new()
                    .fill(p.accent_soft)
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(9))
                    .show(ui, |ui| {
                        ui.label(icon_text(ic, 16.0, p.accent));
                    });
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(semibold(value, 22.0).color(p.text));
                    ui.add(egui::Label::new(RichText::new(label).size(12.5).color(p.text_muted)).truncate());
                });
            });
        });
}

pub fn banner(ui: &mut Ui, kind: BannerKind, text: &str) -> bool {
    let p = palette(ui.ctx());
    let (ic, color) = match kind {
        BannerKind::Info => (super::theme::icon::INFO, p.accent),
        BannerKind::Error => (super::theme::icon::WARNING, p.danger),
        BannerKind::Success => (super::theme::icon::CHECK, p.success),
    };
    let mut dismissed = false;
    Frame::new()
        .fill(color.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(icon_text(ic, 15.0, color));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(icon_text(super::theme::icon::CLOSE, 9.0, p.text_muted)).frame(false))
                        .on_hover_text("Fechar")
                        .clicked()
                    {
                        dismissed = true;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(text).color(p.text).size(13.5)).wrap());
                    });
                });
            });
        });
    dismissed
}

#[derive(Clone, Copy)]
pub enum BannerKind {
    Info,
    Error,
    Success,
}

pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, char, &str)]) -> bool {
    let p: Palette = palette(ui.ctx());
    let mut changed = false;
    Frame::new()
        .fill(p.input)
        .stroke(Stroke::new(1.0, p.stroke))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let mut options: Vec<&(T, char, &str)> = options.iter().collect();
                if ui.layout().prefer_right_to_left() {
                    options.reverse();
                }
                for (v, ic, label) in options {
                    let selected = *value == *v;
                    let color = if selected { p.accent_text } else { p.text };
                    let mut job = egui::text::LayoutJob::default();
                    job.append(
                        &ic.to_string(),
                        0.0,
                        egui::TextFormat { font_id: FontId::new(12.0, FontFamily::Name("icons".into())), color, valign: Align::Center, ..Default::default() },
                    );
                    job.append(
                        &format!("  {label}"),
                        0.0,
                        egui::TextFormat { font_id: FontId::proportional(13.5), color, valign: Align::Center, ..Default::default() },
                    );
                    let b = egui::Button::new(WidgetText::LayoutJob(job.into()))
                        .fill(if selected { p.accent } else { Color32::TRANSPARENT })
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(8))
                        .min_size(Vec2::new(0.0, 28.0));
                    if ui.add(b).clicked() && !selected {
                        *value = *v;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// Nome para leitores de tela em controles sem rótulo próprio (o texto da linha de
/// configuração fica ao lado, mas não é associado ao controle).
pub fn a11y_name(resp: &egui::Response, role: egui::Role, name: &str) {
    resp.widget_info(|| egui::WidgetInfo::labeled(role, resp.enabled(), name));
}
