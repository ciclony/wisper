//! Rasterizador minúsculo baseado em SDF (signed distance fields) com antialiasing.
//! Usado no overlay flutuante (janela em camadas do Win32) e para gerar o ícone do app,
//! sem depender de arquivos de imagem.

#[derive(Clone, Copy)]
pub struct Rgba(pub f32, pub f32, pub f32, pub f32);

impl Rgba {
    pub fn hex(rgb: u32, a: f32) -> Self {
        Self(
            ((rgb >> 16) & 0xFF) as f32 / 255.0,
            ((rgb >> 8) & 0xFF) as f32 / 255.0,
            (rgb & 0xFF) as f32 / 255.0,
            a,
        )
    }
    pub fn with_alpha(self, a: f32) -> Self {
        Self(self.0, self.1, self.2, a)
    }
    pub fn lerp(self, o: Rgba, t: f32) -> Self {
        Self(
            self.0 + (o.0 - self.0) * t,
            self.1 + (o.1 - self.1) * t,
            self.2 + (o.2 - self.2) * t,
            self.3 + (o.3 - self.3) * t,
        )
    }
}

/// Canvas em RGBA pré-multiplicado.
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Self {
        Self { w, h, px: vec![[0.0; 4]; w * h] }
    }

    pub fn clear(&mut self) {
        self.px.iter_mut().for_each(|p| *p = [0.0; 4]);
    }

    #[inline]
    fn blend(&mut self, x: usize, y: usize, c: Rgba, cov: f32) {
        let a = (c.3 * cov).clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let p = &mut self.px[y * self.w + x];
        let inv = 1.0 - a;
        p[0] = c.0 * a + p[0] * inv;
        p[1] = c.1 * a + p[1] * inv;
        p[2] = c.2 * a + p[2] * inv;
        p[3] = a + p[3] * inv;
    }

    /// Preenche uma forma descrita por uma função de distância (negativa = dentro).
    pub fn fill(&mut self, bbox: (f32, f32, f32, f32), c: Rgba, sdf: impl Fn(f32, f32) -> f32) {
        self.fill_with(bbox, |x, y| {
            let d = sdf(x, y);
            (c, (0.5 - d).clamp(0.0, 1.0))
        });
    }

    /// Preenche com cor variável por pixel (gradientes).
    pub fn fill_with(&mut self, bbox: (f32, f32, f32, f32), f: impl Fn(f32, f32) -> (Rgba, f32)) {
        let x0 = bbox.0.floor().max(0.0) as usize;
        let y0 = bbox.1.floor().max(0.0) as usize;
        let x1 = (bbox.2.ceil() as usize).min(self.w);
        let y1 = (bbox.3.ceil() as usize).min(self.h);
        for y in y0..y1 {
            for x in x0..x1 {
                let (c, cov) = f(x as f32 + 0.5, y as f32 + 0.5);
                if cov > 0.0 {
                    self.blend(x, y, c, cov);
                }
            }
        }
    }

    /// Sombra suave ao redor de uma forma.
    pub fn shadow(&mut self, bbox: (f32, f32, f32, f32), c: Rgba, blur: f32, sdf: impl Fn(f32, f32) -> f32) {
        self.fill_with(bbox, |x, y| {
            let d = sdf(x, y);
            let t = (d / blur).clamp(0.0, 1.0);
            let cov = (1.0 - t) * (1.0 - t);
            (c, cov)
        });
    }

    /// BGRA pré-multiplicado (formato do UpdateLayeredWindow), com alfa global.
    pub fn to_bgra_premul(&self, global_alpha: f32, out: &mut [u8]) {
        for (i, p) in self.px.iter().enumerate() {
            let o = &mut out[i * 4..i * 4 + 4];
            o[0] = (p[2] * global_alpha * 255.0 + 0.5) as u8;
            o[1] = (p[1] * global_alpha * 255.0 + 0.5) as u8;
            o[2] = (p[0] * global_alpha * 255.0 + 0.5) as u8;
            o[3] = (p[3] * global_alpha * 255.0 + 0.5) as u8;
        }
    }

    /// RGBA "reto" (não pré-multiplicado), para ícones.
    pub fn to_rgba(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            let a = p[3];
            let un = |v: f32| if a > 0.0 { (v / a).clamp(0.0, 1.0) } else { 0.0 };
            out.extend_from_slice(&[
                (un(p[0]) * 255.0 + 0.5) as u8,
                (un(p[1]) * 255.0 + 0.5) as u8,
                (un(p[2]) * 255.0 + 0.5) as u8,
                (a * 255.0 + 0.5) as u8,
            ]);
        }
        out
    }
}

