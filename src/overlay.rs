//! Barra flutuante ("pílula") mostrada durante a gravação/processamento.
//!
//! É uma janela Win32 em camadas (WS_EX_LAYERED), sempre no topo, que nunca recebe
//! foco (WS_EX_NOACTIVATE) e deixa os cliques passarem (WS_EX_TRANSPARENT) — assim o
//! texto continua indo para o app em que o usuário estava. Roda em thread própria,
//! independente da janela principal (que pode estar oculta na bandeja).

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, FW_MEDIUM, GdiFlush, GetDC, GetMonitorInfoW, GetTextExtentPoint32W, HBITMAP, HDC,
    HFONT, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow, OUT_DEFAULT_PRECIS, ReleaseDC, SelectObject,
    SetBkMode, SetTextColor, TRANSPARENT, TextOutW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow, HWND_TOPMOST,
    MA_NOACTIVATE, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOSIZE, SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA,
    UpdateLayeredWindow, WM_MOUSEACTIVATE, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::audio::Level;
use crate::gfx::{self, Canvas, Rgba};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Hidden,
    Recording { locked: bool, command: bool },
    Processing,
    Success,
    Error,
    /// Aviso curto com o texto de `preview` (ex.: palavra aprendida).
    Notice,
}

struct Model {
    phase: Phase,
    since: Instant,
    dark: bool,
    /// Transcrição parcial mostrada acima da pílula durante a gravação.
    preview: String,
}

#[derive(Clone)]
pub struct Overlay {
    model: Arc<Mutex<Model>>,
}

impl Overlay {
    pub fn start(level: Level, dark: bool) -> Self {
        let model = Arc::new(Mutex::new(Model { phase: Phase::Hidden, since: Instant::now(), dark, preview: String::new() }));
        let m = model.clone();
        std::thread::Builder::new()
            .name("overlay".into())
            .spawn(move || unsafe { run(m, level) })
            .expect("thread do overlay");
        Self { model }
    }

    pub fn set(&self, phase: Phase) {
        let mut m = self.model.lock();
        if m.phase != phase {
            if !matches!(m.phase, Phase::Recording { .. }) {
                m.preview.clear(); // nova gravação
            }
            m.phase = phase;
            m.since = Instant::now();
        }
    }

    pub fn set_preview(&self, text: &str) {
        let mut m = self.model.lock();
        if m.preview != text {
            m.preview = text.to_string();
        }
    }

    /// Mostra um aviso rápido, sem atrapalhar uma gravação ou processamento em andamento.
    pub fn notice(&self, text: &str) {
        let mut m = self.model.lock();
        if matches!(m.phase, Phase::Recording { .. } | Phase::Processing) {
            return;
        }
        m.phase = Phase::Notice;
        m.since = Instant::now();
        m.preview = text.to_string();
    }

    pub fn set_dark(&self, dark: bool) {
        self.model.lock().dark = dark;
    }
}

/// Mensagem enviada por uma segunda instância do app pedindo para mostrar a janela.
pub const WM_SHOW_REQUEST: u32 = 0x8000 + 1; // WM_APP + 1
pub static SHOW_REQUEST: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();
/// Chamado quando o instalador pede para o app fechar (`install::WM_QUIT_REQUEST`).
pub static QUIT_REQUEST: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

