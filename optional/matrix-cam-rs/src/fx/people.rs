//! Effects around the person: the ship computer (the head alone on an old CRT), clones,
//! the secret witness, the privacy blur, winter (snow and a hat), hallelujah (rays and a
//! halo) and the VHS look. Ported from the Python filter's ShipComputer, Clones, Witness,
//! Privacy, Winter (with make_hat), Hallelujah and VHS, with the same constants, timing,
//! randomness and drawing order.
//!
//! The full-frame work (enlarging a quarter- or half-size picture back, the dimming,
//! blending and screening folded into it) is done in integers on reused buffers; the
//! results match PIL's to a level or so. Frame sizes are multiples of 4 (main.rs takes no
//! others), which those enlargements rely on to be exact.

use std::f32::consts::TAU;

use crate::canvas::{Filter, Gray, Image, Rgb, Rgba, lut1};
use crate::draw;
use crate::face::Head;
use crate::img::{Scratch, gaussian_blur, reduce};
use crate::rain::{Renderer, State};
use crate::rng::Rng;
use crate::text::{Font, TextMask};

// ---------------------------------------------------------------- shared helpers

/// getbbox() of the pixels above thr (as `point(v > thr -> 255).getbbox()`), no copy.
fn bbox_above(px: &[u8], w: usize, h: usize, thr: u8) -> Option<(usize, usize, usize, usize)> {
  let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
  for y in 0..h {
    let row = &px[y * w..(y + 1) * w];
    let Some(first) = row.iter().position(|&v| v > thr) else { continue };
    let last = row.iter().rposition(|&v| v > thr).unwrap();
    x0 = x0.min(first);
    x1 = x1.max(last + 1);
    y0 = y0.min(y);
    y1 = y + 1;
  }
  (x0 != usize::MAX).then_some((x0, y0, x1, y1))
}

/// ImageChops.multiply(img, m.crop((x0, y0, ...)) as RGB): every channel times the grey
/// m at the same place shifted by (x0, y0), PIL's truncating a * b / 255.
fn multiply_gray_at(img: &mut Rgb, m: &Gray, x0: usize, y0: usize) {
  for y in 0..img.h {
    let mrow = &m.px[(y0 + y) * m.w + x0..(y0 + y) * m.w + x0 + img.w];
    let row = &mut img.px[y * img.w * 3..(y + 1) * img.w * 3];
    for (p, &s) in row.chunks_exact_mut(3).zip(mrow) {
      let s = u32::from(s);
      for v in p {
        *v = (u32::from(*v) * s / 255) as u8;
      }
    }
  }
}

/// A bilinear enlargement by a whole factor K = 2 or 4 (PIL's BILINEAR when scaling up:
/// pixel centres aligned, edges clamped; for these factors its weights are exact eighths),
/// in integers on reused buffers: every source row is scaled horizontally once, then each
/// output row is interpolated between two of them and handed to a closure as bytes, which
/// folds the next operations (point, blend, screen) into the same pass. Exact for frame
/// sizes that are multiples of 4 (main.rs takes no others); otherwise cut to the frame.
struct UpK<const CH: usize, const K: usize> {
  sw: usize,
  sh: usize,
  /// the output rows wanted (sh * K at most)
  dh: usize,
  /// the source rows scaled horizontally, in units of 1/(2K)
  rows: Vec<u16>,
  row: Vec<u8>,
}

impl<const CH: usize, const K: usize> UpK<CH, K> {
  /// Output phase p (0..K) of a source pixel: the neighbour (-1 or +1) it leans to and the
  /// neighbour's weight in units of 1/(2K) (the pixel itself gets 2K minus that).
  const fn phase(p: usize) -> (isize, u16) {
    if 2 * p + 1 < K { (-1, (K - 2 * p - 1) as u16) } else { (1, (2 * p + 1 - K) as u16) }
  }

  /// From sw x sh to (at most) dw x dh.
  fn new(sw: usize, sh: usize, dw: usize, dh: usize) -> Self {
    assert!(K == 2 || K == 4);
    UpK { sw, sh, dh: dh.min(sh * K), rows: vec![0; sh * sw * K * CH], row: vec![0; dw.min(sw * K) * CH] }
  }

  /// src (sw x sh) enlarged; f(y, row) gets each output row.
  fn run(&mut self, src: &[u8], mut f: impl FnMut(usize, &[u8])) {
    let (sw, sh) = (self.sw, self.sh);
    let (n, k2) = (sw * K * CH, (2 * K) as u16);
    for y in 0..sh {
      let s = &src[y * sw * CH..(y + 1) * sw * CH];
      let o = &mut self.rows[y * n..(y + 1) * n];
      for x in 0..sw {
        for p in 0..K {
          let (d, wn) = Self::phase(p);
          let j = (x as isize + d).clamp(0, sw as isize - 1) as usize;
          for c in 0..CH {
            o[(x * K + p) * CH + c] = (k2 - wn) * u16::from(s[x * CH + c]) + wn * u16::from(s[j * CH + c]);
          }
        }
      }
    }
    // both passes: units of 1/(4K²), at most 255 * 64, a u16 still
    let (shift, half) = ((4 * K * K).trailing_zeros(), (2 * K * K) as u16);
    for y in 0..self.dh {
      let (i, (d, wn)) = (y / K, Self::phase(y % K));
      let j = (i as isize + d).clamp(0, sh as isize - 1) as usize;
      let (a, b) = (&self.rows[i * n..(i + 1) * n], &self.rows[j * n..(j + 1) * n]);
      let wa = k2 - wn;
      for ((o, &p), &q) in self.row.iter_mut().zip(a).zip(b) {
        *o = ((wa * p + wn * q + half) >> shift) as u8;
      }
      f(y, &self.row);
    }
  }
}

/// floor(v * 0.85) for v in 0..=255 (the effects' usual dimming point()), as a multiply.
#[inline]
fn dim85(v: u32) -> u32 {
  (v * 13927) >> 14
}

// ---------------------------------------------------------------- ship computer

#[derive(Clone, Copy, Debug, PartialEq)]
enum ShipState {
  Off,
  Opening,
  On,
  Closing,
}

/// "Ship computer" mode: instead of the whole picture only your head, cut out and
/// enlarged, floats on the dark glass of an old cool blue-white CRT: scanlines, a phosphor
/// glow, a faint flicker, a slow rolling band, dark rounded corners. The face detector
/// finds the head (its box smoothed over time, so the picture follows you calmly), the
/// person mask cuts it from the room and an oval ending under the chin drops the
/// shoulders. Switching on and off works like an old TV: the picture opens out of a bright
/// line, and collapses into one and then into a dot.
pub struct ShipComputer {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  pub on: bool,
  state: ShipState,
  t: f32,
  /// smoothed face box
  face: Option<[f32; 4]>,
  /// smoothed vertical shift that centres what is visible of the head
  dy: f32,
  /// the glass: scanlines, vignette and rounded corners (one grey, Python's RGB of it)
  screen: Gray,
  glass: Rgb,
  glow_lut: [u8; 256],
  band_lut: [u8; 256],
  /// the full screen while it opens or collapses (then scaled into the picture)
  scr: Rgb,
}

impl ShipComputer {
  /// head, hair to chin, of the screen height
  const HEAD: f32 = 0.80;
  /// cool blue-white phosphor
  const TINT: [f32; 3] = [0.82, 0.95, 1.12];
  /// how much colour goes
  const DESAT: f32 = 0.6;
  /// the dark screen around the head
  const GLASS: [u8; 3] = [6, 10, 16];
  /// brightness at the middle of a dark scanline
  const SCAN: f64 = 0.70;
  /// s: opening, collapsing
  const ON: f32 = 0.35;
  const OFF: f32 = 0.35;
  /// how fast the framing follows the face (per detection)
  const FOLLOW: f32 = 0.25;

  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> ShipComputer {
    // the glass: scanlines (soft, period 4 px, so they do not shimmer when scaled down),
    // a vignette and rounded corners; multiplied over the head, and the empty screen
    let mut screen = Gray::new(w, h);
    let (hw, hh) = (w as f64 / 2.0, h as f64 / 2.0);
    for y in 0..h {
      let ny = (y as f64 - hh) / hh;
      let scan = 1.0 - (1.0 - Self::SCAN) * (0.5 - 0.5 * (std::f64::consts::TAU * y as f64 / 4.0).cos());
      for x in 0..w {
        let nx = (x as f64 - hw) / hw;
        let vign = (1.0 - 0.32 * (nx * nx + ny * ny)).clamp(0.0, 1.0);
        let corners = ((1.0 - (nx.abs().powi(10) + ny.abs().powi(10))) * 14.0).clamp(0.0, 1.0);
        screen.px[y * w + x] = (scan * vign * corners * 255.0) as u8;
      }
    }
    let mut glass = Rgb::new(w, h);
    for (p, &s) in glass.px.chunks_exact_mut(3).zip(&screen.px) {
      for c in 0..3 {
        p[c] = (u32::from(Self::GLASS[c]) * u32::from(s) / 255) as u8;
      }
    }
    ShipComputer {
      w,
      h,
      dt: 1.0 / fps,
      rng,
      on: false,
      state: ShipState::Off,
      t: 0.0,
      face: None,
      dy: 0.0,
      screen,
      glass,
      glow_lut: lut1(|v| (v * 0.3).floor()),
      band_lut: lut1(|v| ((v * 1.12).floor() + 3.0).min(255.0)),
      scr: Rgb::new(0, 0),
    }
  }