pub fn sd_round_rect(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - hw + r;
    let qy = (py - cy).abs() - hh + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

pub fn sd_circle(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r
}

/// Cápsula (segmento com raio).
pub fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, r: f32) -> f32 {
    let (pax, pay) = (px - ax, py - ay);
    let (bax, bay) = (bx - ax, by - ay);
    let h = ((pax * bax + pay * bay) / (bax * bax + bay * bay).max(1e-6)).clamp(0.0, 1.0);
    ((pax - bax * h).powi(2) + (pay - bay * h).powi(2)).sqrt() - r
}

/// Arco em "U" (metade inferior de um anel), usado no desenho do microfone.
pub fn sd_lower_arc(px: f32, py: f32, cx: f32, cy: f32, radius: f32, thick: f32) -> f32 {
    if py >= cy {
        (((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - radius).abs() - thick
    } else {
        let d1 = ((px - (cx - radius)).powi(2) + (py - cy).powi(2)).sqrt();
        let d2 = ((px - (cx + radius)).powi(2) + (py - cy).powi(2)).sqrt();
        d1.min(d2) - thick
    }
}

pub const ACCENT: u32 = 0x7C5CFF;
pub const ACCENT_DEEP: u32 = 0x5B3DF5;

/// Desenha o glifo de microfone centralizado em (cx, cy), com altura total `size`.
pub fn draw_mic(c: &mut Canvas, cx: f32, cy: f32, size: f32, color: Rgba) {
    let s = size;
    let body_w = s * 0.17;
    let top = cy - s * 0.42;
    let bot = cy + s * 0.02;
    let arc_cy = cy - s * 0.05;
    let arc_r = s * 0.28;
    let th = (s * 0.045).max(0.6);
    let bbox = (cx - s, cy - s, cx + s, cy + s);
    c.fill(bbox, color, |x, y| {
        let body = sd_segment(x, y, cx, top + body_w, cx, bot - body_w, body_w);
        let arc = sd_lower_arc(x, y, cx, arc_cy, arc_r, th);
        let stem = sd_segment(x, y, cx, arc_cy + arc_r, cx, cy + s * 0.38, th);
        let base = sd_segment(x, y, cx - s * 0.16, cy + s * 0.40, cx + s * 0.16, cy + s * 0.40, th);
        body.min(arc).min(stem).min(base)
    });
}

/// Ícone do app: quadrado arredondado com degradê violeta e microfone branco.
pub fn app_icon(size: usize) -> Vec<u8> {
    let mut c = Canvas::new(size, size);
    let s = size as f32;
    let a = Rgba::hex(ACCENT, 1.0);
    let b = Rgba::hex(ACCENT_DEEP, 1.0);
    let r = s * 0.24;
    c.fill_with((0.0, 0.0, s, s), |x, y| {
        let d = sd_round_rect(x, y, s / 2.0, s / 2.0, s / 2.0 - 0.5, s / 2.0 - 0.5, r);
        let t = ((x + y) / (2.0 * s)).clamp(0.0, 1.0);
        (a.lerp(b, t), (0.5 - d).clamp(0.0, 1.0))
    });
    draw_mic(&mut c, s / 2.0, s / 2.0 + s * 0.02, s * 0.78, Rgba::hex(0xFFFFFF, 1.0));
    c.to_rgba()
}
