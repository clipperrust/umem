//! A small painter for the performance panel: smoothed shapes, gradients,
//! charts and text on a see-through picture (`super::show_painted_in_corner`).
//!
//! Lengths are given at 1080 rows of output and multiplied by the canvas's
//! scale; every edge is smoothed by how much of a pixel it covers. Pixels
//! are kept premultiplied and handed out straight ([`Canvas::rgba`]).

use super::font::{Face, text_mask};

/// A colour and how solid it is (0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Ink {
    pub rgb: [u8; 3],
    pub a: f32,
}

pub(crate) const fn ink(rgb: [u8; 3]) -> Ink {
    Ink { rgb, a: 1.0 }
}

impl Ink {
    pub(crate) const fn alpha(self, a: f32) -> Ink {
        Ink { rgb: self.rgb, a }
    }

    /// Between `self` (0) and `other` (1).
    pub(crate) fn mix(self, other: Ink, t: f32) -> Ink {
        let t = t.clamp(0.0, 1.0);
        Ink {
            rgb: std::array::from_fn(|n| (f32::from(self.rgb[n]) + (f32::from(other.rgb[n]) - f32::from(self.rgb[n])) * t).round() as u8),
            a: self.a + (other.a - self.a) * t,
        }
    }
}

/// Where a line of text stands against its `x`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Align {
    Left,
    Right,
    Centre,
}

pub(crate) struct Canvas {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    /// A clear canvas of `width` x `height` lengths at `scale`.
    pub(crate) fn new(width: f32, height: f32, scale: f32) -> Canvas {
        let (w, h) = (((width * scale).ceil() as u32).max(1), ((height * scale).ceil() as u32).max(1));
        Canvas { width: w, height: h, scale, px: vec![[0.0; 4]; (w * h) as usize] }
    }

    /// The pixels, RGBA with straight alpha, rows top to bottom.
    pub(crate) fn rgba(&self) -> Vec<[u8; 4]> {
        self.px
            .iter()
            .map(|&[r, g, b, a]| {
                if a <= 0.0 {
                    return [0; 4];
                }
                let c = |v: f32| ((v / a) * 255.0).round().clamp(0.0, 255.0) as u8;
                [c(r), c(g), c(b), (a * 255.0).round().clamp(0.0, 255.0) as u8]
            })
            .collect()
    }

    /// Lays `ink` over pixel (x, y), `cover` of it.
    #[inline]
    fn over(&mut self, x: i32, y: i32, ink: Ink, cover: f32) {
        if x < 0 || y < 0 || x as u32 >= self.width || y as u32 >= self.height {
            return;
        }
        let a = (ink.a * cover).clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let p = &mut self.px[(y as u32 * self.width + x as u32) as usize];
        let keep = 1.0 - a;
        for n in 0..3 {
            p[n] = f32::from(ink.rgb[n]) / 255.0 * a + p[n] * keep;
        }
        p[3] = a + p[3] * keep;
    }

    /// The pixel span a length range covers.
    fn span(&self, a: f32, b: f32, most: u32) -> (i32, i32) {
        (((a * self.scale).floor() as i32).max(0), ((b * self.scale).ceil() as i32).min(most as i32))
    }

    /// A box with rounded corners, `r` their radius, painted by `paint` from
    /// how far down the box a pixel is (0 top, 1 bottom).
    pub(crate) fn round_box(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, paint: impl Fn(f32) -> Ink) {
        let s = self.scale;
        let (cx, cy, hx, hy) = ((x0 + x1) / 2.0 * s, (y0 + y1) / 2.0 * s, (x1 - x0) / 2.0 * s, (y1 - y0) / 2.0 * s);
        let r = (r * s).min(hx).min(hy).max(0.0);
        let (px0, px1) = self.span(x0, x1, self.width);
        let (py0, py1) = self.span(y0, y1, self.height);
        for y in py0..py1 {
            let ink = paint(((y as f32 + 0.5) - y0 * s) / ((y1 - y0) * s).max(1.0));
            for x in px0..px1 {
                let d = round_box_distance(x as f32 + 0.5 - cx, y as f32 + 0.5 - cy, hx, hy, r);
                self.over(x, y, ink, (0.5 - d).clamp(0.0, 1.0));
            }
        }
    }

    /// [`Canvas::round_box`] laid under what is drawn already (a ground for
    /// content whose size was known only once it was drawn).
    pub(crate) fn round_box_under(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, paint: impl Fn(f32) -> Ink) {
        let s = self.scale;
        let (cx, cy, hx, hy) = ((x0 + x1) / 2.0 * s, (y0 + y1) / 2.0 * s, (x1 - x0) / 2.0 * s, (y1 - y0) / 2.0 * s);
        let r = (r * s).min(hx).min(hy).max(0.0);
        let (px0, px1) = self.span(x0, x1, self.width);
        let (py0, py1) = self.span(y0, y1, self.height);
        for y in py0..py1 {
            let ink = paint(((y as f32 + 0.5) - y0 * s) / ((y1 - y0) * s).max(1.0));
            for x in px0..px1 {
                let d = round_box_distance(x as f32 + 0.5 - cx, y as f32 + 0.5 - cy, hx, hy, r);
                let a = ink.a * (0.5 - d).clamp(0.0, 1.0);
                if a <= 0.0 {
                    continue;
                }
                let p = &mut self.px[(y as u32 * self.width + x as u32) as usize];
                let room = 1.0 - p[3];
                for n in 0..3 {
                    p[n] += f32::from(ink.rgb[n]) / 255.0 * a * room;
                }
                p[3] += a * room;
            }
        }
    }

