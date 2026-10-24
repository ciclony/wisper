//! Linux: o sistema não expõe o app em foco nem o texto ao redor do cursor para apps em
//! sandbox (não há equivalente à UI Automation no Wayland). O texto selecionado vem da
//! seleção primária (`insert::copy_selection`).

use std::time::Duration;

use serde::Serialize;

#[derive(Clone, Debug, Default, Serialize)]
pub struct AppContext {
    pub app: String,
    pub title: String,
    pub selected: String,
    pub before: String,
    pub after: String,
    pub is_password: bool,
    #[serde(skip)]
    pub hwnd: isize,
}

pub fn foreground() -> AppContext {
    AppContext::default()
}

pub fn capture(_with_text: bool, _timeout: Duration) -> AppContext {
    AppContext::default()
}

/// Texto do campo em foco (para aprender correções): indisponível no Linux.
pub fn document(_timeout: Duration) -> Option<String> {
    None
}
