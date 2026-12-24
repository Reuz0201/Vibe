//! Рисунок мини-окна и плашки диктовки. Без текста: цвет и движение те же,
//! что на главном экране, поэтому читаются краем глаза.

use crate::core::Phase;
use crate::dictation::Badge;
use tiny_skia::{Color, FillRule, LineCap, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

pub const MINI: (f32, f32) = (128.0, 46.0);
pub const BADGE: (f32, f32) = (112.0, 38.0);

const PETROL: (u8, u8, u8) = (0x14, 0x3D, 0x46);
const TOMATO: (u8, u8, u8) = (0xFF, 0x5C, 0x3A);
const YELLOW: (u8, u8, u8) = (0xF6, 0xC9, 0x2F);
const MINT: (u8, u8, u8) = (0x72, 0xE3, 0xB4);
const INK: (u8, u8, u8) = (0x15, 0x12, 0x0E);
const LIGHT: (u8, u8, u8) = (0xE9, 0xF4, 0xF1);

fn paint(c: (u8, u8, u8), a: f32) -> Paint<'static> {
    let mut p = Paint { anti_alias: true, ..Default::default() };
    let mut c = Color::from_rgba8(c.0, c.1, c.2, 255);
    c.set_alpha(a);
    p.set_color(c);
    p
}

fn capsule(x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
    let r = h.min(w) / 2.0;
    let k = r * 0.5523;
    let mut b = PathBuilder::new();
    b.move_to(x + r, y);
    b.line_to(x + w - r, y);
    b.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    b.line_to(x + w, y + h - r);
    b.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    b.line_to(x + r, y + h);
    b.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    b.line_to(x, y + r);
    b.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    b.close();
    b.finish()
}

struct Canvas {
    p: Pixmap,
    t: Transform,
    size: (f32, f32),
}

impl Canvas {
    fn new(size: (f32, f32), scale: f32, bg: (u8, u8, u8)) -> Option<Self> {
        let p = Pixmap::new((size.0 * scale).ceil() as u32, (size.1 * scale).ceil() as u32)?;
        let mut c = Self { p, t: Transform::from_scale(scale, scale), size };
        // Тонкая тёмная кромка, чтобы капсула не терялась на похожем фоне.
        c.fill(capsule(0.5, 0.5, size.0 - 1.0, size.1 - 1.0)?, INK, 0.55);
        c.fill(capsule(2.0, 2.0, size.0 - 4.0, size.1 - 4.0)?, bg, 1.0);
        Some(c)
    }
    fn fill(&mut self, path: Path, c: (u8, u8, u8), a: f32) {
        self.p.fill_path(&path, &paint(c, a), FillRule::Winding, self.t, None);
    }
    fn bars(&mut self, c: (u8, u8, u8), level: f32, t: f32) {
        let n = 9;
        let (w, h) = self.size;
        for i in 0..n {
            let u = i as f32 - (n - 1) as f32 / 2.0;
            let shape = 1.0 - (u.abs() / n as f32) * 1.2;
            let wave = 0.55 + 0.45 * (t * 9.0 + i as f32 * 1.7).sin() * (t * 5.3 - i as f32).cos();
            let bar = (4.0 + (h - 20.0) * level * shape * wave).clamp(4.0, h - 14.0);
            if let Some(p) = capsule(w / 2.0 + u * 8.5 - 2.0, (h - bar) / 2.0, 4.0, bar) {
                self.fill(p, c, 1.0);
            }
        }
    }
    fn dots(&mut self, c: (u8, u8, u8), t: f32) {
        let (w, h) = self.size;
        for i in 0..3 {
            let up = (t * 6.0 - i as f32 * 0.8).sin().max(0.0) * 5.0;
            if let Some(p) = capsule(w / 2.0 + (i as f32 - 1.0) * 14.0 - 3.5, h / 2.0 - 3.5 - up, 7.0, 7.0) {
                self.fill(p, c, 1.0);
            }
        }
    }
    fn line(&mut self, pts: &[(f32, f32)], c: (u8, u8, u8)) {
        let mut b = PathBuilder::new();
        for (i, p) in pts.iter().enumerate() {
            if i == 0 { b.move_to(p.0, p.1) } else { b.line_to(p.0, p.1) }
        }
        if let Some(p) = b.finish() {
            let s = Stroke { width: 3.5, line_cap: LineCap::Round, ..Default::default() };
            self.p.stroke_path(&p, &paint(c, 1.0), &s, self.t, None);
        }
    }
}

pub fn mini(phase: Phase, level: f32, t: f32, scale: f32) -> Option<Pixmap> {
    let (bg, ink) = match phase {
        Phase::Idle => (PETROL, LIGHT),
        Phase::Listening | Phase::Hearing => (TOMATO, INK),
        Phase::Thinking | Phase::Waking => (YELLOW, INK),
        Phase::Speaking => (MINT, INK),
    };
    let mut c = Canvas::new(MINI, scale, bg)?;
    match phase {
        Phase::Thinking | Phase::Waking => c.dots(ink, t),
        Phase::Idle => c.bars(ink, 0.0, 0.0),
        _ => c.bars(ink, level, t),
    }
    Some(c.p)
}

pub fn badge(b: Badge, level: f32, t: f32, scale: f32) -> Option<Pixmap> {
    let bg = match b {
        Badge::Listening => TOMATO,
        Badge::Transcribing => YELLOW,
        Badge::Inserted => MINT,
        _ => PETROL,
    };
    let mut c = Canvas::new(BADGE, scale, bg)?;
    let (w, h) = (BADGE.0 / 2.0, BADGE.1 / 2.0);
    match b {
        Badge::Listening => c.bars(INK, level, t),
        Badge::Transcribing => c.dots(INK, t),
        Badge::Inserted => c.line(&[(w - 8.0, h), (w - 2.0, h + 6.0), (w + 9.0, h - 6.0)], INK),
        _ => c.line(&[(w - 8.0, h), (w + 8.0, h)], LIGHT),
    }
    Some(c.p)
}


#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn draws_every_state() {
        for p in [Phase::Idle, Phase::Waking, Phase::Listening, Phase::Hearing, Phase::Thinking, Phase::Speaking] {
            let m = mini(p, 0.6, 1.0, 1.5).unwrap();
            assert_eq!((m.width(), m.height()), (192, 69));
        }
        for b in [Badge::Listening, Badge::Transcribing, Badge::Inserted, Badge::Nothing] {
            assert!(badge(b, 0.6, 1.0, 1.0).is_some());
        }
    }
}
