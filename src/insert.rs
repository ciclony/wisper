//! Inserção de texto no app em foco.
//!
//! Método principal (como Typeless e Wispr Flow): salvar a área de transferência,
//! colocar o texto, simular Ctrl+V e restaurar o conteúdo original.
//! O texto inserido é marcado para não aparecer no histórico do clipboard (Win+V).
//! Alternativa: digitar caractere a caractere com SendInput (KEYEVENTF_UNICODE).

use std::time::Duration;

use anyhow::{Context as _, anyhow};
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, SendInput, VIRTUAL_KEY,
};
use windows::core::w;

use crate::hotkey::{self, vk};

const CF_UNICODETEXT: u32 = 13;
const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

struct ClipGuard;

impl ClipGuard {
    fn open() -> anyhow::Result<Self> {
        for _ in 0..20 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(ClipGuard);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Err(anyhow!("a área de transferência está ocupada por outro programa"))
    }
}

impl Drop for ClipGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// Cópia byte a byte dos formatos baseados em HGLOBAL (texto, HTML, RTF, DIB, arquivos...).
pub struct Snapshot(Vec<(u32, Vec<u8>)>);

fn is_gdi_format(f: u32) -> bool {
    // CF_BITMAP, CF_METAFILEPICT, CF_PALETTE, CF_ENHMETAFILE, formatos "display" e GDI privados.
    matches!(f, 2 | 3 | 9 | 14 | 0x80 | 0x82 | 0x83 | 0x8E) || (0x300..=0x3FF).contains(&f)
}

pub fn snapshot() -> Snapshot {
    let mut out = Vec::new();
    let Ok(_g) = ClipGuard::open() else {
        return Snapshot(out);
    };
    let mut total = 0usize;
    let mut fmt = 0u32;
    loop {
        fmt = unsafe { EnumClipboardFormats(fmt) };
        if fmt == 0 {
            break;
        }
        if is_gdi_format(fmt) {
            continue;
        }
        unsafe {
            let Ok(h) = GetClipboardData(fmt) else { continue };
            let hg = HGLOBAL(h.0);
            let size = GlobalSize(hg);
            if size == 0 || total + size > MAX_SNAPSHOT_BYTES {
                continue;
            }
            let p = GlobalLock(hg);
            if p.is_null() {
                continue;
            }
            let bytes = std::slice::from_raw_parts(p as *const u8, size).to_vec();
            let _ = GlobalUnlock(hg);
            total += size;
            out.push((fmt, bytes));
        }
    }
    Snapshot(out)
}

fn put(fmt: u32, bytes: &[u8]) -> anyhow::Result<()> {
    unsafe {
        let hg = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
        let p = GlobalLock(hg);
        if p.is_null() {
            return Err(anyhow!("GlobalLock falhou"));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
        let _ = GlobalUnlock(hg);
        SetClipboardData(fmt, Some(HANDLE(hg.0)))?;
    }
    Ok(())
}

pub fn restore(snap: &Snapshot) {
    let Ok(_g) = ClipGuard::open() else { return };
    unsafe {
        let _ = EmptyClipboard();
    }
    for (fmt, bytes) in &snap.0 {
        let _ = put(*fmt, bytes);
    }
}

/// Coloca texto na área de transferência sem registrá-lo no histórico/nuvem do Windows.
pub fn set_text(text: &str) -> anyhow::Result<()> {
    let _g = ClipGuard::open()?;
    unsafe {
        EmptyClipboard()?;
    }
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes: Vec<u8> = wide.iter().flat_map(|c| c.to_le_bytes()).collect();
    put(CF_UNICODETEXT, &bytes).context("falha ao copiar o texto")?;
    unsafe {
        let exclude = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        let history = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
        let cloud = RegisterClipboardFormatW(w!("CanUploadToCloudClipboard"));
        let _ = put(exclude, &[0]);
        let _ = put(history, &0u32.to_le_bytes());
        let _ = put(cloud, &0u32.to_le_bytes());
    }
    Ok(())
}

pub fn get_text() -> Option<String> {
    let _g = ClipGuard::open().ok()?;
    unsafe {
        let h = GetClipboardData(CF_UNICODETEXT).ok()?;
        let hg = HGLOBAL(h.0);
        let p = GlobalLock(hg) as *const u16;
        if p.is_null() {
            return None;
        }
        let mut len = 0usize;
        let max = GlobalSize(hg) / 2;
        while len < max && *p.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
        let _ = GlobalUnlock(hg);
        Some(s)
    }
}

fn key_input(vk_code: u16, flags: KEYBD_EVENT_FLAGS, scan: u16) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk_code),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn is_down(k: u32) -> bool {
    unsafe { (GetAsyncKeyState(k as i32) as u16 & 0x8000) != 0 }
}