  pub fn active(&self) -> bool {
    self.state != ShipState::Off
  }

  pub fn stop(&mut self) {
    self.on = false;
    self.state = ShipState::Off;
  }

  /// Python: ship.on = modes["ship"]; ship.step(face) — face: this frame's detection.
  pub fn step(&mut self, face: Option<[f32; 4]>) {
    if let Some(f) = face {
      self.face = Some(match self.face {
        None => f,
        Some(b) => std::array::from_fn(|i| b[i] + Self::FOLLOW * (f[i] - b[i])),
      });
    }
    self.t += self.dt;
    use ShipState::*;
    if self.on && matches!(self.state, Off | Closing) {
      (self.state, self.t) = (Opening, 0.0);
    } else if !self.on && matches!(self.state, On | Opening) {
      (self.state, self.t) = (Closing, 0.0);
    } else if self.state == Opening && self.t >= Self::ON {
      self.state = On;
    } else if self.state == Closing && self.t >= Self::OFF {
      self.state = Off;
    }
  }

  fn matrix(gain: f32) -> [f32; 12] {
    // out = TINT * gain * ((1 - DESAT) * rgb + DESAT * luma(rgb))
    let mut m = [0.0; 12];
    for (i, &k) in Self::TINT.iter().enumerate() {
      for (j, l) in [0.299, 0.587, 0.114].into_iter().enumerate() {
        m[4 * i + j] = k * gain * Self::DESAT * l;
      }
      m[4 * i + i] += k * gain * (1.0 - Self::DESAT);
    }
    m
  }

  /// img's region src (float box, may reach past the edges) scaled to size.
  fn grab<const CH: usize>(img: &Image<CH>, src: [f32; 4], size: (usize, usize)) -> Image<CH> {
    // (the head is enlarged, which resize_box does as the two-tap fixed point lerp)
    let resize = |im: &Image<CH>, b: [f32; 4]| im.resize_box(size.0, size.1, Filter::Bilinear, b);
    if src[0] >= 0.0 && src[1] >= 0.0 && src[2] <= img.w as f32 && src[3] <= img.h as f32 {
      return resize(img, src); // sub-pixel exact
    }
    let r = src.map(|v| v.round_ties_even() as i32); // black past the edge
    let crop = img.crop(r[0], r[1], r[2], r[3]);
    resize(&crop, [0.0, 0.0, crop.w as f32, crop.h as f32])
  }

  /// The full screen: the head on the glass, into out.
  fn screen_into(&mut self, out: &mut Rgb, raw: &Rgb, person: Option<&Gray>) {
    let (w, h) = (self.w as f32, self.h as f32);
    out.px.copy_from_slice(&self.glass.px);
    let Some([fx1, fy1, fx2, fy2]) = self.face else {
      return; // no face seen yet: an empty screen
    };
    let (fw, fh) = (fx2 - fx1, fy2 - fy1);
    let (top, bottom) = (fy1 - 0.68 * fh, fy2 + 0.12 * fh); // hair .. just under the chin
    let s = Self::HEAD * h / (bottom - top);
    if !(s.is_finite() && s > 0.0) {
      return;
    }
    let (cx, cy) = ((fx1 + fx2) / 2.0, (top + bottom) / 2.0);
    // the head lands in the middle of the screen; only the box around its oval is worked on
    let (rx, ry) = (0.66 * fw * s, 0.52 * (bottom - top) * s);
    let (x0, y0) = (((w / 2.0 - rx * 1.1) as i32).max(0), ((h / 2.0 - ry * 1.05) as i32).max(0));
    let (x1, y1) = (((w / 2.0 + rx * 1.1) as i32).min(self.w as i32), ((h / 2.0 + ry * 1.05) as i32).min(self.h as i32));
    if x1 - x0 < 8 || y1 - y0 < 8 {
      return;
    }
    let src = [
      cx + (x0 as f32 - w / 2.0) / s,
      cy + (y0 as f32 - h / 2.0) / s,
      cx + (x1 as f32 - w / 2.0) / s,
      cy + (y1 as f32 - h / 2.0) / s,
    ];
    let size = ((x1 - x0) as usize, (y1 - y0) as usize);
    let mut head = Self::grab(raw, src, size);
    let mut oval = Gray::new(size.0 / 4 + 1, size.1 / 4 + 1);
    let (ox, oy) = ((w / 2.0 - x0 as f32) / 4.0, (h / 2.0 - y0 as f32) / 4.0);
    draw::ellipse(&mut oval, [ox - rx / 4.0, oy - ry / 4.0, ox + rx / 4.0, oy + ry / 4.0], [255]);
    oval.blur(3.0);
    let mut alpha = oval.resize(size.0, size.1, Filter::Bilinear);
    if let Some(p) = person {
      alpha.multiply(&Self::grab(p, src, size));
    }
    head.convert_matrix(Self::matrix(0.95 * self.rng.uniform(0.95, 1.0))); // with a flicker
    // Centre what is really visible, the oval as the person mask cuts it (short hair, a
    // high collar), not the oval itself: shift it all vertically, smoothly, and clip
    // whatever the shift pushes past the edge.
    if let Some((_, v0, _, v1)) = bbox_above(&alpha.px, alpha.w, alpha.h, 40) {
      self.dy += 0.2 * (h / 2.0 - (y0 as f32 + (v0 + v1) as f32 / 2.0) - self.dy);
    }
    let dy = self.dy.round_ties_even() as i32;
    let (cut_top, cut_bottom) = ((-(y0 + dy)).max(0), (y1 + dy - self.h as i32).max(0));
    if size.1 as i32 - cut_top - cut_bottom < 8 {
      return;
    }
    if cut_top > 0 || cut_bottom > 0 {
      let (a, b) = (cut_top, size.1 as i32 - cut_bottom);
      head = head.crop(0, a, size.0 as i32, b);
      alpha = alpha.crop(0, a, size.0 as i32, b);
    }
    let (rw, rh) = (head.w, head.h);
    let (bx, by) = (x0, y0 + dy + cut_top);
    let mut region = out.crop(bx, by, x1, by + rh as i32);
    region.paste_masked(&head, 0, 0, &alpha);
    let mut glow = region.reduce(4);
    glow.blur(4.0);
    let mut glow = glow.resize(rw, rh, Filter::Bilinear);
    glow.point1(&self.glow_lut);
    region.add(&glow);
    multiply_gray_at(&mut region, &self.screen, bx as usize, by as usize);
    out.paste(&region, bx, by);
    // a slightly brighter band rolling slowly down the screen
    let band_y = (((self.t / 5.0) % 1.0) * (h + 80.0)) as i32 - 80;
    let (b0, b1) = (band_y.max(0) as usize, ((band_y + 60).min(self.h as i32)).max(0) as usize);
    if b1 > b0 {
      out.px[b0 * self.w * 3..b1 * self.w * 3].iter_mut().for_each(|v| *v = self.band_lut[*v as usize]);
    }
  }

