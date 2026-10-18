//! "Iniciar com o Windows" via chave HKCU\...\Run.

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};
use windows::core::{HSTRING, w};

const RUN_KEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn set(enabled: bool) {
    let exe = if enabled { std::env::current_exe().ok() } else { None };
    if enabled && exe.is_none() {
        return;
    }
    set_path(exe.as_deref());
}

/// Liga apontando para `exe`, ou desliga com `None`.
pub fn set_path(exe: Option<&std::path::Path>) {
    unsafe {
        if let Some(exe) = exe {
            let value = format!("\"{}\" --minimized", exe.display());
            let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                &HSTRING::from("Wisper"),
                REG_SZ.0,
                Some(wide.as_ptr() as *const _),
                (wide.len() * 2) as u32,
            );
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, &HSTRING::from("Wisper"));
        }
    }
}
