//! Atalho global via hook de teclado de baixo nível (WH_KEYBOARD_LL),
//! executado numa thread dedicada com o próprio loop de mensagens.
//!
//! Suporta combinações só de modificadores (ex.: Ctrl+Win, Alt Direito),
//! que `RegisterHotKey` não consegue registrar.
//!
//! No Linux os atalhos vêm do portal GlobalShortcuts (`linux/shortcuts.rs`); os códigos de
//! tecla do Windows continuam sendo o formato salvo nas configurações.

#[cfg(windows)]
use std::cell::RefCell;
#[cfg(windows)]
use std::sync::OnceLock;

#[cfg(windows)]
use crossbeam_channel::Sender;
#[cfg(windows)]
use parking_lot::Mutex;
#[cfg(windows)]
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG,
    SetWindowsHookExW, TranslateMessage, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};

/// Códigos de tecla. Modificadores "genéricos" casam com o lado esquerdo ou direito.
pub mod vk {
    pub const SHIFT: u32 = 0x10;
    pub const CONTROL: u32 = 0x11;
    pub const ALT: u32 = 0x12;
    pub const WIN: u32 = 0x5B; // genérico: casa com LWIN e RWIN
    pub const SPACE: u32 = 0x20;
    pub const ESCAPE: u32 = 0x1B;
    pub const LSHIFT: u32 = 0xA0;
    pub const RSHIFT: u32 = 0xA1;
    pub const LCONTROL: u32 = 0xA2;
    pub const RCONTROL: u32 = 0xA3;
    pub const LALT: u32 = 0xA4;
    pub const RALT: u32 = 0xA5;
    pub const LWIN: u32 = 0x5B;
    pub const RWIN: u32 = 0x5C;
    /// Tecla não atribuída, usada para "mascarar" o Win e evitar abrir o Menu Iniciar.
    pub const MASK: u32 = 0xE8;
}

#[derive(Debug, Clone)]
pub enum HotkeyEvent {
    DictateDown,
    DictateUp,
    CommandDown,
    CommandUp,
    /// Atalho de reunião: inicia ou para a gravação.
    Meeting,
    /// Espaço pressionado enquanto o atalho de ditado está seguro → modo mãos-livres.
    Lock,
    /// Esc durante a gravação.
    Cancel,
    /// Outra tecla foi pressionada junto com o atalho (provável atalho do sistema).
    Interrupted,
    /// Resultado do modo "gravar atalho".
    Captured(Vec<u32>),
}

#[cfg(windows)]
struct Shared {
    tx: Sender<HotkeyEvent>,
    cfg: Mutex<Config>,
}

#[cfg(windows)]
#[derive(Default, Clone)]
struct Config {
    dictate: Vec<u32>,
    command: Vec<u32>,
    meeting: Vec<u32>,
    recording: bool,
    capturing: bool,
    enabled: bool,
}

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq)]
enum Active {
    Dictate,
    Command,
}

#[cfg(windows)]
#[derive(Default)]
struct Local {
    pressed: Vec<u32>,
    active: Option<Active>,
    win_used: bool,
    space_swallowed: bool,
    capture: Vec<u32>,
}

#[cfg(windows)]
static SHARED: OnceLock<Shared> = OnceLock::new();
#[cfg(windows)]
const TEST_MARKER: usize = 0x5749_5350;
#[cfg(windows)]
thread_local! {
    static LOCAL: RefCell<Local> = RefCell::new(Local::default());
}