  /// img: the picture as it would be without this mode (kept while it is off, replaced by
  /// the screen otherwise). raw: the camera frame; person: its mask.
  pub fn render(&mut self, img: &mut Rgb, raw: &Rgb, person: Option<&Gray>) {
    match self.state {
      ShipState::Off => return,
      ShipState::On => return self.screen_into(img, raw, person),
      _ => {}
    }
    let mut scr = std::mem::replace(&mut self.scr, Rgb::new(0, 0));
    if scr.size() != (self.w, self.h) {
      scr = Rgb::new(self.w, self.h);
    }
    self.screen_into(&mut scr, raw, person);
    let (w, h) = (self.w, self.h);
    let opening = self.state == ShipState::Opening;
    let k = (self.t / if opening { Self::ON } else { Self::OFF }).min(1.0);
    let (sx, sy) = if opening {
      (1.0, k.powf(0.7).max(0.004)) // a bright line opening up into the picture
    } else if k < 0.7 {
      (1.0, (1.0 - k / 0.7).max(0.004)) // closing: down to a line ..
    } else {
      ((1.0 - (k - 0.7) / 0.3).max(0.004), 0.004) // .. and the line down to a dot
    };
    let mut part = scr.resize(((w as f32 * sx) as usize).max(2), ((h as f32 * sy) as usize).max(2), Filter::Bilinear);
    let boost = 1.0 + 2.0 * (1.0 - sy); // squeezed light is brighter
    let lift = (60.0 * (1.0 - sy)).floor();
    part.point1(&lut1(|v| ((v * boost).floor() + lift).min(255.0)));
    img.fill([0, 0, 0]);
    img.paste(&part, ((w - part.w) / 2) as i32, ((h - part.h) / 2) as i32);
    self.scr = scr;
  }
}

// ---------------------------------------------------------------- hallelujah

/// "Hallelujah" (it finally works): warm golden rays fan out from behind your head, slowly
/// turning, and a glowing golden halo hovers over it, bobbing gently. ~5.5 s.
pub struct Hallelujah {
  w: usize,
  h: usize,
  dt: f32,
  t: Option<f32>,
  halo_mask: Gray,
  halo_rgb: Rgb,
  /// halo_mask faded, this frame
  mask: Gray,
  /// the light at quarter size, and its enlargement
  light: Gray,
  up: UpK<1, 4>,
}

impl Hallelujah {
  const IN: f32 = 0.7;
  const HOLD: f32 = 3.8;
  const OUT: f32 = 1.0;
  const RAYS: f32 = 14.0;
  const GOLD: [u8; 3] = [255, 214, 120];
  const Q: usize = 4;

  /// (nothing in it is random: the rng only keeps the signature of the others)
  pub fn new(w: usize, h: usize, fps: f32, _rng: Rng) -> Hallelujah {
    let (qw, qh) = (w / Self::Q, h / Self::Q);
    Hallelujah {
      w,
      h,
      dt: 1.0 / fps,
      t: None,
      halo_mask: Gray::new(0, 0),
      halo_rgb: Rgb::new(0, 0),
      mask: Gray::new(0, 0),
      light: Gray::new(qw, qh),
      up: UpK::new(qw, qh, w, h),
    }
  }

  pub fn active(&self) -> bool {
    self.t.is_some()
  }

  pub fn stop(&mut self) {
    self.t = None;
  }

  /// Python: halo.trigger(track.head(person)).
  pub fn trigger(&mut self, head: Head) {
    self.t = Some(0.0);
    let fw = head.fw;
    // the halo: a thin golden ring seen from a little above, with a soft glow
    let (w, h) = ((1.3 * fw) as usize + 40, (0.4 * fw) as usize + 40);
    let mut ring = Gray::new(w, h);
    draw::ellipse_outline(&mut ring, [20.0, 20.0, (w - 20) as f32, (h - 20) as f32], [255], 4.max((0.075 * fw) as i32) as f32);
    let mut glow = ring.clone();
    glow.blur(8.0);
    glow.point1(&lut1(|v| (v * 2.6).floor().min(255.0)));
    glow.lighter(&ring);
    self.halo_mask = glow;
    let mut rgb = Rgb::filled(w, h, Self::GOLD);
    rgb.composite(&Rgb::filled(w, h, [255, 246, 205]), &ring);
    self.halo_rgb = rgb;
    self.mask = Gray::new(w, h);
  }

  pub fn step(&mut self) {
    if let Some(t) = self.t {
      let t = t + self.dt;
      self.t = (t < Self::IN + Self::HOLD + Self::OUT).then_some(t);
    }
  }

  fn env(&self) -> f32 {
    let t = self.t.unwrap_or(0.0);
    let e = if t < Self::IN {
      t / Self::IN
    } else if t < Self::IN + Self::HOLD {
      1.0
    } else {
      1.0 - (t - Self::IN - Self::HOLD) / Self::OUT
    };
    e.clamp(0.0, 1.0)
  }

  /// The rays on the background (behind the person); bg in place.
  pub fn rays(&mut self, bg: &mut Rgb, head: Head) {
    let Some(t) = self.t else { return };
    let (e, q) = (self.env(), Self::Q as f32);
    let (cx, cy) = (head.cx / q, (head.top + 0.55 * head.fh) / q);
    let (fall, core_r) = (0.5 * self.h as f32 / q, 0.14 * self.h as f32 / q);
    let (qw, qh) = (self.light.w, self.light.h);
    let turn = t * 0.45;
    for y in 0..qh {
      let dy = y as f32 - cy;
      for x in 0..qw {
        let dx = x as f32 - cx;
        let (ang, r) = (dy.atan2(dx), dx.hypot(dy));
        let v = (0.5 + 0.5 * (Self::RAYS * ang + turn).cos()).powi(5) * (-r / fall).exp();
        let core = (-(r / core_r).powi(2)).exp(); // a bright glow right behind the head
        self.light.px[y * qw + x] = ((e * (v + 0.7 * core + 0.06)).clamp(0.0, 1.0) * 255.0) as u8;
      }
    }
    // a light wall would swallow them: dimmed (int(v * (1 - 0.3 e)), in 16-bit fixed
    // point), then screened with the light in gold (int(l * GOLD / 255) per channel)
    let dim = ((1.0 - 0.3 * e) * 65536.0).ceil() as u32;
    let gold = Self::GOLD.map(u32::from);
    let w = self.w;
    self.up.run(&self.light.px, |y, row| {
      let out = &mut bg.px[y * w * 3..(y + 1) * w * 3];
      for (p, &l) in out.chunks_exact_mut(3).zip(row) {
        let l = u32::from(l);
        for c in 0..3 {
          let (a, b) = ((u32::from(p[c]) * dim) >> 16, l * gold[c] / 255);
          p[c] = (255 - (255 - a) * (255 - b) / 255) as u8;
        }
      }
    });
  }

  /// The halo over the head, in front; img in place.
  pub fn halo(&mut self, img: &mut Rgb, head: Head) {
    let Some(t) = self.t else { return };
    let e = self.env();
    let y = head.top - 0.02 * head.fh + 0.03 * head.fh * (t * 2.2).sin();
    let fade = lut1(|v| (v * e).floor());
    for (o, &v) in self.mask.px.iter_mut().zip(&self.halo_mask.px) {
      *o = fade[v as usize];
    }
    let (mw, mh) = (self.mask.w as f32, self.mask.h as f32);
    img.paste_masked(&self.halo_rgb, (head.cx - mw / 2.0) as i32, (y - mh / 2.0) as i32, &self.mask);
  }
}

// ---------------------------------------------------------------- privacy

/// The whole picture blurred beyond recognition, at once (someone walked in behind you);
/// it comes back with a short fade. A filter: Clear all leaves it alone.
pub struct Privacy {
  w: usize,
  h: usize,
  dt: f32,
  pub on: bool,
  level: f32,
  // blur_image(img, BLUR) on reused buffers: quarter size, blurred, enlarged
  small: Vec<u8>,
  sums: Vec<u32>,
  scratch: Scratch,
  up: UpK<3, 4>,
}

impl Privacy {
  const BLUR: f32 = 70.0;
  /// s
  const OFF: f32 = 0.3;

  /// (Python: Privacy(fps); the size is for the reused buffers)
  pub fn new(w: usize, h: usize, fps: f32) -> Privacy {
    let (qw, qh) = (w.div_ceil(4), h.div_ceil(4));
    Privacy {
      w,
      h,
      dt: 1.0 / fps,
      on: false,
      level: 0.0,
      small: vec![0; qw * qh * 3],
      sums: Vec::new(),
      scratch: Scratch::default(),
      up: UpK::new(qw, qh, w, h),
    }
  }