/// Solta modificadores ainda pressionados (ex.: o usuário segurando Ctrl+Win),
/// para que o Ctrl+V simulado não vire outra combinação.
pub fn release_modifiers() {
    let mods = [vk::LCONTROL, vk::RCONTROL, vk::LSHIFT, vk::RSHIFT, vk::LALT, vk::RALT, vk::LWIN, vk::RWIN];
    let down: Vec<u32> = mods.into_iter().filter(|m| is_down(*m)).collect();
    if down.is_empty() {
        return;
    }
    // Soltar Win/Alt sozinho abriria o Menu Iniciar / a barra de menus.
    if down.iter().any(|m| matches!(*m, vk::LWIN | vk::RWIN | vk::LALT | vk::RALT)) {
        hotkey::mask_win();
    }
    for m in down {
        send(&[key_input(m as u16, KEYEVENTF_KEYUP, 0)]);
    }
}

fn chord(modifier: u32, key: u32) {
    let m = modifier as u16;
    let k = key as u16;
    send(&[
        key_input(m, KEYBD_EVENT_FLAGS(0), 0),
        key_input(k, KEYBD_EVENT_FLAGS(0), 0),
        key_input(k, KEYEVENTF_KEYUP, 0),
        key_input(m, KEYEVENTF_KEYUP, 0),
    ]);
}

pub fn paste(text: &str) -> anyhow::Result<()> {
    release_modifiers();
    let snap = snapshot();
    set_text(text)?;
    let seq = unsafe { GetClipboardSequenceNumber() };
    std::thread::sleep(Duration::from_millis(30));
    chord(vk::LCONTROL, 'V' as u32);
    // Dá tempo para o app de destino ler a área de transferência antes de restaurar.
    std::thread::sleep(Duration::from_millis(350));
    if unsafe { GetClipboardSequenceNumber() } == seq {
        restore(&snap);
    }
    Ok(())
}

pub fn type_text(text: &str) -> anyhow::Result<()> {
    release_modifiers();
    for ch in text.chars() {
        if ch == '\n' {
            // Shift+Enter: quebra linha sem "enviar" em apps de chat.
            chord(vk::LSHIFT, 0x0D);
            continue;
        }
        if ch == '\r' {
            continue;
        }
        let mut buf = [0u16; 2];
        let mut inputs = Vec::with_capacity(4);
        for unit in ch.encode_utf16(&mut buf).iter() {
            inputs.push(key_input(0, KEYEVENTF_UNICODE, *unit));
            inputs.push(key_input(0, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, *unit));
        }
        send(&inputs);
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

/// Copia a seleção atual simulando Ctrl+C (plano B quando a UI Automation não expõe seleção).
pub fn copy_selection() -> Option<String> {
    release_modifiers();
    let snap = snapshot();
    let before = unsafe { GetClipboardSequenceNumber() };
    chord(vk::LCONTROL, 'C' as u32);
    let mut text = None;
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(15));
        if unsafe { GetClipboardSequenceNumber() } != before {
            std::thread::sleep(Duration::from_millis(20));
            text = get_text();
            break;
        }
    }
    if text.is_some() {
        restore(&snap);
    }
    text.filter(|t| !t.trim().is_empty())
}
