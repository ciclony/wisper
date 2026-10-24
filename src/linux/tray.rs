//! Ícone na bandeja (StatusNotifierItem: KDE, e GNOME com a extensão AppIndicator, padrão
//! no Ubuntu). Também mostra o estado do ditado, já que no Linux não há barra flutuante.

use std::sync::OnceLock;

use crossbeam_channel::Sender;
use eframe::egui;
use ksni::menu::StandardItem;
use ksni::{Icon, MenuItem, ToolTip, Tray, TrayMethods};

use crate::overlay::Phase;
use crate::ui::app::TrayMsg;

struct WisperTray {
    tx: Sender<TrayMsg>,
    ctx: egui::Context,
    phase: Phase,
}

impl WisperTray {
    fn send(&self, msg: TrayMsg) {
        let _ = self.tx.send(msg);
        self.ctx.request_repaint();
    }
}

impl Tray for WisperTray {
    fn id(&self) -> String {
        "wisper".into()
    }

    fn title(&self) -> String {
        "Wisper".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let mut rgba = crate::gfx::app_icon(32);
        // Gravando: bolinha vermelha no canto; processando: amarela.
        let dot = match self.phase {
            Phase::Recording { .. } => Some([0xEF, 0x44, 0x44]),
            Phase::Processing => Some([0xFB, 0xBF, 0x24]),
            _ => None,
        };
        if let Some(c) = dot {
            for y in 0..32 {
                for x in 0..32 {
                    let (dx, dy) = (x as f32 - 25.5, y as f32 - 25.5);
                    if dx * dx + dy * dy <= 36.0 {
                        rgba[(y * 32 + x) * 4..][..4].copy_from_slice(&[c[0], c[1], c[2], 0xFF]);
                    }
                }
            }
        }
        // O protocolo usa ARGB em ordem de rede.
        let data = rgba.chunks_exact(4).flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
        vec![Icon { width: 32, height: 32, data }]
    }

    fn tool_tip(&self) -> ToolTip {
        let state = match self.phase {
            Phase::Recording { .. } => "Gravando…",
            Phase::Processing => "Processando…",
            _ => "Pronto para ditar",
        };
        ToolTip { title: "Wisper".into(), description: state.into(), ..Default::default() }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayMsg::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let item = |label: &str, msg: fn() -> TrayMsg| -> MenuItem<Self> {
            StandardItem { label: label.into(), activate: Box::new(move |t: &mut Self| t.send(msg())), ..Default::default() }.into()
        };
        vec![
            item("Abrir o Wisper", || TrayMsg::Show),
            item("Reprocessar última gravação", || TrayMsg::Retry),
            MenuItem::Separator,
            item("Sair", || TrayMsg::Quit),
        ]
    }
}

static HANDLE: OnceLock<ksni::Handle<WisperTray>> = OnceLock::new();

pub fn start(tx: Sender<TrayMsg>, ctx: egui::Context) -> Option<Box<dyn std::any::Any>> {
    let tray = WisperTray { tx, ctx, phase: Phase::Hidden };
    // No Flatpak não dá para registrar o nome D-Bus próprio do ícone.
    let sandboxed = std::path::Path::new("/.flatpak-info").exists();
    match super::rt().block_on(tray.disable_dbus_name(sandboxed).spawn()) {
        Ok(handle) => {
            let _ = HANDLE.set(handle);
        }
        Err(e) => log::warn!("bandeja indisponível: {e}"),
    }
    None
}

/// Atualiza o ícone com o estado do ditado.
pub fn set_phase(phase: Phase) {
    if let Some(h) = HANDLE.get() {
        let h = h.clone();
        super::rt().spawn(async move {
            h.update(|t| t.phase = phase).await;
        });
    }
}