  pub fn active(&self) -> bool {
    self.on || self.level > 0.0
  }

  /// (not in Python, where Clear all leaves this filter alone)
  pub fn stop(&mut self) {
    self.on = false;
    self.level = 0.0;
  }

  pub fn step(&mut self) {
    self.level = if self.on { 1.0 } else { (self.level - self.dt / Self::OFF).max(0.0) };
  }

  pub fn render(&mut self, img: &mut Rgb) {
    let (w, h) = (self.w, self.h);
    let (qw, qh) = (w.div_ceil(4), h.div_ceil(4));
    reduce::<3>(&img.px, w, h, 4, &mut self.small, &mut self.sums);
    gaussian_blur::<3>(&mut self.small, qw, qh, Self::BLUR / 4.0, &mut self.scratch);
    let level = self.level;
    self.up.run(&self.small, |y, row| {
      // blurred.point(dim): int(v * 0.85)
      let out = &mut img.px[y * w * 3..(y + 1) * w * 3];
      if level >= 1.0 {
        for (o, &v) in out.iter_mut().zip(row) {
          *o = dim85(u32::from(v)) as u8;
        }
      } else {
        // Image.blend(img, blurred, level), PIL's truncation
        for (o, &v) in out.iter_mut().zip(row) {
          let (a, b) = (f32::from(*o), dim85(u32::from(v)) as f32);
          *o = (a + level * (b - a)) as u8;
        }
      }
    });
  }
}

// ---------------------------------------------------------------- winter

/// A red winter hat with a white fur brim and a pompom on a tip flopping to the right,
/// RGBA, width px wide; returns (hat, y of the middle of the brim).
pub fn make_hat(width: f32) -> (Rgba, f32) {
  const W: usize = 400;
  const H: usize = 330;
  let mut img = Rgba::new(W, H);
  let (red, dark, white, shade) = ([205, 25, 35, 255], [150, 12, 25, 255], [250, 250, 250, 255], [205, 210, 220, 255]);
  let p = |pts: &[(i32, i32)]| pts.iter().map(|&(x, y)| (x as f32, y as f32)).collect::<Vec<_>>();
  draw::polygon(&mut img, &p(&[(48, 258), (352, 258), (300, 120), (262, 62), (205, 40), (150, 70)]), red); // the cone
  draw::polygon(&mut img, &p(&[(262, 62), (300, 120), (352, 258), (290, 258), (255, 130)]), dark); // its shaded side
  draw::polygon(&mut img, &p(&[(205, 40), (262, 62), (318, 92), (345, 140), (322, 150), (300, 118), (258, 92)]), red); // the tip
  draw::polygon(&mut img, &p(&[(300, 118), (322, 150), (345, 140), (330, 160)]), dark);
  for x in (26..378).step_by(14) {
    // the fluffy brim: overlapping blobs
    let x = x as f32;
    draw::ellipse(&mut img, [x - 20.0, 232.0, x + 20.0, 300.0], shade);
    draw::ellipse(&mut img, [x - 18.0, 226.0, x + 18.0, 290.0], white);
  }
  draw::ellipse(&mut img, [310.0, 125.0, 380.0, 195.0], shade); // the pompom
  draw::ellipse(&mut img, [310.0, 121.0, 374.0, 185.0], white);
  let s = width / W as f32;
  let (nw, nh) = (((W as f32 * s) as usize).max(1), ((H as f32 * s) as usize).max(1));
  (img.resize(nw, nh, Filter::Lanczos), 262.0 * s)
}

/// One layer of snow flakes.
struct Flakes {
  x: Vec<f32>,
  y: Vec<f32>,
  r: Vec<f32>,
  v: Vec<f32>,
  ph: Vec<f32>,
}

/// Winter: snow falling behind you (and a few bigger flakes in front, closer to the
/// camera) and a red winter hat that drops onto your head and stays on it. Stays on until
/// picked again; then the snow stops and falls out and the hat flies off.
pub struct Winter {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  pub on: bool,
  was_on: bool,
  t: f32,
  /// 0 = off above the frame .. 1 = on the head
  hat_k: f32,
  back: Flakes,
  front: Flakes,
  /// the hat (colour, alpha), the brim's y in it, and the face width it was made for
  hat: Option<(Rgb, Gray)>,
  brim: f32,
  hat_fw: f32,
  /// the flakes that fell out this frame
  gone: Vec<usize>,
}

impl Winter {
  /// flakes
  const BACK: usize = 260;
  const FRONT: usize = 50;
  /// s for the hat to drop on (and to fly off)
  const DROP: f32 = 0.45;

  pub fn new(w: usize, h: usize, fps: f32, mut rng: Rng) -> Winter {
    let back = Self::flakes(&mut rng, w, h, Self::BACK, 1.5, 3.5);
    let front = Self::flakes(&mut rng, w, h, Self::FRONT, 4.0, 7.0);
    let gone = Vec::with_capacity(Self::BACK);
    Winter { w, h, dt: 1.0 / fps, rng, on: false, was_on: false, t: 0.0, hat_k: 0.0, back, front, hat: None, brim: 0.0, hat_fw: 0.0, gone }
  }

  fn flakes(rng: &mut Rng, w: usize, h: usize, n: usize, r0: f32, r1: f32) -> Flakes {
    let r: Vec<f32> = (0..n).map(|_| rng.uniform(r0, r1)).collect();
    let x = (0..n).map(|_| rng.uniform(0.0, w as f32)).collect();
    let v = r.iter().map(|&r| (0.035 + 0.025 * r) * h as f32).collect();
    let ph = (0..n).map(|_| rng.uniform(0.0, TAU)).collect();
    // out of the picture till on
    Flakes { x, y: vec![h as f32 + 20.0; n], r, v, ph }
  }

  pub fn active(&self) -> bool {
    let lim = self.h as f32 + 10.0;
    self.on || self.hat_k > 0.0 || [&self.back, &self.front].iter().any(|f| f.y.iter().any(|&y| y < lim))
  }

  pub fn stop(&mut self) {
    self.on = false;
    self.hat_k = 0.0;
    self.was_on = false; // step() skips while inactive: the next on must still be a fresh snowfall
    let out = self.h as f32 + 20.0;
    self.back.y.fill(out);
    self.front.y.fill(out);
  }

  pub fn step(&mut self) {
    if !self.active() {
      return;
    }
    let (dt, h, w) = (self.dt, self.h as f32, self.w as f32);
    self.t += dt;
    let (on, t, rng, gone) = (self.on, self.t, &mut self.rng, &mut self.gone);
    if self.on && !self.was_on {
      // switched on: a fresh snowfall from above the frame
      for f in [&mut self.back, &mut self.front] {
        f.y.iter_mut().for_each(|y| *y = rng.uniform(-h, 0.0));
        f.x.iter_mut().for_each(|x| *x = rng.uniform(0.0, w));
      }
    }
    self.was_on = self.on;
    for f in [&mut self.back, &mut self.front] {
      for i in 0..f.y.len() {
        f.y[i] += f.v[i] * dt;
        f.x[i] += (t * 1.1 + f.ph[i]).sin() * 0.03 * h * dt; // drifting
      }
      if on {
        // while on, flakes that fell out start again at the top
        gone.clear();
        gone.extend((0..f.y.len()).filter(|&i| f.y[i] > h + 10.0));
        for &i in gone.iter() {
          f.y[i] = rng.uniform(-40.0, -5.0);
        }
        for &i in gone.iter() {
          f.x[i] = rng.uniform(0.0, w);
        }
      }
    }
    self.hat_k = if self.on { (self.hat_k + dt / Self::DROP).min(1.0) } else { (self.hat_k - dt / Self::DROP).max(0.0) };
  }

  fn draw(img: &mut Rgb, f: &Flakes, lim: f32, colour: [u8; 3]) {
    for i in 0..f.y.len() {
      if f.y[i] < lim {
        let (x, y, r) = (f.x[i], f.y[i], f.r[i]);
        draw::ellipse(img, [x - r, y - r, x + r, y + r], colour);
      }
    }
  }

  pub fn snow_behind(&mut self, bg: &mut Rgb) {
    Self::draw(bg, &self.back, self.h as f32 + 10.0, [222, 228, 240]); // farther: a touch greyer
  }

