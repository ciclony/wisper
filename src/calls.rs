//! Detecta uma chamada em andamento: um app de reunião usando o microfone, segundo o
//! registro de privacidade do Windows (o mesmo que mostra o ícone do microfone na bandeja).

use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_QWORD, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, IsWindowVisible};
use windows::core::{BOOL, HSTRING, PWSTR};

use crate::engine::Shared;

const STORE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

/// Apps de reunião (trecho do nome do app no registro → nome mostrado).
const APPS: &[(&str, &str)] = &[
    ("msteams", "Teams"),
    ("ms-teams", "Teams"),
    ("teams.exe", "Teams"),
    ("zoom", "Zoom"),
    ("webex", "Webex"),
    ("ciscocollabhost", "Webex"),
    ("atmgr", "Webex"),
    ("slack", "Slack"),
    ("skype", "Skype"),
    ("gotomeeting", "GoTo"),
];
const BROWSERS: &[&str] = &["chrome", "msedge", "firefox", "brave", "opera", "vivaldi", "arc.exe"];
/// Títulos de janela de reuniões no navegador.
const WEB: &[(&str, &str)] = &[
    ("meet - ", "Google Meet"),
    ("google meet", "Google Meet"),
    ("microsoft teams", "Teams"),
    ("zoom", "Zoom"),
    ("jitsi", "Jitsi"),
    ("whereby", "Whereby"),
    ("webex", "Webex"),
];

/// Avisa (sem abrir nada nem roubar o foco) quando uma chamada começa ou termina.
pub fn watch(shared: Shared) {
    std::thread::Builder::new()
        .name("calls".into())
        .spawn(move || {
            let mut last: Option<&str> = None;
            loop {
                std::thread::sleep(Duration::from_secs(3));
                let s = shared.settings.read().clone();
                if !s.meeting_detect {
                    last = None;
                    continue;
                }
                let now = active_call();
                let keys = s.hotkey_meeting.iter().map(|k| crate::hotkey::key_name(*k)).collect::<Vec<_>>().join("+");
                let recording = shared.meeting.lock().recording;
                match (last, now) {
                    (None, Some(app)) if !recording => shared.overlay.notice(&format!("Chamada no {app} · {keys} grava")),
                    (Some(app), None) if recording => shared.overlay.notice(&format!("Fim da chamada no {app} · {keys} para")),
                    _ => {}
                }
                last = now;
            }
        })
        .expect("thread de chamadas");
}

/// O app de reunião usando o microfone agora, se houver.
pub fn active_call() -> Option<&'static str> {
    // O próprio Wisper (ditado ou reunião) não conta.
    let in_use: Vec<String> = apps_using_mic().into_iter().filter(|n| !n.contains("wisper")).collect();
    if let Some(app) = in_use.iter().find_map(|a| APPS.iter().find(|(k, _)| a.contains(k)).map(|(_, n)| *n)) {
        return Some(app);
    }
    if in_use.iter().any(|a| BROWSERS.iter().any(|b| a.contains(b))) {
        return window_titles().iter().find_map(|t| WEB.iter().find(|(k, _)| t.contains(k)).map(|(_, n)| *n));
    }
    None
}

/// Nomes (em minúsculas) dos apps com o microfone aberto: chaves do registro com início de
/// uso e sem fim. Apps comuns ficam em `NonPackaged`, com o caminho do .exe ("C:#...#zoom.exe").
fn apps_using_mic() -> Vec<String> {
    let mut out = Vec::new();
    for path in [STORE.to_string(), format!(r"{STORE}\NonPackaged")] {
        for name in subkeys(&path) {
            let key = format!(r"{path}\{name}");
            if qword(&key, "LastUsedTimeStart").unwrap_or(0) != 0 && qword(&key, "LastUsedTimeStop") == Some(0) {
                out.push(name.to_lowercase());
            }
        }
    }
    out
}

fn subkeys(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, KEY_READ, &mut key).is_err() {
            return out;
        }
        let mut buf = [0u16; 512];
        for i in 0.. {
            let mut len = buf.len() as u32;
            if RegEnumKeyExW(key, i, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        let _ = RegCloseKey(key);
    }
    out
}

fn qword(path: &str, value: &str) -> Option<u64> {
    let mut v = 0u64;
    let mut size = 8u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            &HSTRING::from(value),
            RRF_RT_REG_QWORD,
            None,
            Some(&mut v as *mut u64 as *mut _),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    Some(v)
}

/// Títulos (em minúsculas) das janelas visíveis.
fn window_titles() -> Vec<String> {
    unsafe extern "system" fn each(hwnd: HWND, out: LPARAM) -> BOOL {
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                let mut buf = [0u16; 256];
                let n = GetWindowTextW(hwnd, &mut buf);
                if n > 0 {
                    (*(out.0 as *mut Vec<String>)).push(String::from_utf16_lossy(&buf[..n as usize]).to_lowercase());
                }
            }
        }
        true.into()
    }
    let mut out: Vec<String> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

#[cfg(test)]
mod tests {
    /// Mostra os apps com o microfone aberto agora: `cargo test calls_now -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn calls_now() {
        println!("apps que já usaram o microfone: {}", super::subkeys(&format!(r"{}\NonPackaged", super::STORE)).len());
        let (_mic, _) = crate::audio::open_capture(false, None).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
        let me = super::apps_using_mic();
        println!("com o microfone aberto por este teste: {me:?}");
        assert!(me.iter().any(|n| n.contains("wisper")));
        drop(_mic);
        println!("microfone em uso por: {:?}", super::apps_using_mic());
        println!("chamada: {:?}", super::active_call());
    }
}
