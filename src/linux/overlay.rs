//! Linux: em vez da barra flutuante do Windows, o estado do ditado aparece no ícone da
//! bandeja e os avisos viram notificações do sistema. Uma janela flutuante no Wayland
//! não pode ficar sempre no topo nem escolher a posição, e poderia roubar o foco do app
//! onde o texto vai ser inserido.

use std::sync::Arc;

use parking_lot::Mutex;

use crate::audio::Level;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Hidden,
    Recording { locked: bool, command: bool },
    Processing,
    Success,
    Error,
    /// Aviso curto (ex.: palavra aprendida).
    Notice,
}

#[derive(Clone)]
pub struct Overlay {
    phase: Arc<Mutex<Phase>>,
}

impl Overlay {
    pub fn start(_level: Level, _dark: bool) -> Self {
        Self { phase: Arc::new(Mutex::new(Phase::Hidden)) }
    }

    pub fn set(&self, phase: Phase) {
        let mut p = self.phase.lock();
        if *p != phase {
            *p = phase;
            crate::linux::tray::set_phase(phase);
        }
    }

    pub fn set_preview(&self, _text: &str) {}

    /// Aviso rápido, sem atrapalhar uma gravação ou processamento em andamento.
    pub fn notice(&self, text: &str) {
        if !matches!(*self.phase.lock(), Phase::Recording { .. } | Phase::Processing) {
            crate::linux::notify(text);
        }
    }

    pub fn set_dark(&self, _dark: bool) {}
}

/// Chamado quando outra instância do app pede para mostrar a janela.
pub static SHOW_REQUEST: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();
pub static QUIT_REQUEST: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();