  pub fn front_and_hat(&mut self, img: &mut Rgb, head: Head) {
    if self.hat_k > 0.0 {
      let Head { cx, top, fw, fh } = head;
      if self.hat.is_none() || (fw - self.hat_fw).abs() > 0.08 * fw {
        // remade only when the head size changes
        let (hat, brim) = make_hat(1.45 * fw);
        self.hat = Some((hat.rgb(), hat.alpha()));
        (self.brim, self.hat_fw) = (brim, fw);
      }
      let (rgb, alpha) = self.hat.as_ref().unwrap();
      let mut y = top + 0.55 * fh - self.brim; // the brim low on the forehead
      y -= (1.0 - self.hat_k).powi(2) * (y + rgb.h as f32); // dropping in from above the frame / flying off
      img.paste_masked(rgb, (cx - rgb.w as f32 / 2.0) as i32, y as i32, alpha);
    }
    Self::draw(img, &self.front, self.h as f32 + 10.0, [245, 248, 255]);
  }
}

// ---------------------------------------------------------------- clones

/// A clone as it is cut from one frame: the person's box of the camera frame and of its
/// mask, both scaled by SCALE, and the box (frame pixels).
struct Cut {
  rgb: Rgb,
  alpha: Gray,
  bx: [usize; 4],
}

/// Clones: two copies of you build up left and right behind you, a little smaller (farther
/// back) and a moment late, like echoes: they move as you did a quarter and half a second
/// ago. Green as they materialise, almost natural while they stay; then they fall apart
/// top-down into digital rain. ~5.5 s.
pub struct Clones {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  t: Option<f32>,
  /// The last 16 frames while running (Python's deque of (camera, person mask)), a ring
  /// with n of them filled, the next one going to next. Each is kept as the clone cut from
  /// it, scaled, cut once when it comes: the cut depends only on that frame, and so the
  /// two clones (and the next frames) share it instead of each scaling a full frame
  /// (~1 MB a frame instead of 3.6).
  past: Vec<Option<Cut>>,
  n: usize,
  next: usize,
  small: Vec<u8>,
  sums: Vec<u32>,
  /// a clone's colours, tinted
  rgb: Rgb,
}

impl Clones {
  /// (offset of the frame width, delay in frames)
  const CLONES: [(f32, usize); 2] = [(-0.3, 8), (0.3, 15)];
  const SCALE: f32 = 0.86;
  const IN: f32 = 0.7;
  const HOLD_TO: f32 = 3.8;
  const OUT: f32 = 1.4;
  /// deque(maxlen=16)
  const KEEP: usize = 16;

  /// (Python also gets the rain State and Renderer here; in Rust render() takes them.)
  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> Clones {
    let past = (0..Self::KEEP).map(|_| None).collect();
    let small = vec![0; w.div_ceil(4) * h.div_ceil(4)];
    Clones { w, h, dt: 1.0 / fps, rng, t: None, past, n: 0, next: 0, small, sums: Vec::new(), rgb: Rgb::new(0, 0) }
  }

  pub fn active(&self) -> bool {
    self.t.is_some()
  }

  pub fn stop(&mut self) {
    self.t = None;
    (self.n, self.next) = (0, 0);
    self.past.iter_mut().for_each(|p| *p = None);
  }

  pub fn trigger(&mut self) {
    self.t = Some(0.0);
  }

  pub fn step(&mut self) {
    if let Some(t) = self.t {
      let t = t + self.dt;
      self.t = Some(t);
      if t >= Self::HOLD_TO + Self::OUT {
        self.stop();
      }
    }
  }

  /// The clone of one frame: the box of its person mask (reduce(4), > 60), the camera and
  /// the mask in it scaled by SCALE; None when there is no person or too little of one.
  fn cut(&mut self, cam: &Rgb, mask: &Gray) -> Option<Cut> {
    let (w, h) = (self.w, self.h);
    reduce::<1>(&mask.px, w, h, 4, &mut self.small, &mut self.sums);
    let (b0, b1, b2, b3) = bbox_above(&self.small, w.div_ceil(4), h.div_ceil(4), 60)?;
    let bx = [b0 * 4, b1 * 4, (b2 * 4).min(w), (b3 * 4).min(h)];
    let (sw, sh) = (((bx[2] - bx[0]) as f32 * Self::SCALE) as usize, ((bx[3] - bx[1]) as f32 * Self::SCALE) as usize);
    if sw < 8 || sh < 8 {
      return None;
    }
    let fb = bx.map(|v| v as f32);
    Some(Cut { rgb: cam.resize_box(sw, sh, Filter::Bilinear, fb), alpha: mask.resize_box(sw, sh, Filter::Bilinear, fb), bx })
  }

  /// The clones on the background (behind the person); bg in place. raw: the camera
  /// frame, person: its mask; st/ren: the rain they fall apart into.
  pub fn render(&mut self, bg: &mut Rgb, raw: &Rgb, person: &Gray, st: &mut State, ren: &Renderer) {
    let Some(t) = self.t else { return };
    let w = self.w;
    // past.append((raw, person))
    let cut = self.cut(raw, person);
    self.past[self.next] = cut;
    self.next = (self.next + 1) % Self::KEEP;
    self.n = (self.n + 1).min(Self::KEEP);
    for (off, delay) in Self::CLONES {
      // past[max(0, len(past) - 1 - delay)]
      let i = (self.next + Self::KEEP - 1 - delay.min(self.n - 1)) % Self::KEEP;
      let Some(c) = &self.past[i] else { continue };
      let ([b0, _, b2, b3], sw, sh) = (c.bx, c.rgb.w, c.rgb.h);
      let x = (b0 as f32 + (b2 - b0 - sw) as f32 / 2.0 + off * w as f32) as i32;
      let y = b3 as i32 - sh as i32; // standing on the same floor, so farther back
      let (g, a);
      let mut wipe = 0;
      if t < Self::IN {
        // materialising: green and flickering in
        (g, a) = (1.0 - 0.7 * t / Self::IN, (t / Self::IN) * (0.7 + 0.3 * self.rng.random()));
      } else if t < Self::HOLD_TO {
        (g, a) = (0.3, 0.95);
      } else {
        // falling apart: wiped away from the top, drops of rain where it goes
        let u = (t - Self::HOLD_TO) / Self::OUT;
        (g, a) = (0.3 + 0.7 * (2.0 * u).min(1.0), 0.95);
        wipe = ((u * 1.15 * sh as f32) as usize).min(sh); // alpha.paste(0, (0, 0, sw, front))
        Self::rain(&mut self.rng, x, x + sw as i32, st, ren);
      }
      // rgb = Renderer.tint(rgb, g) (on a copy in a reused buffer) ...
      self.rgb.px.clear();
      self.rgb.px.extend_from_slice(&c.rgb.px);
      (self.rgb.w, self.rgb.h) = (sw, sh);
      super::tint(&mut self.rgb, g);
      // ... .point(int(v * 0.85)), alpha.point(int(v * a)), bg.paste(rgb, (x, y), alpha)
      paste_dimmed(bg, &self.rgb, &c.alpha, x, y, a, wipe);
    }
  }

  fn rain(rng: &mut Rng, x0: i32, x1: i32, st: &mut State, ren: &Renderer) {
    let (ox, cw) = (ren.ox as i32, ren.cw as i32);
    let (c0, c1) = ((x0 - ox).div_euclid(cw).max(0), (x1 - ox).div_euclid(cw).min(st.cols as i32 - 1));
    if c0 > c1 {
      return; // the clone is off the rain grid (the person far to one side)
    }
    for _ in 0..3 {
      st.add_fast_drop(rng.integers(c0, c1 + 1) as usize);
    }
  }
}