    /// Keeps the top `height` lengths.
    pub(crate) fn crop(&mut self, height: f32) {
        let h = ((height * self.scale).ceil() as u32).clamp(1, self.height);
        self.px.truncate((h * self.width) as usize);
        self.height = h;
    }

    pub(crate) fn fill(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, ink: Ink) {
        self.round_box(x0, y0, x1, y1, r, |_| ink);
    }

    /// The outline of a rounded box, `w` thick, inside its edge.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn outline(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, w: f32, ink: Ink) {
        let s = self.scale;
        let (cx, cy, hx, hy) = ((x0 + x1) / 2.0 * s, (y0 + y1) / 2.0 * s, (x1 - x0) / 2.0 * s, (y1 - y0) / 2.0 * s);
        let (r, w) = ((r * s).min(hx).min(hy), (w * s).max(0.75));
        let (px0, px1) = self.span(x0, x1, self.width);
        let (py0, py1) = self.span(y0, y1, self.height);
        for y in py0..py1 {
            for x in px0..px1 {
                let d = round_box_distance(x as f32 + 0.5 - cx, y as f32 + 0.5 - cy, hx, hy, r);
                let cover = (0.5 - d).clamp(0.0, 1.0) * (0.5 + w + d).clamp(0.0, 1.0);
                self.over(x, y, ink, cover);
            }
        }
    }

    /// A line from (x0, y0) to (x1, y1), `w` thick, with round ends.
    pub(crate) fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, ink: Ink) {
        let s = self.scale;
        let (ax, ay, bx, by, half) = (x0 * s, y0 * s, x1 * s, y1 * s, (w * s).max(0.8) / 2.0);
        let (dx, dy) = (bx - ax, by - ay);
        let long = (dx * dx + dy * dy).max(1e-6);
        let (lx, hx) = (((ax.min(bx) - half - 1.0).floor() as i32).max(0), ((ax.max(bx) + half + 1.0).ceil() as i32).min(self.width as i32));
        let (ly, hy) = (((ay.min(by) - half - 1.0).floor() as i32).max(0), ((ay.max(by) + half + 1.0).ceil() as i32).min(self.height as i32));
        for y in ly..hy {
            for x in lx..hx {
                let (px, py) = (x as f32 + 0.5 - ax, y as f32 + 0.5 - ay);
                let t = ((px * dx + py * dy) / long).clamp(0.0, 1.0);
                let (ex, ey) = (px - dx * t, py - dy * t);
                let d = (ex * ex + ey * ey).sqrt() - half;
                self.over(x, y, ink, (0.5 - d).clamp(0.0, 1.0));
            }
        }
    }

    /// A dashed line across at `y`.
    pub(crate) fn dashes(&mut self, x0: f32, x1: f32, y: f32, ink: Ink) {
        let mut x = x0;
        while x < x1 {
            self.fill(x, y - 0.5, (x + 4.0).min(x1), y + 0.5, 0.0, ink);
            x += 7.0;
        }
    }

    /// A dot of radius `r` at (x, y).
    pub(crate) fn dot(&mut self, x: f32, y: f32, r: f32, ink: Ink) {
        self.fill(x - r, y - r, x + r, y + r, r, ink);
    }

    /// A chart of `values` (oldest first; `lo` the box's bottom value, `top` its top) in the
    /// box: the area under the line in `area` fading down, the line in
    /// `stroke`. The newest value stands at the right edge, and a value is
    /// `step` lengths apart (else spread across the box).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn chart(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, values: &[f32], (lo, top): (f32, f32), step: Option<f32>, area: Ink, stroke: Ink, w: f32) {
        if values.len() < 2 || top <= lo {
            return;
        }
        let n = values.len();
        let step = step.unwrap_or((x1 - x0) / (n - 1) as f32);
        let at = |i: usize| (x1 - (n - 1 - i) as f32 * step, y1 - ((values[i] - lo) / (top - lo)).clamp(0.0, 1.0) * (y1 - y0));
        let s = self.scale;
        // The area: per pixel column, the line's height there.
        let (first_x, _) = at(0);
        let (px0, px1) = self.span(first_x.max(x0), x1, self.width);
        let (base, ceil) = (y1 * s, y0 * s);
        for x in px0..px1 {
            let lx = (x as f32 + 0.5) / s;
            let i = (((lx - first_x) / step).floor().max(0.0) as usize).min(n - 2);
            let ((ax, ay), (bx, by)) = (at(i), at(i + 1));
            let t = ((lx - ax) / (bx - ax).max(1e-6)).clamp(0.0, 1.0);
            let ly = (ay + (by - ay) * t) * s;
            for y in (ly.floor() as i32).max(0)..(base.ceil() as i32).min(self.height as i32) {
                let cover = ((y as f32 + 1.0 - ly).clamp(0.0, 1.0)) * (base - y as f32).clamp(0.0, 1.0);
                let fade = 1.0 - ((y as f32 - ceil) / (base - ceil).max(1.0)).clamp(0.0, 1.0) * 0.85;
                self.over(x, y, area.alpha(area.a * fade), cover);
            }
        }
        for i in 0..n - 1 {
            let ((ax, ay), (bx, by)) = (at(i), at(i + 1));
            if bx >= x0 {
                self.line(ax.max(x0), ay, bx, by, w, stroke);
            }
        }
    }

    /// An arc of a ring: centre, radius, thickness, from `start` turning
    /// `sweep` radians (clockwise on the screen, 0 to the right).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn arc(&mut self, cx: f32, cy: f32, radius: f32, w: f32, start: f32, sweep: f32, ink: Ink) {
        if sweep <= 0.0 {
            return;
        }
        let s = self.scale;
        let (cx, cy, r, half) = (cx * s, cy * s, radius * s, w * s / 2.0);
        let (lx, hx) = (((cx - r - half - 1.0).floor() as i32).max(0), ((cx + r + half + 1.0).ceil() as i32).min(self.width as i32));
        let (ly, hy) = (((cy - r - half - 1.0).floor() as i32).max(0), ((cy + r + half + 1.0).ceil() as i32).min(self.height as i32));
        let tau = std::f32::consts::TAU;
        for y in ly..hy {
            for x in lx..hx {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let d = ((dx * dx + dy * dy).sqrt() - r).abs() - half;
                let ring = (0.5 - d).clamp(0.0, 1.0);
                if ring <= 0.0 {
                    continue;
                }
                let along = (dy.atan2(dx) - start).rem_euclid(tau);
                // Smoothed ends: the distance past an end along the circle, in pixels.
                let past = if along <= sweep { 0.0 } else { (along - sweep).min(tau - along) * r };
                let end = (0.5 - past + 0.5).clamp(0.0, 1.0);
                self.over(x, y, ink, ring * end);
            }
        }
    }

    /// `text` with its baseline at `y`, `size` lengths high, against `x` as
    /// `align` says; its width in lengths.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn text(&mut self, x: f32, y: f32, size: f32, bold: bool, face: Face, text: &str, ink: Ink, align: Align) -> f32 {
        let Some(mask) = text_mask(text, (size * self.scale).round().max(6.0) as u32, bold, face) else { return 0.0 };
        let w = mask.width as f32;
        let left = match align {
            Align::Left => x * self.scale,
            Align::Right => x * self.scale - w,
            Align::Centre => x * self.scale - w / 2.0,
        }
        .round() as i32;
        let top = (y * self.scale).round() as i32 - mask.ascent as i32;
        for my in 0..mask.height {
            for mx in 0..mask.width {
                let c = mask.data[(my * mask.width + mx) as usize];
                if c > 0 {
                    // A touch heavier than the system draws it: light on dark reads thin.
                    let cover = (f32::from(c) / 255.0).powf(0.8);
                    self.over(left + mx as i32, top + my as i32, ink, cover);
                }
            }
        }
        w / self.scale
    }

    /// The width of `text` in lengths.
    pub(crate) fn measure(&self, size: f32, bold: bool, face: Face, text: &str) -> f32 {
        text_mask(text, (size * self.scale).round().max(6.0) as u32, bold, face).map_or(0.0, |m| m.width as f32 / self.scale)
    }
}