const BASE_W: f32 = 520.0;
const BASE_H: f32 = 140.0;
/// Centro da pílula, medido a partir da base da janela.
const PILL_FROM_BOTTOM: f32 = 42.0;
const TEXT_PX: f32 = 13.5;
const BARS: usize = 18;

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    if msg == WM_SHOW_REQUEST {
        if let Some(f) = SHOW_REQUEST.get() {
            f();
        }
        return LRESULT(0);
    }
    if msg == crate::install::WM_QUIT_REQUEST {
        if let Some(f) = QUIT_REQUEST.get() {
            f();
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Surface {
    unsafe fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            SelectObject(dc, bmp.into());
            Some(Self { dc, bmp, bits: bits as *mut u8, w, h })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Texto desenhado pelo GDI em branco sobre preto; o canal vermelho vira a cobertura
/// (a janela em camadas precisa de alfa por pixel, que o GDI não escreve).
struct TextMask {
    surface: Surface,
    font: HFONT,
    /// Cobertura (0..1) por pixel e largura do texto desenhado.
    coverage: Vec<f32>,
    width: f32,
    text: String,
}

impl TextMask {
    unsafe fn new(w: i32, h: i32, px: f32) -> Option<Self> {
        unsafe {
            let surface = Surface::new(w, h)?;
            let font = CreateFontW(
                -(px.round() as i32),
                0,
                0,
                0,
                FW_MEDIUM.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Segoe UI"),
            );
            SelectObject(surface.dc, font.into());
            SetTextColor(surface.dc, COLORREF(0x00FF_FFFF));
            SetBkMode(surface.dc, TRANSPARENT);
            Some(Self { surface, font, coverage: vec![0.0; (w * h) as usize], width: 0.0, text: String::new() })
        }
    }

    fn measure(&self, text: &str) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE::default();
        unsafe {
            let _ = GetTextExtentPoint32W(self.surface.dc, &wide, &mut size);
        }
        size.cx as f32
    }

    /// Desenha o fim de `text` que cabe em `max_w` (o começo vira "…").
    fn render(&mut self, text: &str, max_w: f32) {
        if self.text == text {
            return;
        }
        self.text = text.to_string();
        let mut shown = text.trim().to_string();
        if self.measure(&shown) > max_w {
            let words: Vec<&str> = shown.split_whitespace().collect();
            let mut start = 0;
            loop {
                start += 1;
                let candidate = format!("…{}", words[start.min(words.len() - 1)..].join(" "));
                if self.measure(&candidate) <= max_w || start + 1 >= words.len() {
                    shown = candidate;
                    break;
                }
            }
        }
        let (w, h) = (self.surface.w, self.surface.h);
        unsafe {
            std::ptr::write_bytes(self.surface.bits, 0, (w * h * 4) as usize);
            let wide: Vec<u16> = shown.encode_utf16().collect();
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(self.surface.dc, &wide, &mut size);
            let _ = TextOutW(self.surface.dc, 0, (h - size.cy) / 2, &wide);
            let _ = GdiFlush();
            self.width = (size.cx as f32).min(w as f32);
            let bits = std::slice::from_raw_parts(self.surface.bits, (w * h * 4) as usize);
            for (i, c) in self.coverage.iter_mut().enumerate() {
                // BGRA; texto em tons de cinza (antialiasing sem ClearType).
                *c = bits[i * 4 + 2] as f32 / 255.0;
            }
        }
    }
}

impl Drop for TextMask {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.font.into());
        }
    }
}

/// Monitor do app em foco: área útil (sem barra de tarefas) e escala de DPI.
unsafe fn placement() -> (i32, i32, i32, f32) {
    unsafe {
        let mon = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let r = mi.rcWork;
        ((r.left + r.right) / 2, r.bottom, r.left, dx as f32 / 96.0)
    }
}