/// bg.paste(rgb.point(int(v * 0.85)), (x, y), alpha.point(int(v * a))) with alpha's top
/// `wipe` rows cleared: the end of a clone's drawing in one pass.
fn paste_dimmed(bg: &mut Rgb, rgb: &Rgb, alpha: &Gray, x: i32, y: i32, a: f32, wipe: usize) {
  let fade = lut1(|v| if a < 1.0 { (v * a).floor() } else { v });
  let (x0, x1) = (x.max(0), (x + rgb.w as i32).min(bg.w as i32));
  let (y0, y1) = ((y + wipe as i32).max(0), (y + rgb.h as i32).min(bg.h as i32));
  if x0 >= x1 || y0 >= y1 {
    return;
  }
  let mul = |p: u32, q: u32| {
    let t = p * q + 128; // a * b / 255, rounded, as the toolkit's paste
    (t + (t >> 8)) >> 8
  };
  let n = (x1 - x0) as usize;
  for yy in y0..y1 {
    let (sy, sx) = ((yy - y) as usize, (x0 - x) as usize);
    let m = &alpha.px[sy * alpha.w + sx..sy * alpha.w + sx + n];
    let src = &rgb.px[(sy * rgb.w + sx) * 3..(sy * rgb.w + sx + n) * 3];
    let dst = &mut bg.px[(yy as usize * bg.w + x0 as usize) * 3..(yy as usize * bg.w + x1 as usize) * 3];
    for ((d, s), &m) in dst.chunks_exact_mut(3).zip(src.chunks_exact(3)).zip(m) {
      let m = u32::from(fade[m as usize]);
      if m == 0 {
        continue;
      }
      for c in 0..3 {
        d[c] = (mul(dim85(u32::from(s[c])), m) + mul(u32::from(d[c]), 255 - m)).min(255) as u8;
      }
    }
  }
}

// ---------------------------------------------------------------- secret witness

/// Secret witness, as on the news: your face pixelated into big blocks (following you,
/// the face detector runs on every frame meanwhile) and a caption at the bottom. Stays on
/// until picked again.
pub struct Witness {
  w: usize,
  h: usize,
  pub on: bool,
  caption: TextMask,
  /// the caption's getbbox(), in whole pixels like PIL's
  cap_box: [i32; 4],
}

impl Witness {
  const CAPTION: &'static str = "UTAJENÝ SVĚDEK";

  pub fn new(w: usize, h: usize) -> Witness {
    let font = Font::load((0.045 * h as f32).round_ties_even(), &["Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold"]);
    let cap_box = font.bbox(Self::CAPTION).map(|v| v.round() as i32);
    Witness { w, h, on: false, caption: font.mask(Self::CAPTION, 0), cap_box }
  }

  pub fn active(&self) -> bool {
    self.on
  }

  /// (not in Python, where Clear all switches the mode off)
  pub fn stop(&mut self) {
    self.on = false;
  }

  pub fn render(&mut self, img: &mut Rgb, head: Head) {
    let (w, h) = (self.w as i32, self.h as i32);
    let Head { cx, top, fw, fh } = head;
    // the head with the hair, as an oval of big blocks
    let (bw, bh) = (1.5 * fw, 1.75 * fh);
    let (x0, y0) = ((cx - bw / 2.0) as i32, (top + 0.45 * fh - bh / 2.0 + 0.25 * fh) as i32);
    let (x1, y1) = ((x0 as f32 + bw) as i32, (y0 as f32 + bh) as i32);
    let (x0, y0, x1, y1) = (x0.max(0), y0.max(0), x1.min(w), y1.min(h));
    if x1 - x0 > 8 && y1 - y0 > 8 {
      let crop = img.crop(x0, y0, x1, y1);
      let block = 10.max((fw / 6.0) as usize);
      let small = crop.resize((crop.w / block).max(1), (crop.h / block).max(1), Filter::Box);
      let mosaic = small.resize(crop.w, crop.h, Filter::Nearest);
      let mut oval = Gray::new(crop.w, crop.h);
      draw::ellipse(&mut oval, [0.0, 0.0, (crop.w - 1) as f32, (crop.h - 1) as f32], [255]);
      img.paste_masked(&mosaic, x0, y0, &oval);
    }
    // the caption
    let [l, t, r, b] = self.cap_box;
    let (pw, ph) = ((0.02 * h as f32).round_ties_even() as i32, (0.012 * h as f32).round_ties_even() as i32);
    let (bx, by) = ((w - (r - l)).div_euclid(2) - pw, (0.84 * h as f32) as i32);
    draw::rectangle(img, [bx as f32, by as f32, (bx + (r - l) + 2 * pw) as f32, (by + (b - t) + 2 * ph) as f32], [15, 15, 18]);
    let c = [245, 245, 245];
    self.caption.draw(img, (bx + pw - l) as f32, (by + ph - t) as f32, c, c);
  }
}

// ---------------------------------------------------------------- VHS

/// Today as the camcorder shows it, time.strftime("%d.%m.%Y %H:%M") in local time.
fn camcorder_date() -> String {
  // SAFETY: time() with a null pointer only returns the time; localtime_r fills our tm
  let tm = unsafe {
    let t = libc::time(std::ptr::null_mut());
    let mut tm: libc::tm = std::mem::zeroed();
    libc::localtime_r(&t, &mut tm);
    tm
  };
  format!("{:02}.{:02}.{} {:02}:{:02}", tm.tm_mday, tm.tm_mon + 1, tm.tm_year + 1900, tm.tm_hour, tm.tm_min)
}

/// np.roll(row, s) for a row of RGB pixels: out[x] = in[(x - s) mod W].
fn roll(row: &mut [u8], s: i32) {
  let n = row.len() / 3;
  let s = s.rem_euclid(n as i32) as usize;
  row.rotate_right(s * 3);
}

/// VHS look, for the whole picture (effects included): soft, the colour bleeding and
/// slipping sideways off the picture, faded warm colours with lifted blacks, grain, faint
/// scanlines, the jittery tracking band at the bottom and now and then a line tearing
/// across; "▶ PLAY" and the date like an old camcorder. Done at half resolution, which is
/// about what tape had anyway. An on/off mode: Clear all switches it off.
#[allow(clippy::upper_case_acronyms)]
pub struct VHS {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  pub on: bool,
  /// half size
  sw: usize,
  sh: usize,
  /// the colour matrix in 12-bit fixed point (the offsets with the rounding in them)
  grade: [i32; 12],
  grain: Vec<Gray>,
  screen: Gray,
  font: Font,
  play: TextMask,
  date: String,
  date_mask: TextMask,
  tear: i32,
  tear_y: usize,
  t: f32,
  // reused buffers: Y, Cb and Cr of the half-size picture, a narrowed chroma row, the
  // half-size result, its enlargement back to full size
  yp: Vec<u8>,
  cb: Vec<u8>,
  cr: Vec<u8>,
  narrow: Vec<u8>,
  half: Rgb,
  up: UpK<3, 2>,
}

impl VHS {
  pub fn new(w: usize, h: usize, fps: f32, mut rng: Rng) -> VHS {
    let (sw, sh) = (w / 2, h / 2);
    // one colour matrix: a fifth of the colour gone, then faded and warm (blacks lifted to
    // 18, white rolled off to 225, a touch of red, less blue)
    let k = (225.0 - 18.0) / 255.0;
    let mut m = [0.0f64; 12];
    for (i, d) in [6.0, 0.0, -8.0].into_iter().enumerate() {
      for (j, l) in [0.299, 0.587, 0.114].into_iter().enumerate() {
        m[4 * i + j] = k * 0.2 * l;
      }
      m[4 * i + i] += k * 0.8;
      m[4 * i + 3] = 18.0 + d + 0.5; // (+0.5: convert() rounds)
    }
    let grade = m.map(|v| (v * 4096.0).round() as i32);
    // grain (a few frames to cycle through) and the scanlines with a soft vignette
    let grain = (0..6).map(|_| Gray::from_vec(sw, sh, (0..sw * sh).map(|_| rng.integers(0, 26) as u8).collect())).collect();
    let mut screen = Gray::new(sw, sh);
    let (hw, hh) = (sw as f32 / 2.0, sh as f32 / 2.0);
    for y in 0..sh {
      let ny = (y as f32 - hh) / hh;
      for x in 0..sw {
        let nx = (x as f32 - hw) / hw;
        let v = (1.0 - 0.18 * (y % 2) as f32) * (1.0 - 0.22 * (nx * nx + ny * ny)).clamp(0.0, 1.0);
        screen.px[y * sw + x] = (v * 255.0) as u8;
      }
    }
    let font = Font::load((0.05 * h as f32).round_ties_even(), &["DejaVu Sans Mono:bold", "Noto Sans Mono:bold"]);
    let play = font.mask("▶ PLAY", 0);
    VHS {
      w,
      h,
      dt: 1.0 / fps,
      rng,
      on: false,
      sw,
      sh,
      grade,
      grain,
      screen,
      font,
      play,
      date: String::new(),
      date_mask: TextMask { fill: Gray::new(0, 0), stroke: None, x0: 0, y0: 0 },
      tear: 0,
      tear_y: 0,
      t: 0.0,
      yp: vec![0; sw * sh],
      cb: vec![0; sw * sh],
      cr: vec![0; sw * sh],
      narrow: vec![0; sw / 5 + 1],
      half: Rgb::new(sw, sh),
      up: UpK::new(sw, sh, w, h),
    }
  }