#[cfg(windows)]
pub fn start(tx: Sender<HotkeyEvent>, dictate: Vec<u32>, command: Vec<u32>, meeting: Vec<u32>) {
    let _ = SHARED.set(Shared {
        tx,
        cfg: Mutex::new(Config { dictate, command, meeting, enabled: true, ..Default::default() }),
    });
    std::thread::Builder::new()
        .name("hotkey-hook".into())
        .spawn(|| unsafe {
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0);
            if hook.is_err() {
                log::error!("Falha ao instalar o hook de teclado: {hook:?}");
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .expect("thread do hook");
}

#[cfg(windows)]
pub fn set_hotkeys(dictate: Vec<u32>, command: Vec<u32>, meeting: Vec<u32>) {
    if let Some(s) = SHARED.get() {
        let mut c = s.cfg.lock();
        c.dictate = dictate;
        c.command = command;
        c.meeting = meeting;
    }
}

#[cfg(windows)]
pub fn set_recording(recording: bool) {
    if let Some(s) = SHARED.get() {
        s.cfg.lock().recording = recording;
    }
}

#[cfg(windows)]
/// Próxima combinação pressionada será devolvida como `HotkeyEvent::Captured`.
pub fn begin_capture() {
    if let Some(s) = SHARED.get() {
        s.cfg.lock().capturing = true;
    }
}

#[cfg(windows)]
pub fn cancel_capture() {
    if let Some(s) = SHARED.get() {
        s.cfg.lock().capturing = false;
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn key_matches(combo_key: u32, pressed: u32) -> bool {
    match combo_key {
        vk::CONTROL => matches!(pressed, vk::LCONTROL | vk::RCONTROL | vk::CONTROL),
        vk::SHIFT => matches!(pressed, vk::LSHIFT | vk::RSHIFT | vk::SHIFT),
        vk::ALT => matches!(pressed, vk::LALT | vk::RALT | vk::ALT),
        vk::WIN => matches!(pressed, vk::LWIN | vk::RWIN),
        other => other == pressed,
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn combo_matches(combo: &[u32], pressed: &[u32]) -> bool {
    !combo.is_empty()
        && pressed.len() == combo.len()
        && combo.iter().all(|c| pressed.iter().any(|p| key_matches(*c, *p)))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn in_combo(combo: &[u32], key: u32) -> bool {
    combo.iter().any(|c| key_matches(*c, key))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn is_win(key: u32) -> bool {
    key == vk::LWIN || key == vk::RWIN
}

#[cfg_attr(not(windows), allow(dead_code))]
/// Normaliza teclas capturadas: Ctrl/Shift/Win viram genéricas; Alt mantém o lado
/// (Alt Direito sozinho é um atalho popular).
fn normalize(keys: &[u32]) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for &k in keys {
        let n = match k {
            vk::LCONTROL | vk::RCONTROL => vk::CONTROL,
            vk::LSHIFT | vk::RSHIFT => vk::SHIFT,
            vk::RWIN => vk::WIN,
            vk::LALT if keys.len() > 1 => vk::ALT,
            other => other,
        };
        if !out.contains(&n) {
            out.push(n);
        }
    }
    // Modificadores primeiro, na ordem Ctrl, Shift, Alt, Win.
    let rank = |k: &u32| match *k {
        vk::CONTROL => 0,
        vk::SHIFT => 1,
        vk::ALT | vk::LALT | vk::RALT => 2,
        vk::WIN => 3,
        _ => 4,
    };
    out.sort_by_key(rank);
    out
}

#[cfg(windows)]
pub fn send_key(vk_code: u32, up: bool) {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk_code as u16),
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(windows)]
pub fn mask_win() {
    send_key(vk::MASK, false);
    send_key(vk::MASK, true);
}

#[cfg(windows)]
unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let next = || unsafe { CallNextHookEx(None, code, wparam, lparam) };
    if code < 0 {
        return next();
    }
    let Some(shared) = SHARED.get() else {
        return next();
    };
    let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
    // Ignora teclas sintéticas (inclusive as nossas). Em debug, aceita as marcadas pelos
    // scripts de teste (tools/simkeys.ps1) para exercitar o hook de ponta a ponta.
    if (kb.flags.0 & LLKHF_INJECTED.0) != 0 && !(cfg!(debug_assertions) && kb.dwExtraInfo == TEST_MARKER) {
        return next();
    }
    let key = kb.vkCode;
    // AltGr em teclados ABNT2 gera um Ctrl esquerdo "fantasma" com scancode 0x21D.
    if key == vk::LCONTROL && kb.scanCode == 0x21D {
        return next();
    }
    let down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
    let cfg = shared.cfg.lock().clone();

    let swallow = LOCAL.with(|l| {
        let mut l = l.borrow_mut();
        let repeat = down && l.pressed.contains(&key);
        if down {
            if !repeat {
                l.pressed.push(key);
            }
        } else {
            l.pressed.retain(|k| *k != key);
        }

        // Modo "gravar atalho".
        if cfg.capturing {
            if down && !repeat && l.pressed.len() == 1 {
                // Primeira tecla de uma nova combinação: descarta restos de capturas anteriores.
                l.capture.clear();
            }
            if down && key == vk::ESCAPE && l.capture.is_empty() {
                // Esc sozinho cancela a captura.
                shared.cfg.lock().capturing = false;
                let _ = shared.tx.send(HotkeyEvent::Captured(Vec::new()));
                return true;
            }
            if down && !l.capture.contains(&key) {
                l.capture.push(key);
            }
            if !down && l.pressed.is_empty() && !l.capture.is_empty() {
                let combo = normalize(&l.capture);
                l.capture.clear();
                shared.cfg.lock().capturing = false;
                let _ = shared.tx.send(HotkeyEvent::Captured(combo));
                if is_win(key) {
                    mask_win();
                }
            }
            return true;
        }

        if !cfg.enabled {
            return false;
        }

        let mut swallow = false;
        if down && !repeat {
            if key == vk::ESCAPE && cfg.recording {
                let _ = shared.tx.send(HotkeyEvent::Cancel);
                swallow = true;
            } else if combo_matches(&cfg.meeting, &l.pressed) {
                // Ctrl+Win virou Ctrl+Win+M: o motor descarta o ditado que começou.
                l.active = None;
                l.win_used |= cfg.meeting.contains(&vk::WIN);
                let _ = shared.tx.send(HotkeyEvent::Meeting);
                swallow = true;
            } else if combo_matches(&cfg.command, &l.pressed) {
                l.active = Some(Active::Command);
                l.win_used |= cfg.command.contains(&vk::WIN);
                let _ = shared.tx.send(HotkeyEvent::CommandDown);
            } else if l.active.is_none() && combo_matches(&cfg.dictate, &l.pressed) {
                l.active = Some(Active::Dictate);
                l.win_used |= cfg.dictate.contains(&vk::WIN);
                let _ = shared.tx.send(HotkeyEvent::DictateDown);
            } else if l.active == Some(Active::Dictate) && key == vk::SPACE {
                let _ = shared.tx.send(HotkeyEvent::Lock);
                l.space_swallowed = true;
                swallow = true;
            } else if l.active.is_some() {
                let combo = if l.active == Some(Active::Command) { &cfg.command } else { &cfg.dictate };
                if !in_combo(combo, key) && !in_combo(&cfg.command, key) {
                    let _ = shared.tx.send(HotkeyEvent::Interrupted);
                }
            }
        } else if down && repeat && key == vk::SPACE && l.space_swallowed {
            swallow = true;
        }

        if !down {
            if let Some(active) = l.active {
                let combo = if active == Active::Command { &cfg.command } else { &cfg.dictate };
                if in_combo(combo, key) {
                    l.active = None;
                    let _ = shared.tx.send(match active {
                        Active::Dictate => HotkeyEvent::DictateUp,
                        Active::Command => HotkeyEvent::CommandUp,
                    });
                }
            }
            if key == vk::SPACE && l.space_swallowed {
                l.space_swallowed = false;
                swallow = true;
            }
            if is_win(key) && l.win_used {
                // Impede que soltar o Win abra o Menu Iniciar.
                mask_win();
                if !l.pressed.iter().any(|k| is_win(*k)) {
                    l.win_used = false;
                }
            }
        }
        swallow
    });

    if swallow { LRESULT(1) } else { next() }
}

#[cfg(target_os = "linux")]
#[path = "linux/shortcuts.rs"]
mod portal;
#[cfg(target_os = "linux")]
pub use portal::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_modifiers_match_either_side() {
        let combo = [vk::CONTROL, vk::WIN];
        assert!(combo_matches(&combo, &[vk::LCONTROL, vk::LWIN]));
        assert!(combo_matches(&combo, &[vk::RWIN, vk::RCONTROL]));
        assert!(!combo_matches(&combo, &[vk::LCONTROL]));
        assert!(!combo_matches(&combo, &[vk::LCONTROL, vk::LWIN, vk::LSHIFT]));
    }

    #[test]
    fn right_alt_is_specific() {
        assert!(combo_matches(&[vk::RALT], &[vk::RALT]));
        assert!(!combo_matches(&[vk::RALT], &[vk::LALT]));
    }

    #[test]
    fn combo_validation() {
        assert!(is_valid_combo(&[vk::CONTROL, vk::WIN]));
        assert!(is_valid_combo(&[vk::RALT]));
        assert!(is_valid_combo(&[0x77])); // F8
        assert!(!is_valid_combo(&[0x41])); // A
        assert!(!is_valid_combo(&[vk::SPACE]));
        assert!(!is_valid_combo(&[0x41, 0x42]));
        assert!(is_valid_combo(&[vk::CONTROL, vk::SHIFT, vk::SPACE]));
    }

    #[test]
    fn normalize_capture() {
        assert_eq!(normalize(&[vk::LWIN, vk::LCONTROL]), vec![vk::CONTROL, vk::WIN]);
        assert_eq!(normalize(&[vk::RALT]), vec![vk::RALT]);
        assert_eq!(normalize(&[vk::LSHIFT, vk::LALT, 0x20]), vec![vk::SHIFT, vk::ALT, 0x20]);
    }
}

/// Mesmas teclas, em qualquer ordem.
pub fn same_combo(a: &[u32], b: &[u32]) -> bool {
    let (mut x, mut y) = (a.to_vec(), b.to_vec());
    x.sort_unstable();
    y.sort_unstable();
    x == y
}

/// Uma combinação válida não pode ser uma tecla comum sozinha (bloquearia a digitação).
pub fn is_valid_combo(keys: &[u32]) -> bool {
    let is_modifier = |k: u32| {
        matches!(
            k,
            vk::CONTROL | vk::SHIFT | vk::ALT | vk::WIN | vk::LCONTROL | vk::RCONTROL | vk::LSHIFT | vk::RSHIFT
                | vk::LALT | vk::RALT | vk::RWIN
        )
    };
    let is_free_single = |k: u32| matches!(k, 0x70..=0x87 | vk::RALT | vk::RCONTROL | 0x13 | 0x91);
    match keys {
        [] => false,
        [k] => is_free_single(*k),
        many => many.iter().any(|k| is_modifier(*k)),
    }
}

pub fn key_name(k: u32) -> String {
    match k {
        vk::CONTROL => "Ctrl".into(),
        vk::SHIFT => "Shift".into(),
        vk::ALT => "Alt".into(),
        vk::WIN => (if cfg!(windows) { "Win" } else { "Super" }).into(),
        vk::LCONTROL => "Ctrl Esq.".into(),
        vk::RCONTROL => "Ctrl Dir.".into(),
        vk::LSHIFT => "Shift Esq.".into(),
        vk::RSHIFT => "Shift Dir.".into(),
        vk::LALT => "Alt Esq.".into(),
        vk::RALT => "Alt Dir.".into(),
        vk::RWIN => (if cfg!(windows) { "Win" } else { "Super" }).into(),
        vk::SPACE => "Espaço".into(),
        vk::ESCAPE => "Esc".into(),
        0x70..=0x87 => format!("F{}", k - 0x6F),
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(k).map(String::from).unwrap_or_default(),
        0x14 => "Caps Lock".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x08 => "Backspace".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0x21 => "Page Up".into(),
        0x22 => "Page Down".into(),
        0x13 => "Pause".into(),
        0x91 => "Scroll Lock".into(),
        0xC0 => "'".into(),
        _ => format!("0x{k:02X}"),
    }
}