unsafe fn run(model: Arc<Mutex<Model>>, level: Level) {
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else { return };
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("WisperOverlay"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            w!("WisperOverlay"),
            w!("Wisper"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            log::error!("não foi possível criar o overlay");
            return;
        };

        let mut surface: Option<Surface> = None;
        let mut mask: Option<TextMask> = None;
        let mut canvas = Canvas::new(1, 1);
        let mut buf: Vec<u8> = Vec::new();
        let mut visible = false;
        let mut alpha = 0.0f32;
        let mut width = 60.0f32;
        let mut pos = (0, 0);
        let mut scale = 1.0f32;
        let mut bars: VecDeque<f32> = VecDeque::from(vec![0.0; BARS]);
        let mut smooth = 0.0f32;
        let mut frame: u64 = 0;
        let start = Instant::now();

        loop {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let (mut phase, since, dark, preview) = {
                let m = model.lock();
                (m.phase, m.since, m.dark, m.preview.clone())
            };
            let age = since.elapsed();
            if (phase == Phase::Success && age > Duration::from_millis(900))
                || (phase == Phase::Error && age > Duration::from_millis(2600))
                || (phase == Phase::Notice && age > Duration::from_millis(3500))
            {
                phase = Phase::Hidden;
            }
            let want_visible = phase != Phase::Hidden;

            if want_visible && !visible {
                // Posiciona no monitor do app em foco, acima da barra de tarefas.
                let (cx, bottom, _, s) = placement();
                if surface.is_none() || (s - scale).abs() > 0.01 {
                    scale = s;
                    let (w, h) = ((BASE_W * s) as i32, (BASE_H * s) as i32);
                    surface = Surface::new(w, h);
                    canvas = Canvas::new(w as usize, h as usize);
                    buf = vec![0u8; (w * h * 4) as usize];
                    mask = TextMask::new(((BASE_W - 80.0) * s) as i32, (TEXT_PX * 2.0 * s) as i32, TEXT_PX * s);
                }
                if let Some(sf) = &surface {
                    pos = (cx - sf.w / 2, bottom - sf.h - (14.0 * scale) as i32);
                    let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), pos.0, pos.1, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE);
                }
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                visible = true;
                bars.iter_mut().for_each(|b| *b = 0.0);
                width = 64.0;
            }

            let target_alpha = if want_visible { 1.0 } else { 0.0 };
            alpha += (target_alpha - alpha) * 0.25;
            if !want_visible && alpha < 0.02 {
                if visible {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    visible = false;
                }
                alpha = 0.0;
                std::thread::sleep(Duration::from_millis(40));
                continue;
            }

            // Histórico do nível do microfone (onda que rola da direita para a esquerda).
            let lv = level.get();
            smooth = if lv > smooth { smooth + (lv - smooth) * 0.6 } else { smooth + (lv - smooth) * 0.25 };
            if frame % 2 == 0 {
                bars.pop_front();
                bars.push_back(smooth);
            }
            frame += 1;

            let target_w = match phase {
                Phase::Recording { .. } => 168.0,
                Phase::Processing => 92.0,
                _ => 56.0,
            };
            width += (target_w - width) * 0.22;

            if let Some(sf) = &surface {
                let t = start.elapsed().as_secs_f32();
                let text = match (&mut mask, phase) {
                    (Some(m), Phase::Recording { .. } | Phase::Notice) if !preview.trim().is_empty() => {
                        m.render(&preview, (BASE_W - 80.0) * scale);
                        Some(&*m)
                    }
                    _ => None,
                };
                draw(&mut canvas, scale, width, phase, dark, &bars, t, text);
                canvas.to_bgra_premul(alpha, &mut buf);
                std::ptr::copy_nonoverlapping(buf.as_ptr(), sf.bits, buf.len());
                let screen = GetDC(None);
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    Some(screen),
                    Some(&POINT { x: pos.0, y: pos.1 }),
                    Some(&SIZE { cx: sf.w, cy: sf.h }),
                    Some(sf.dc),
                    Some(&POINT { x: 0, y: 0 }),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                ReleaseDC(None, screen);
            }
            std::thread::sleep(Duration::from_millis(16));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw(c: &mut Canvas, s: f32, width: f32, phase: Phase, dark: bool, bars: &VecDeque<f32>, t: f32, text: Option<&TextMask>) {
    c.clear();
    let (w, h) = (c.w as f32, c.h as f32);
    let (cx, cy) = (w / 2.0, h - PILL_FROM_BOTTOM * s);
    let hw = width * s / 2.0;
    let hh = 20.0 * s;
    let r = hh;

    let (fill, border, fg) = if dark {
        (Rgba::hex(0x15171C, 0.97), Rgba::hex(0xFFFFFF, 0.10), Rgba::hex(0xF2F3F5, 1.0))
    } else {
        (Rgba::hex(0xFFFFFF, 0.98), Rgba::hex(0x000000, 0.09), Rgba::hex(0x1B1F24, 1.0))
    };
    let accent = Rgba::hex(gfx::ACCENT, 1.0);
    let bbox = (cx - hw - 24.0 * s, cy - hh - 24.0 * s, cx + hw + 24.0 * s, cy + hh + 24.0 * s);

    // Balão com o que já foi reconhecido, acima da pílula.
    if let Some(m) = text {
        let pad = 14.0 * s;
        let (bw, bh) = (m.width / 2.0 + pad, TEXT_PX * s);
        let by = cy - hh - 16.0 * s - bh;
        let bb = (cx - bw - 20.0 * s, by - bh - 20.0 * s, cx + bw + 20.0 * s, by + bh + 20.0 * s);
        c.shadow(bb, Rgba::hex(0x000000, if dark { 0.40 } else { 0.14 }), 12.0 * s, |x, y| {
            sd_round(x, y - 2.0 * s, cx, by, bw, bh, 10.0 * s)
        });
        c.fill(bb, fill, |x, y| sd_round(x, y, cx, by, bw, bh, 10.0 * s));
        c.fill(bb, border, |x, y| sd_round(x, y, cx, by, bw, bh, 10.0 * s).abs() - 0.5 * s);
        let (mw, mh) = (m.surface.w as usize, m.surface.h as usize);
        let (x0, y0) = (cx - m.width / 2.0, by - mh as f32 / 2.0);
        c.fill_with((x0, y0, x0 + m.width, y0 + mh as f32), |x, y| {
            let (ix, iy) = ((x - x0) as usize, (y - y0) as usize);
            if ix < mw && iy < mh { (fg, m.coverage[iy * mw + ix]) } else { (fg, 0.0) }
        });
    }

    // Sombra, corpo e borda.
    c.shadow(bbox, Rgba::hex(0x000000, if dark { 0.45 } else { 0.18 }), 14.0 * s, |x, y| {
        sd_round(x, y - 3.0 * s, cx, cy, hw, hh, r)
    });
    c.fill(bbox, fill, |x, y| sd_round(x, y, cx, cy, hw, hh, r));
    c.fill(bbox, border, |x, y| sd_round(x, y, cx, cy, hw, hh, r).abs() - 0.5 * s);

    match phase {
        Phase::Recording { locked, command } => {
            if width < 120.0 {
                return;
            }
            let color = if command {
                Rgba::hex(0xFFB020, 1.0)
            } else if locked {
                accent
            } else {
                fg
            };
            // Ponto vermelho pulsando.
            let dot_x = cx - hw + 20.0 * s;
            let pulse = 0.65 + 0.35 * (t * 4.0).sin().abs();
            c.fill(bbox, Rgba::hex(0xFF4D4F, pulse), |x, y| gfx::sd_circle(x, y, dot_x, cy, 4.5 * s));
            if command {
                // Pequeno losango indicando "modo comando".
                c.fill(bbox, color, |x, y| {
                    let (dx, dy) = ((x - (cx + hw - 20.0 * s)).abs(), (y - cy).abs());
                    (dx + dy) * std::f32::consts::FRAC_1_SQRT_2 - 3.5 * s
                });
            } else if locked {
                // Cadeado simplificado: modo mãos-livres.
                let lx = cx + hw - 20.0 * s;
                c.fill(bbox, color, |x, y| gfx::sd_round_rect(x, y, lx, cy + 2.0 * s, 4.5 * s, 3.5 * s, 1.2 * s));
                c.fill(bbox, color, |x, y| gfx::sd_lower_arc(x, -y + 2.0 * cy, lx, cy + 2.0 * s, 3.0 * s, 0.9 * s));
            }
            // Barras da forma de onda.
            let gap = 6.0 * s;
            let total = gap * (BARS as f32 - 1.0);
            let start_x = cx - total / 2.0 + 2.0 * s;
            for (i, v) in bars.iter().enumerate() {
                let x0 = start_x + i as f32 * gap;
                let wobble = 0.75 + 0.25 * (t * 7.0 + i as f32 * 0.9).sin();
                let half = (1.6 + v * wobble * 11.0) * s;
                let edge = 1.0 - ((i as f32 - (BARS as f32 - 1.0) / 2.0).abs() / (BARS as f32 / 2.0)).powi(3);
                let col = color.with_alpha(0.35 + 0.65 * edge);
                c.fill(bbox, col, |x, y| gfx::sd_segment(x, y, x0, cy - half, x0, cy + half, 1.4 * s));
            }
        }
        Phase::Processing => {
            for i in 0..3 {
                let x0 = cx + (i as f32 - 1.0) * 12.0 * s;
                let bounce = (t * 6.0 - i as f32 * 0.8).sin().max(0.0);
                let y0 = cy - bounce * 4.5 * s;
                let col = accent.with_alpha(0.55 + 0.45 * bounce);
                c.fill(bbox, col, |x, y| gfx::sd_circle(x, y, x0, y0, 3.6 * s));
            }
        }
        Phase::Success | Phase::Notice => {
            let g = Rgba::hex(0x22C55E, 1.0);
            c.fill(bbox, g, |x, y| {
                let a = gfx::sd_segment(x, y, cx - 7.0 * s, cy + 0.5 * s, cx - 2.0 * s, cy + 5.5 * s, 1.7 * s);
                let b = gfx::sd_segment(x, y, cx - 2.0 * s, cy + 5.5 * s, cx + 8.0 * s, cy - 6.0 * s, 1.7 * s);
                a.min(b)
            });
        }
        Phase::Error => {
            let red = Rgba::hex(0xFF5A5F, 1.0);
            c.fill(bbox, red, |x, y| {
                let a = gfx::sd_segment(x, y, cx, cy - 8.0 * s, cx, cy + 1.5 * s, 1.8 * s);
                let b = gfx::sd_circle(x, y, cx, cy + 6.5 * s, 2.0 * s);
                a.min(b)
            });
        }
        Phase::Hidden => {}
    }
}

fn sd_round(x: f32, y: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    gfx::sd_round_rect(x, y, cx, cy, hw, hh, r.min(hw).min(hh))
}

#[cfg(test)]
mod screenshots {
    use super::*;

    /// Gera `target/screenshots/overlay-*.png` sem abrir janela (`cargo test screenshots -- --ignored`).
    #[test]
    #[ignore = "gera capturas de tela"]
    fn overlay_with_preview() {
        let s = 1.5;
        let (w, h) = ((BASE_W * s) as usize, (BASE_H * s) as usize);
        let bars: VecDeque<f32> = (0..BARS).map(|i| 0.25 + 0.2 * ((i as f32) * 0.8).sin().abs()).collect();
        let text = "Olá pessoal, vamos marcar a reunião de planejamento para sexta-feira às três da tarde. Por favor, confirmem até quarta";
        let mut mask = unsafe { TextMask::new(((BASE_W - 80.0) * s) as i32, (TEXT_PX * 2.0 * s) as i32, TEXT_PX * s) }.unwrap();
        mask.render(text, (BASE_W - 80.0) * s);
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/screenshots");
        std::fs::create_dir_all(&dir).unwrap();
        let mut notice = unsafe { TextMask::new(((BASE_W - 80.0) * s) as i32, (TEXT_PX * 2.0 * s) as i32, TEXT_PX * s) }.unwrap();
        notice.render("Adicionado ao dicionário: Kubernetes", (BASE_W - 80.0) * s);
        for (dark, name, phase, width, m) in [
            (false, "overlay-claro.png", Phase::Recording { locked: false, command: false }, 168.0, &mask),
            (true, "overlay-escuro.png", Phase::Recording { locked: false, command: false }, 168.0, &mask),
            (true, "overlay-aviso.png", Phase::Notice, 56.0, &notice),
        ] {
            let mut c = Canvas::new(w, h);
            draw(&mut c, s, width, phase, dark, &bars, 0.3, Some(m));
            // Fundo para ver a transparência.
            let bg = if dark { [32u8, 34, 40] } else { [225u8, 228, 232] };
            let rgba = c.to_rgba();
            let mut img = image::RgbaImage::new(w as u32, h as u32);
            for (i, p) in img.pixels_mut().enumerate() {
                let a = rgba[i * 4 + 3] as f32 / 255.0;
                let mix = |k: usize| (rgba[i * 4 + k] as f32 * a + bg[k] as f32 * (1.0 - a)) as u8;
                *p = image::Rgba([mix(0), mix(1), mix(2), 255]);
            }
            img.save(dir.join(name)).unwrap();
        }
    }
}