  pub fn active(&self) -> bool {
    self.on
  }

  /// (not in Python, where Clear all switches the mode off)
  pub fn stop(&mut self) {
    self.on = false;
  }

  /// Tape keeps little colour detail: a chroma plane smeared sideways (resized to a fifth
  /// of the width with BOX and back with BILINEAR) and slipped a bit right
  /// (ImageChops.offset(.., 3, 0), with wrap-around).
  fn smear(plane: &mut [u8], w: usize, h: usize, narrow: &mut [u8]) {
    let nw = w / 5;
    if nw * 5 != w {
      // not a whole fifth: the general resampling
      let g = Gray::from_vec(w, h, plane.to_vec()).resize(nw, h, Filter::Box).resize(w, h, Filter::Bilinear);
      for (src, dst) in g.px.chunks_exact(w).zip(plane.chunks_exact_mut(w)) {
        for (x, &v) in src.iter().enumerate() {
          dst[(x + 3) % w] = v;
        }
      }
      return;
    }
    for row in plane.chunks_exact_mut(w) {
      for (n, blk) in narrow.iter_mut().zip(row.chunks_exact(5)) {
        *n = ((blk.iter().map(|&v| u32::from(v)).sum::<u32>() + 2) / 5) as u8;
      }
      // x5 bilinear: the phases lean on the left/right neighbour by 4, 2, 0, 2, 4 tenths
      for j in 0..nw {
        let (l, c, r) = (u32::from(narrow[j.saturating_sub(1)]), u32::from(narrow[j]), u32::from(narrow[(j + 1).min(nw - 1)]));
        for (p, (nb, k)) in [(l, 4), (l, 2), (c, 0), (r, 2), (r, 4)].into_iter().enumerate() {
          row[(5 * j + p + 3) % w] = (((10 - k) * c + k * nb + 5) / 10) as u8;
        }
      }
    }
  }