/// How far (pixels) a point at (px, py) from a box's centre is outside the
/// box of half sizes (hx, hy) with corners of radius r; negative inside.
fn round_box_distance(px: f32, py: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let (qx, qy) = (px.abs() - (hx - r), py.abs() - (hy - r));
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_covers_its_inside_and_smooths_its_edge() {
        let mut c = Canvas::new(20.0, 20.0, 1.0);
        c.fill(2.0, 2.0, 18.0, 18.0, 4.0, ink([255, 0, 0]));
        let px = c.rgba();
        assert_eq!(px[10 * 20 + 10], [255, 0, 0, 255]);
        assert_eq!(px[0], [0; 4]);
        // A corner pixel is partly covered.
        let corner = px[3 * 20 + 3][3];
        assert!(corner > 0 && corner < 255, "{corner}");
    }

    #[test]
    fn see_through_ink_lays_over_what_is_under() {
        let mut c = Canvas::new(4.0, 4.0, 1.0);
        c.fill(0.0, 0.0, 4.0, 4.0, 0.0, ink([0, 0, 255]).alpha(0.5));
        c.fill(0.0, 0.0, 4.0, 4.0, 0.0, ink([255, 0, 0]).alpha(0.5));
        let [r, _, b, a] = c.rgba()[5];
        assert_eq!(a, 191);
        assert!(r > b);
    }
}
