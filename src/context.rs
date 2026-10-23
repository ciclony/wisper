//! Contexto do app em foco: executável, título da janela e (via UI Automation)
//! texto selecionado e texto ao redor do cursor. Campos de senha são ignorados.

use std::time::Duration;

use serde::Serialize;
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, IUIAutomationValuePattern,
    TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start, UIA_TextPatternId,
    UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
};
use windows::core::PWSTR;

const MAX_BEFORE: usize = 1500;
const MAX_AFTER: usize = 500;
const MAX_SELECTION: usize = 8000;

#[derive(Clone, Debug, Default, Serialize)]
pub struct AppContext {
    /// Nome do executável sem extensão (ex.: "slack", "chrome").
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
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut ctx = AppContext { hwnd: hwnd.0 as isize, ..Default::default() };
        if hwnd.0.is_null() {
            return ctx;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len > 0 {
            let mut buf = vec![0u16; len as usize + 1];
            let n = GetWindowTextW(hwnd, &mut buf);
            ctx.title = String::from_utf16_lossy(&buf[..n as usize]);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        ctx.app = process_name(pid).unwrap_or_default();
        ctx
    }
}

fn process_name(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut size);
        let _ = CloseHandle(h);
        ok.ok()?;
        let path = String::from_utf16_lossy(&buf[..size as usize]);
        let file = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        Some(file.trim_end_matches(".exe").trim_end_matches(".EXE").to_lowercase())
    }
}

/// Captura o contexto completo com limite de tempo (UI Automation pode travar em apps lentos).
pub fn capture(with_text: bool, timeout: Duration) -> AppContext {
    let base = foreground();
    if !with_text {
        return base;
    }
    let (tx, rx) = crossbeam_channel::bounded(1);
    let mut ctx = base.clone();
    std::thread::spawn(move || {
        let r = unsafe { focused_text() };
        let _ = tx.send(r);
    });
    if let Ok(Some(t)) = rx.recv_timeout(timeout) {
        ctx.is_password = t.is_password;
        if !t.is_password {
            ctx.selected = t.selected;
            ctx.before = t.before;
            ctx.after = t.after;
        }
    }
    ctx
}

struct FocusedText {
    selected: String,
    before: String,
    after: String,
    is_password: bool,
}

fn tail(s: String, max: usize) -> String {
    let n = s.chars().count();
    if n <= max { s } else { s.chars().skip(n - max).collect() }
}

fn head(s: String, max: usize) -> String {
    s.chars().take(max).collect()
}

unsafe fn focused_text() -> Option<FocusedText> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let result = (|| -> Option<FocusedText> {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let el = uia.GetFocusedElement().ok()?;
            if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                return Some(FocusedText {
                    selected: String::new(),
                    before: String::new(),
                    after: String::new(),
                    is_password: true,
                });
            }
            let mut out = FocusedText {
                selected: String::new(),
                before: String::new(),
                after: String::new(),
                is_password: false,
            };
            if let Ok(tp) = el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) {
                if let (Ok(sel), Ok(doc)) = (tp.GetSelection(), tp.DocumentRange()) {
                    if sel.Length().unwrap_or(0) > 0 {
                        if let Ok(r) = sel.GetElement(0) {
                            out.selected = r.GetText(MAX_SELECTION as i32).map(|b| b.to_string()).unwrap_or_default();
                            if let Ok(b) = doc.Clone() {
                                if b.MoveEndpointByRange(TextPatternRangeEndpoint_End, &r, TextPatternRangeEndpoint_Start).is_ok() {
                                    out.before = tail(b.GetText(-1).map(|t| t.to_string()).unwrap_or_default(), MAX_BEFORE);
                                }
                            }
                            if let Ok(a) = doc.Clone() {
                                if a.MoveEndpointByRange(TextPatternRangeEndpoint_Start, &r, TextPatternRangeEndpoint_End).is_ok() {
                                    out.after = head(a.GetText(MAX_AFTER as i32).map(|t| t.to_string()).unwrap_or_default(), MAX_AFTER);
                                }
                            }
                        }
                    }
                }
                return Some(out);
            }
            if let Ok(vp) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
                if let Ok(v) = vp.CurrentValue() {
                    out.before = tail(v.to_string(), MAX_BEFORE);
                }
            }
            Some(out)
        })();
        CoUninitialize();
        result
    }
}

const MAX_DOCUMENT: i32 = 100_000;

/// Texto inteiro do campo em foco (None em campos de senha, sem texto acessível ou lentos).
pub fn document(timeout: Duration) -> Option<String> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send(unsafe { focused_document() });
    });
    rx.recv_timeout(timeout).ok().flatten()
}

unsafe fn focused_document() -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let result = (|| -> Option<String> {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let el = uia.GetFocusedElement().ok()?;
            if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
                return None;
            }
            if let Ok(tp) = el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) {
                return tp.DocumentRange().ok()?.GetText(MAX_DOCUMENT).ok().map(|t| t.to_string());
            }
            let vp = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?;
            vp.CurrentValue().ok().map(|v| v.to_string())
        })();
        CoUninitialize();
        result
    }
}

#[allow(dead_code)]
pub fn hwnd_of(ctx: &AppContext) -> HWND {
    HWND(ctx.hwnd as *mut _)
}