  pub fn render(&mut self, img: &mut Rgb) {
    let (w, h, sw, sh) = (self.w, self.h, self.sw, self.sh);
    self.t += self.dt;
    // small = img.reduce(2); small.convert("YCbCr").split(), in 16-bit fixed point
    for y in 0..sh {
      let (r0, r1) = (&img.px[2 * y * w * 3..(2 * y + 1) * w * 3], &img.px[(2 * y + 1) * w * 3..(2 * y + 2) * w * 3]);
      let row = y * sw..(y + 1) * sw;
      let (yo, cbo, cro) = (&mut self.yp[row.clone()], &mut self.cb[row.clone()], &mut self.cr[row]);
      for x in 0..sw {
        let (a, b) = (&r0[6 * x..6 * x + 6], &r1[6 * x..6 * x + 6]);
        let px = |c: usize| ((u32::from(a[c]) + u32::from(a[c + 3]) + u32::from(b[c]) + u32::from(b[c + 3]) + 2) >> 2) as i32;
        let (r, g, b) = (px(0), px(1), px(2));
        yo[x] = ((19595 * r + 38470 * g + 7471 * b + 32768) >> 16) as u8;
        cbo[x] = ((-11058 * r - 21710 * g + 32768 * b + (128 << 16) + 32768) >> 16).clamp(0, 255) as u8;
        cro[x] = ((32768 * r - 27439 * g - 5329 * b + (128 << 16) + 32768) >> 16).clamp(0, 255) as u8;
      }
    }
    Self::smear(&mut self.cb, sw, sh, &mut self.narrow);
    Self::smear(&mut self.cr, sw, sh, &mut self.narrow);
    // (the luma gets soft enough from being scaled back up from half resolution)
    // back to RGB, graded, the grain added (offset -13), times the scanlines
    let grain = &self.grain[self.rng.below(self.grain.len())];
    let m = &self.grade;
    for (i, o) in self.half.px.chunks_exact_mut(3).enumerate() {
      let (yv, cb, cr) = (i32::from(self.yp[i]), i32::from(self.cb[i]) - 128, i32::from(self.cr[i]) - 128);
      let r = (yv + ((91881 * cr + 32768) >> 16)).clamp(0, 255);
      let g = (yv + ((-22554 * cb - 46802 * cr + 32768) >> 16)).clamp(0, 255);
      let b = (yv + ((116130 * cb + 32768) >> 16)).clamp(0, 255);
      let (gr, s) = (i32::from(grain.px[i]) - 13, i32::from(self.screen.px[i]));
      for c in 0..3 {
        let v = ((m[4 * c] * r + m[4 * c + 1] * g + m[4 * c + 2] * b + m[4 * c + 3]) >> 12).clamp(0, 255);
        o[c] = ((v + gr).clamp(0, 255) * s / 255) as u8;
      }
    }
    // the tracking band at the bottom: rows jumping sideways, white specks
    let band = (0.045 * sh as f32) as usize;
    for r in sh - band..sh {
      let s = self.rng.integers(-14, 15);
      roll(&mut self.half.px[r * sw * 3..(r + 1) * sw * 3], s);
    }
    for v in self.half.px[(sh - band) * sw * 3..].chunks_exact_mut(3) {
      if self.rng.random() < 0.02 {
        v.fill(235);
      }
    }
    // now and then a line tearing across for a few frames
    if self.tear == 0 && self.rng.random() < self.dt / 5.0 {
      self.tear = self.rng.integers(3, 7);
      self.tear_y = self.rng.integers(0, (sh - band - 8) as i32) as usize;
    }
    if self.tear > 0 {
      self.tear -= 1;
      for r in 0..6 {
        let s = self.rng.integers(-30, 31);
        let y = self.tear_y + r;
        roll(&mut self.half.px[y * sw * 3..(y + 1) * sw * 3], s);
      }
      let y = self.tear_y + 2;
      self.half.px[y * sw * 3..(y + 1) * sw * 3].iter_mut().for_each(|v| *v = v.saturating_add(90));
    }
    self.up.run(&self.half.px, |y, row| img.px[y * w * 3..y * w * 3 + row.len()].copy_from_slice(row));
    // the camcorder's on-screen text, crisp, with a hard shadow
    let date = camcorder_date();
    if date != self.date {
      self.date_mask = self.font.mask(&date, 0);
      self.date = date;
    }
    let date_x = 0.95 * w as f32 - self.font.length(&self.date);
    for (mask, px, py) in [(&self.play, 0.05 * w as f32, 0.06 * h as f32), (&self.date_mask, date_x, 0.88 * h as f32)] {
      mask.draw(img, px + 3.0, py + 3.0, [20, 20, 30], [20, 20, 30]);
      mask.draw(img, px, py, [240, 240, 245], [240, 240, 245]);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::face::FaceTrack;
  use crate::rain::Params;
  use crate::testkit;
  use std::time::Instant;

  const FPS: f32 = 30.0;

  #[test]
  fn helpers_match_pil() {
    for v in 0..=255u32 {
      assert_eq!(dim85(v), (v as f32 * 0.85).floor() as u32, "{v}");
    }
    // the integer x2 enlargement against the float weights (0.75 / 0.25, edges clamped)
    let src = Gray::from_vec(3, 2, vec![0, 100, 200, 40, 80, 255]);
    let mut up = UpK::<1, 2>::new(3, 2, 6, 4);
    let mut out = Vec::new();
    up.run(&src.px, |_, row| out.extend_from_slice(row));
    let lerp = |a: f32, b: f32| a * 0.75 + b * 0.25;
    let h0: Vec<f32> = vec![0.0, lerp(0.0, 100.0), lerp(100.0, 0.0), lerp(100.0, 200.0), lerp(200.0, 100.0), 200.0];
    let h1: Vec<f32> = vec![40.0, lerp(40.0, 80.0), lerp(80.0, 40.0), lerp(80.0, 255.0), lerp(255.0, 80.0), 255.0];
    let want: Vec<u8> = [h0.clone(), h0.iter().zip(&h1).map(|(a, b)| lerp(*a, *b)).collect(), h1.iter().zip(&h0).map(|(a, b)| lerp(*a, *b)).collect(), h1]
      .concat()
      .iter()
      .map(|v| (v + 0.5) as u8)
      .collect();
    assert_eq!(out, want);
  }

  /// Milliseconds per frame of what an effect does in a frame (frames it is active in).
  #[derive(Default)]
  struct Timer {
    n: u32,
    sum: f64,
    worst: f64,
    cur: f64,
  }

  impl Timer {
    fn time<R>(&mut self, f: impl FnOnce() -> R) -> R {
      let t = Instant::now();
      let r = f();
      self.cur += t.elapsed().as_secs_f64() * 1e3;
      r
    }

    /// Ends a frame; it counts when the effect was active in it.
    fn frame(&mut self, active: bool) {
      if active {
        self.n += 1;
        self.sum += self.cur;
        self.worst = self.worst.max(self.cur);
      }
      self.cur = 0.0;
    }

    fn report(&self, name: &str) {
      eprintln!("{name}: {} frames, {:.2} ms avg, {:.2} ms worst", self.n, self.sum / f64::from(self.n.max(1)), self.worst);
    }
  }

  struct Setup {
    img: Rgb,
    person: Gray,
    face: Option<[f32; 4]>,
    head: Head,
    /// the background as the filter blurs it by default (blur_image(img, 12))
    bg: Rgb,
  }

  fn setup() -> Option<Setup> {
    let sc = testkit::scene()?;
    let (w, h) = sc.img.size();
    let mut track = FaceTrack::new(w, h);
    track.update(sc.face);
    let head = track.head(Some(&sc.person));
    let mut bg = sc.img.reduce(4);
    bg.blur(3.0);
    let bg = bg.resize(w, h, Filter::Bilinear);
    Some(Setup { img: sc.img, person: sc.person, face: sc.face, head, bg })
  }

  /// Image.composite(img, bg, person).
  fn compose(img: &Rgb, bg: &mut Rgb, person: &Gray) -> Rgb {
    bg.composite(img, person);
    bg.clone()
  }

  /// Every SAVE-th frame is written (the frames are big).
  const SAVE: usize = 3;

  /// On 10..160, then collapsing.
  #[test]
  #[ignore]
  fn people_ship() {
    let Some(s) = setup() else { return };
    let out = testkit::out_dir("people_ship");
    let mut ship = ShipComputer::new(s.img.w, s.img.h, FPS, Rng::new(1));
    let mut tm = Timer::default();
    for i in 0..240 {
      ship.on = (10..160).contains(&i);
      let mut img = compose(&s.img, &mut s.bg.clone(), &s.person);
      tm.time(|| ship.step(s.face));
      if ship.active() {
        tm.time(|| ship.render(&mut img, &s.img, Some(&s.person)));
      }
      tm.frame(ship.active());
      if i % SAVE == 0 || (10..25).contains(&i) || (160..175).contains(&i) {
        testkit::save(&out, i, &img);
      }
    }
    tm.report("ship");
    assert!(!ship.active());
  }

  /// Triggered at 10.
  #[test]
  #[ignore]
  fn people_halo() {
    let Some(s) = setup() else { return };
    let out = testkit::out_dir("people_halo");
    let mut halo = Hallelujah::new(s.img.w, s.img.h, FPS, Rng::new(1));
    let mut tm = Timer::default();
    for i in 0..200 {
      if i == 10 {
        halo.trigger(s.head);
      }
      let (mut bg, img) = (s.bg.clone(), s.img.clone());
      tm.time(|| halo.step());
      let active = halo.active();
      if active {
        tm.time(|| halo.rays(&mut bg, s.head));
      }
      let mut img = compose(&img, &mut bg, &s.person);
      if active {
        tm.time(|| halo.halo(&mut img, s.head));
      }
      tm.frame(active);
      if i % SAVE == 0 {
        testkit::save(&out, i, &img);
      }
    }
    tm.report("hallelujah (rays + halo)");
    assert!(!halo.active());
  }

  /// On 10..190, then until the snow has fallen out.
  #[test]
  #[ignore]
  fn people_winter() {
    let Some(s) = setup() else { return };
    let out = testkit::out_dir("people_winter");
    let mut winter = Winter::new(s.img.w, s.img.h, FPS, Rng::new(1));
    let mut tm = Timer::default();
    let mut i = 0;
    while i < 1000 {
      winter.on = (10..190).contains(&i);
      let mut bg = s.bg.clone();
      tm.time(|| winter.step());
      let active = winter.active();
      if active {
        tm.time(|| winter.snow_behind(&mut bg));
      }
      let mut img = compose(&s.img, &mut bg, &s.person);
      if active {
        tm.time(|| winter.front_and_hat(&mut img, s.head));
      }
      tm.frame(active);
      if i % SAVE == 0 || (180..200).contains(&i) {
        testkit::save(&out, i, &img);
      }
      if i > 190 && !winter.active() {
        break;
      }
      i += 1;
    }
    tm.report(&format!("winter (snow_behind + front_and_hat; all out after frame {i})"));
  }

  /// Triggered at 10, with the rain they fall apart into.
  #[test]
  #[ignore]
  fn people_clones() {
    let Some(s) = setup() else { return };
    let (w, h) = s.img.size();
    let out = testkit::out_dir("people_clones");
    let p = Params::default();
    let mut ren = Renderer::new(w, h, 18, &p).expect("rain renderer");
    let mut st = State::new(ren.rows, ren.cols, ren.n_glyphs, FPS, Rng::new(2));
    let mut clones = Clones::new(w, h, FPS, Rng::new(1));
    let mut tm = Timer::default();
    for i in 0..210 {
      if i == 10 {
        clones.trigger();
      }
      let tint = st.advance(&p, false);
      let fx = tint > 0.01 || st.inten.iter().any(|&v| v >= 0.004);
      let (mut img, mut bg) = (s.img.clone(), s.bg.clone());
      if fx {
        super::super::tint(&mut img, tint);
        super::super::tint(&mut bg, tint);
      }
      tm.time(|| clones.step());
      let active = clones.active();
      if active {
        tm.time(|| clones.render(&mut bg, &s.img, &s.person, &mut st, &ren));
      }
      tm.frame(active);
      let mut img = compose(&img, &mut bg, &s.person);
      if fx {
        ren.overlay(&mut img.px, &st);
      }
      if i % SAVE == 0 {
        testkit::save(&out, i, &img);
      }
    }
    tm.report("clones");
    assert!(!clones.active());
  }

  /// On 10..100.
  #[test]
  #[ignore]
  fn people_witness() {
    let Some(s) = setup() else { return };
    let out = testkit::out_dir("people_witness");
    let mut witness = Witness::new(s.img.w, s.img.h);
    let mut tm = Timer::default();
    for i in 0..120 {
      witness.on = (10..100).contains(&i);
      let mut img = compose(&s.img, &mut s.bg.clone(), &s.person);
      if witness.active() {
        tm.time(|| witness.render(&mut img, s.head));
      }
      tm.frame(witness.active());
      if i % SAVE == 0 {
        testkit::save(&out, i, &img);
      }
    }
    tm.report("witness");
  }

  /// On 10..70, then the fade back.
  #[test]
  #[ignore]
  fn people_privacy() {
    let Some(s) = setup() else { return };
    let out = testkit::out_dir("people_privacy");
    let mut privacy = Privacy::new(s.img.w, s.img.h, FPS);
    let mut tm = Timer::default();
    for i in 0..100 {
      privacy.on = (10..70).contains(&i);
      let mut img = compose(&s.img, &mut s.bg.clone(), &s.person);
      tm.time(|| privacy.step());
      if privacy.active() {
        tm.time(|| privacy.render(&mut img));
      }
      tm.frame(privacy.active());
      if i % SAVE == 0 || (70..82).contains(&i) {
        testkit::save(&out, i, &img);
      }
    }
    tm.report("privacy");
    assert!(!privacy.active());
  }

  /// On 10..100.
  #[test]
  #[ignore]
  fn people_vhs() {
    let Some(s) = setup() else { return };
    let out = testkit::out_dir("people_vhs");
    let mut vhs = VHS::new(s.img.w, s.img.h, FPS, Rng::new(1));
    let mut tm = Timer::default();
    for i in 0..120 {
      vhs.on = (10..100).contains(&i);
      let mut img = compose(&s.img, &mut s.bg.clone(), &s.person);
      if vhs.active() {
        tm.time(|| vhs.render(&mut img));
      }
      tm.frame(vhs.active());
      if i % SAVE == 0 {
        testkit::save(&out, i, &img);
      }
    }
    tm.report("vhs");
  }
}


