//! Particle effects of the Python filter: Fireworks (a salvo behind the person),
//! WordFireworks (a word written in fireworks), Sparks (bare stars for bursts other effects
//! throw), MindBlown (sparks and a mushroom cloud out of the head) and Confetti.
//!
//! The three fireworks share one core, `Core` (the Python Fireworks class, which
//! WordFireworks and Sparks subclass): stars simulated in full-resolution pixels, drawn
//! into a half-resolution light buffer that decays every frame (the trails). What differs
//! between them, how a rocket goes up, what its burst throws and how long the night stays,
//! is the `Show` a step is run with; the class constants (DECAY, DIM, BACKDROP) are the
//! core's parameters.

use std::f32::consts::{PI, TAU};

use crate::canvas::{Gray, Lut, Rgb, mul255};
use crate::draw;
use crate::face::Head;
use crate::fx::{Shake, soft_disc};
use crate::img::Lerp;
use crate::rng::Rng;
use crate::text::Font;

/// Fireworks that write a word: menu id -> the word.
pub const WORDS: [(&str, &str); 2] = [("fw_crisp", "CRISP"), ("fw_cetin", "CETIN")];

const fn rgb(r: f32, g: f32, b: f32) -> [f32; 3] {
  [r / 255.0, g / 255.0, b / 255.0]
}

// Saturated, no white: overexposed light keeps its hue (see Core::light), so they stay vivid.
const FW_COLORS: [[f32; 3]; 8] = [
  rgb(255.0, 25.0, 35.0),
  rgb(255.0, 110.0, 0.0),
  rgb(255.0, 215.0, 0.0),
  rgb(30.0, 255.0, 60.0),
  rgb(0.0, 225.0, 255.0),
  rgb(40.0, 80.0, 255.0),
  rgb(165.0, 40.0, 255.0),
  rgb(255.0, 30.0, 190.0),
];
const FW_GOLD: [f32; 3] = rgb(255.0, 170.0, 40.0);

const FW_LETTER_COLORS: [[f32; 3]; 6] = [
  rgb(255.0, 195.0, 40.0),
  rgb(0.0, 225.0, 255.0),
  rgb(255.0, 40.0, 190.0),
  rgb(40.0, 255.0, 90.0),
  rgb(255.0, 110.0, 0.0),
  rgb(165.0, 40.0, 255.0),
];

/// temperature -> colour of the mushroom cloud
const SMOKE: [[f32; 4]; 6] = [
  [0.0, 95.0, 90.0, 88.0],
  [0.2, 110.0, 58.0, 42.0],
  [0.4, 205.0, 75.0, 25.0],
  [0.6, 255.0, 145.0, 40.0],
  [0.8, 255.0, 212.0, 120.0],
  [1.0, 255.0, 250.0, 225.0],
];

// ---------------------------------------------------------------- small helpers


/// A point() table per channel: v dimmed by f, then the colour c (0..255) screen-blended
/// over it: int(v f + c - v f c / 255), as the Python luts.
fn screen_lut(f: f64, c: [f64; 3]) -> Lut<3> {
  let mut t = [[0u8; 256]; 3];
  for (k, tab) in t.iter_mut().enumerate() {
    for (v, o) in tab.iter_mut().enumerate() {
      let vf = v as f64 * f;
      *o = (vf + c[k] - vf * c[k] / 255.0).clamp(0.0, 255.0) as u8;
    }
  }
  t
}

/// v -> int(v * k), for one channel.
fn scale_table(k: f32) -> [u8; 256] {
  std::array::from_fn(|v| (v as f32 * k).clamp(0.0, 255.0) as u8)
}

/// `small` (and `aux`, a mask of the same size) resized up to ow x oh as PIL's
/// resize(BILINEAR) does and placed at (ox, oy) on img, without making the big pictures:
/// for every row of that region inside img (and inside `win`, x0/y0/x1/y1 in region
/// coordinates, when given) f(img row, upscaled colour row, upscaled aux row) combines
/// them (the aux row is empty without aux). Separable, in fixed point with 8 bits of
/// weight: each small row is upscaled horizontally once, then every output row is a
/// contiguous blend of two of those. Only for upscaling (ow >= small.w, oh >= small.h).
#[allow(clippy::too_many_arguments)]
fn up_rows(
  img: &mut Rgb,
  ox: i32,
  oy: i32,
  ow: usize,
  oh: usize,
  small: &Rgb,
  aux: Option<&Gray>,
  win: Option<[usize; 4]>,
  mut f: impl FnMut(&mut [u8], &[u8], &[u8]),
) {
  let (sw, sh) = small.size();
  if sw == 0 || sh == 0 || ow == 0 || oh == 0 {
    return;
  }
  if let Some(a) = aux {
    assert_eq!(a.size(), small.size());
  }
  let [wx0, wy0, wx1, wy1] = win.unwrap_or([0, 0, ow, oh]);
  let x_lo = ((-ox).max(0) as usize).max(wx0);
  let x_hi = ((img.w as i32 - ox).max(0) as usize).min(ow).min(wx1);
  let y_lo = ((-oy).max(0) as usize).max(wy0);
  let y_hi = ((img.h as i32 - oy).max(0) as usize).min(oh).min(wy1);
  if x_lo >= x_hi || y_lo >= y_hi {
    return;
  }
  let (lx, ly) = (Lerp::new(sw, ow), Lerp::new(sh, oh));
  let q = |f: f32| (f * 256.0 + 0.5) as u16;
  let tx: Vec<(usize, usize, u16)> = (x_lo..x_hi).map(|x| (lx.i0[x], lx.i1[x], q(lx.f[x]))).collect();
  let n = x_hi - x_lo;
  // a small row upscaled horizontally: value * 256
  let hrow = |r: usize, out: &mut Vec<u16>, a: &mut Vec<u16>| {
    let src = &small.px[r * sw * 3..(r + 1) * sw * 3];
    out.clear();
    for &(i, j, wb) in &tx {
      let wa = 256 - wb;
      for c in 0..3 {
        out.push(u16::from(src[i * 3 + c]) * wa + u16::from(src[j * 3 + c]) * wb);
      }
    }
    if let Some(m) = aux {
      let src = &m.px[r * sw..(r + 1) * sw];
      a.clear();
      a.extend(tx.iter().map(|&(i, j, wb)| u16::from(src[i]) * (256 - wb) + u16::from(src[j]) * wb));
    }
  };
  // two upscaled rows kept: (small row, colour, aux)
  let mut slots: [(usize, Vec<u16>, Vec<u16>); 2] = [(usize::MAX, Vec::new(), Vec::new()), (usize::MAX, Vec::new(), Vec::new())];
  let (mut out, mut aout) = (vec![0u8; n * 3], vec![0u8; if aux.is_some() { n } else { 0 }]);
  let iw = img.w;
  for y in y_lo..y_hi {
    let (i0, i1, fy) = (ly.i0[y], ly.i1[y], u32::from(q(ly.f[y])));
    for need in [i0, i1] {
      if slots[0].0 != need && slots[1].0 != need {
        // replace the slot the other row does not use
        let other = if need == i0 { i1 } else { i0 };
        let k = if slots[0].0 == other { 1 } else { 0 };
        let (_, c, a) = &mut slots[k];
        hrow(need, c, a);
        slots[k].0 = need;
      }
    }
    let (s0, s1) = (if slots[0].0 == i0 { 0 } else { 1 }, if slots[0].0 == i1 { 0 } else { 1 });
    let (wa, wb) = (256 - fy, fy);
    for ((o, &a), &b) in out.iter_mut().zip(&slots[s0].1).zip(&slots[s1].1) {
      *o = ((u32::from(a) * wa + u32::from(b) * wb + 32768) >> 16) as u8;
    }
    if aux.is_some() {
      for ((o, &a), &b) in aout.iter_mut().zip(&slots[s0].2).zip(&slots[s1].2) {
        *o = ((u32::from(a) * wa + u32::from(b) * wb + 32768) >> 16) as u8;
      }
    }
    let d0 = (oy as isize + y as isize) as usize * iw + (ox as isize + x_lo as isize) as usize;
    f(&mut img.px[d0 * 3..(d0 + n) * 3], &out, &aout);
  }
}

/// The combining ops of up_rows: ImageChops.add.
fn add_row(dst: &mut [u8], up: &[u8], _: &[u8]) {
  for (d, &v) in dst.iter_mut().zip(up) {
    *d = d.saturating_add(v);
  }
}

/// ImageChops.multiply by the (grey) aux, truncating like PIL's, then ImageChops.add.
fn shade_add_row(dst: &mut [u8], up: &[u8], shade: &[u8]) {
  for ((d, l), &s) in dst.chunks_exact_mut(3).zip(up.chunks_exact(3)).zip(shade) {
    let s = u32::from(s);
    for c in 0..3 {
      d[c] = ((u32::from(d[c]) * s / 255) as u8).saturating_add(l[c]);
    }
  }
}

/// img.paste(colour, mask = aux).
fn paste_row(dst: &mut [u8], up: &[u8], alpha: &[u8]) {
  for ((d, c), &a) in dst.chunks_exact_mut(3).zip(up.chunks_exact(3)).zip(alpha) {
    let a = u32::from(a);
    if a != 0 {
      for k in 0..3 {
        d[k] = (mul255(u32::from(c[k]), a) + mul255(u32::from(d[k]), 255 - a)).min(255) as u8;
      }
    }
  }
}

// ---------------------------------------------------------------- fireworks core

#[derive(Clone, Copy)]
struct Star {
  pos: [f32; 2],
  vel: [f32; 2],
  col: [f32; 3],
  age: f32,
  life: f32,
  drag: f32,
}

impl Star {
  fn new(pos: [f32; 2], vel: [f32; 2], col: [f32; 3], life: f32, drag: f32) -> Star {
    Star { pos, vel, col, age: 0.0, life, drag }
  }
}

/// A rocket: where it is, from where to where it climbs, for how long, and the payload
/// its burst gets.
struct Rocket {
  x: f32,
  y: f32,
  x0: f32,
  y0: f32,
  x1: f32,
  y1: f32,
  t: f32,
  dur: f32,
  payload: usize,
}

/// The half-resolution light buffer: float RGB, 1.0 = full.
struct LightBuf {
  w: usize,
  h: usize,
  px: Vec<f32>,
}

impl LightBuf {
  /// Adds light at the full-res point (x, y) to the half-res buffer, bilinearly.
  #[inline]
  fn splat(&mut self, x: f32, y: f32, rgb: [f32; 3]) {
    if !(x.is_finite() && y.is_finite()) {
      return;
    }
    let (x, y) = (x * 0.5, y * 0.5);
    let (xf, yf) = (x.floor(), y.floor());
    let (fx, fy) = (x - xf, y - yf);
    let (x0, y0) = (xf as i64, yf as i64);
    for (dx, dy, wt) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
      let (xi, yi) = (x0 + dx, y0 + dy);
      if xi >= 0 && yi >= 0 && (xi as usize) < self.w && (yi as usize) < self.h {
        let i = (yi as usize * self.w + xi as usize) * 3;
        for c in 0..3 {
          self.px[i + c] += rgb[c] * wt;
        }
      }
    }
  }
}

/// What differs between the fireworks shows (the methods Python's subclasses override).
trait Show {
  /// A rocket goes up for this launch payload (_launch).
  fn launch(&mut self, fw: &mut Core, payload: usize);
  /// A rocket with this payload bursts at (x, y) (_burst).
  fn burst(&mut self, fw: &mut Core, x: f32, y: f32, payload: usize);
  /// More reasons for the night to stay than the core's own (_busy).
  fn busy(&self) -> bool {
    false
  }
  /// More reasons to keep going than the core's own (active).
  fn active(&self) -> bool {
    false
  }
}

/// The fireworks machinery: launches, rockets, stars, the light buffer, the night.
struct Core {
  w: usize,
  h: usize,
  fps: f32,
  rng: Rng,
  decay: f32,
  dim: f32,
  backdrop: f32,
  glow_lut: [u8; 256],
  shade_lut: [u8; 256],
  lb: LightBuf,
  /// (seconds until the rocket goes up, payload for launch)
  launches: Vec<(f32, usize)>,
  rockets: Vec<Rocket>,
  stars: Vec<Star>,
  flash: [f32; 3],
  /// night envelope 0..1
  env: f32,
  /// frames the buffer still fades after the last star died
  afterglow: u32,
  /// light(): the buffer as 8-bit colour, and which of its columns are lit (kept)
  lit8: Rgb,
  cols: Vec<bool>,
}

impl Core {
  /// room for the glow around the stars, half-res px
  const GLOW_PAD: usize = 14;

  fn new(w: usize, h: usize, fps: f32, rng: Rng, decay: f32, dim: f32, backdrop: f32) -> Core {
    let (bw, bh) = (w / 2, h / 2);
    let glow_lut = std::array::from_fn(|v| ((v as f32 * Fireworks::GLOW) as u32).min(255) as u8);
    let shade_lut = std::array::from_fn(|v| (255.0 - ((v as f32 * 3.0).min(255.0) * backdrop).floor()) as u8);
    Core {
      w,
      h,
      fps,
      rng,
      decay,
      dim,
      backdrop,
      glow_lut,
      shade_lut,
      lb: LightBuf { w: bw, h: bh, px: vec![0.0; bw * bh * 3] },
      launches: Vec::new(),
      rockets: Vec::new(),
      stars: Vec::new(),
      flash: [0.0; 3],
      env: 0.0,
      afterglow: 0,
      lit8: Rgb::new(bw, bh),
      cols: vec![false; bw],
    }
  }

  fn reset(&mut self) {
    self.lb.px.fill(0.0);
    self.launches.clear();
    self.rockets.clear();
    self.stars.clear();
    self.flash = [0.0; 3];
    self.env = 0.0;
    self.afterglow = 0;
  }

  /// Still going: the night stays. It lifts as soon as the last stars are dying out, not
  /// after they are gone.
  fn busy(&self, show: &impl Show) -> bool {
    !self.launches.is_empty() || !self.rockets.is_empty() || self.stars.iter().any(|s| s.age < 0.55 * s.life) || show.busy()
  }

  fn active(&self, show: &impl Show) -> bool {
    self.busy(show) || !self.stars.is_empty() || self.afterglow > 0 || self.env > 0.005 || show.active()
  }

  fn rocket(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, dur: f32, payload: usize) {
    self.rockets.push(Rocket { x: x0, y: y0, x0, y0, x1, y1, t: 0.0, dur, payload });
  }

  fn step(&mut self, show: &mut impl Show) {
    if !self.active(&*show) {
      return;
    }
    let (dt, h) = (1.0 / self.fps, self.h as f32);
    let decay = self.decay;
    self.lb.px.iter_mut().for_each(|v| *v *= decay);
    self.flash = self.flash.map(|v| v * 0.72);

    let mut launches = std::mem::take(&mut self.launches);
    launches.retain_mut(|ln| {
      ln.0 -= dt;
      if ln.0 <= 0.0 {
        show.launch(self, ln.1);
      }
      ln.0 > 0.0
    });
    launches.append(&mut self.launches);
    self.launches = launches;

    // rockets: decelerating climb, a bright head drawn in sub-steps (a streak) and a few
    // dim gold sparks left behind
    let head = FW_GOLD.map(|c| c * 0.5);
    let spark = FW_GOLD.map(|c| c * 0.25);
    let mut rockets = std::mem::take(&mut self.rockets);
    rockets.retain_mut(|rk| {
      let (px, py) = (rk.x, rk.y);
      rk.t += dt;
      let u = (rk.t / rk.dur).min(1.0);
      let e = 1.0 - (1.0 - u) * (1.0 - u);
      rk.x = rk.x0 + (rk.x1 - rk.x0) * e;
      rk.y = rk.y0 + (rk.y1 - rk.y0) * e;
      for s in [0.25, 0.5, 0.75, 1.0] {
        self.lb.splat(px + (rk.x - px) * s, py + (rk.y - py) * s, head);
      }
      for _ in 0..2 {
        let (sx, sy) = (rk.x + self.rng.normal() * 2.0, rk.y + self.rng.uniform(4.0, 14.0));
        self.lb.splat(sx, sy, spark);
      }
      if u >= 1.0 {
        show.burst(self, rk.x, rk.y, rk.payload);
        false
      } else {
        true
      }
    });
    rockets.append(&mut self.rockets);
    self.rockets = rockets;

    if !self.stars.is_empty() {
      let gravity = 0.22 * h * dt;
      let gain = Fireworks::GAIN / 3.0;
      for s in &mut self.stars {
        let prev = s.pos;
        s.vel[1] += gravity;
        let k = (-s.drag * dt).exp();
        s.vel = [s.vel[0] * k, s.vel[1] * k];
        s.pos = [s.pos[0] + s.vel[0] * dt, s.pos[1] + s.vel[1] * dt];
        s.age += dt;
        let t = s.age / s.life;
        let mut bright = (1.0 - t).clamp(0.0, 1.0).powf(1.4);
        if t > 0.55 && self.rng.random() < 0.45 {
          bright = 0.0; // crackle as they die out
        }
        if t < 0.06 {
          bright *= 1.6; // the burst itself is brighter
        }
        if bright <= 0.0 {
          continue;
        }
        let hot = (1.0 - t / 0.08).clamp(0.0, 1.0) * 0.5; // white-hot for a moment
        let rgb = s.col.map(|c| (c + (1.0 - c) * hot) * bright * gain);
        for f in [1.0 / 3.0, 2.0 / 3.0, 1.0] {
          // sub-steps: continuous streaks, not dots
          self.lb.splat(prev[0] + (s.pos[0] - prev[0]) * f, prev[1] + (s.pos[1] - prev[1]) * f, rgb);
        }
      }
      self.stars.retain(|s| s.age / s.life < 1.0 && s.pos[1] < h + 10.0);
    }

    let night = self.busy(&*show);
    if night || !self.stars.is_empty() {
      self.afterglow = (0.6 * self.fps) as u32;
    } else if self.afterglow > 0 {
      self.afterglow -= 1;
    }
    let target = if night { 1.0 } else { 0.0 };
    let rate = dt / if night { 0.5 } else { 1.2 }; // night falls in 0.5 s, the light comes back in 1.2 s
    self.env += (target - self.env).clamp(-rate, rate);
  }

  /// img dimmed (dim scales DIM) and lit up by the burst flash, in one colour lookup; in
  /// place, untouched when there is nothing to do.
  fn night(&self, img: &mut Rgb, dim: f32) {
    let e = self.env;
    let f = 1.0 - self.dim * dim * (3.0 - 2.0 * e) * e * e; // smoothstep
    let fl = self.flash.map(|v| v * dim);
    if f < 0.995 || fl.iter().fold(0f32, |a, &b| a.max(b)) > 0.01 {
      // dim, then screen-blend the flash colour over it
      img.point(&screen_lut(f64::from(f), fl.map(|v| f64::from(v) * 255.0)));
    }
  }

  /// Paints the fireworks onto img in place. Upscaling and blending are the costly steps,
  /// so they only run on boxes around what glows: one per run of lit columns (bursts left
  /// and right of the head = two boxes).
  fn light(&mut self, img: &mut Rgb) {
    let (bw, bh) = (self.lb.w, self.lb.h);
    if bw == 0 || bh == 0 {
      return;
    }
    // Overexposure keeps the hue: where the brightest channel goes over 1, all three are
    // scaled down together. Clipping each channel on its own drifts every colour to white.
    self.cols.fill(false);
    let mut any = false;
    for (src, dst) in self.lb.px.chunks_exact(bw * 3).zip(self.lit8.px.chunks_exact_mut(bw * 3)) {
      for ((p, o), lit) in src.chunks_exact(3).zip(dst.chunks_exact_mut(3)).zip(self.cols.iter_mut()) {
        let peak = p[0].max(p[1]).max(p[2]);
        if peak * 255.0 < 1.0 {
          o.fill(0); // (b * 255) truncates to 0 in every channel
          continue;
        }
        let k = 255.0 / peak.max(1.0);
        o[0] = (p[0] * k) as u8;
        o[1] = (p[1] * k) as u8;
        o[2] = (p[2] * k) as u8;
        *lit = true; // the brightest channel is at least 1
        any = true;
      }
    }
    if !any {
      return;
    }
    // the lit columns widened by the room for the glow, cut into runs
    const PAD: usize = Core::GLOW_PAD;
    let mut x = 0;
    while x < bw {
      let near = |x: usize, cols: &[bool]| cols[x.saturating_sub(PAD)..(x + PAD + 1).min(bw)].iter().any(|&c| c);
      if !near(x, &self.cols) {
        x += 1;
        continue;
      }
      let x0 = x;
      while x < bw && near(x, &self.cols) {
        x += 1;
      }
      self.light_box(img, x0, x);
    }
  }

  /// light() for the columns x0..x1 of the buffer.
  fn light_box(&self, img: &mut Rgb, x0: usize, x1: usize) {
    let (bw, bh) = (self.lb.w, self.lb.h);
    let lit_row = |y: usize| self.lit8.px[(y * bw + x0) * 3..(y * bw + x1) * 3].iter().any(|&v| v != 0);
    let Some(first) = (0..bh).find(|&y| lit_row(y)) else { return };
    let last = (0..bh).rev().find(|&y| lit_row(y)).unwrap_or(first);
    let (y0, y1) = (first.saturating_sub(Self::GLOW_PAD), (last + 1 + Self::GLOW_PAD).min(bh));
    let crop = self.lit8.crop(x0 as i32, y0 as i32, x1 as i32, y1 as i32);
    let mut glow = crop.reduce(2);
    glow.blur(3.0);
    glow.point1(&self.glow_lut);
    let mut light = crop.clone();
    up_rows(&mut light, 0, 0, crop.w, crop.h, &glow, None, None, add_row); // + glow.resize(crop.size)
    let (ox, oy, ow, oh) = (2 * x0 as i32, 2 * y0 as i32, 2 * crop.w, 2 * crop.h);
    if self.backdrop > 0.0 {
      // a soft shadow around the light, like the rain has (one channel to upscale, not three)
      let mut shade = crop.to_gray();
      shade.blur(4.0);
      shade.point1(&self.shade_lut);
      up_rows(img, ox, oy, ow, oh, &light, Some(&shade), None, shade_add_row);
    } else {
      up_rows(img, ox, oy, ow, oh, &light, None, None, add_row);
    }
  }
}

// ---------------------------------------------------------------- fireworks

/// The plain salvo's show (Fireworks' own _launch and _burst; Sparks never launches).
struct Salvo;

#[derive(Clone, Copy, PartialEq)]
enum Shape {
  Peony,
  Ring,
  Rainbow,
  Willow,
}

impl Show for Salvo {
  fn launch(&mut self, fw: &mut Core, _payload: usize) {
    let (w, h, rng) = (fw.w as f32, fw.h as f32, &mut fw.rng);
    // bursts land left and right of the head and above it, inside the middle of the frame
    // (Teams crops the tile edges); the person hides whatever bursts behind them
    let side = *rng.choice(&[-1.0f32, 1.0]);
    let x1 = if rng.random() < 0.75 { w * (0.5 + side * rng.uniform(0.12, 0.33)) } else { w * rng.uniform(0.38, 0.62) };
    let y1 = h * rng.uniform(0.24, 0.42);
    let x0 = x1 + rng.uniform(-0.05, 0.05) * w;
    let dur = rng.uniform(0.75, 1.05);
    let ci = rng.below(FW_COLORS.len());
    fw.rocket(x0, h, x1, y1, dur, ci);
  }

  fn burst(&mut self, fw: &mut Core, x: f32, y: f32, ci: usize) {
    use Shape::*;
    let (h, rng) = (fw.h as f32, &mut fw.rng);
    let shape = *rng.choice(&[Peony, Peony, Peony, Ring, Ring, Rainbow, Rainbow, Willow]);
    let n = rng.range(150, 210);
    let squash = if shape == Ring { rng.uniform(0.45, 1.0) } else { 1.0 }; // a tilted circle
    let radius = h * if shape == Willow { 0.18 } else { rng.uniform(0.21, 0.27) };
    let drag = if shape == Willow { 3.0 } else { 1.9 };
    // two-tone: half the stars in another colour
    let two_tone = matches!(shape, Peony | Ring) && rng.random() < 0.5;
    let other = FW_COLORS[(ci + rng.range(1, FW_COLORS.len())) % FW_COLORS.len()];
    let mut sum = [0f32; 3];
    for _ in 0..n {
      let ang = rng.uniform(0.0, TAU);
      let (r, d) = if shape == Ring {
        (rng.uniform(0.95, 1.05), [ang.cos(), ang.sin() * squash]) // one speed
      } else {
        // a sphere of stars seen from the side: denser towards the rim
        let u = rng.random();
        ((1.0 - u * u).sqrt(), [ang.cos(), ang.sin()])
      };
      let v = r * radius * drag; // with drag k, a star travels v0 / k
      let (col, life) = match shape {
        Willow => (FW_GOLD, rng.uniform(2.0, 2.6)),
        Rainbow => (*rng.choice(&FW_COLORS), rng.uniform(1.4, 2.0)), // every star its own colour
        _ => (if two_tone && rng.random() < 0.5 { other } else { FW_COLORS[ci] }, rng.uniform(1.4, 2.0)),
      };
      for c in 0..3 {
        sum[c] += col[c];
      }
      fw.stars.push(Star::new([x, y], [d[0] * v, d[1] * v], col, life, drag));
    }
    for c in 0..3 {
      fw.flash[c] = fw.flash[c].max(sum[c] / n as f32 * 0.12);
    }
  }
}

/// A salvo of fireworks behind the person: rockets climb from the bottom edge and burst
/// into coloured stars that fall, fade and crackle, leaving short light trails. The
/// background dims like at nightfall, so the bursts show up even in front of a bright
/// wall, and each burst briefly lights it up in its colour. About 7 s; picking it again
/// while it runs adds another salvo.
///
/// Simulated in full-resolution pixels, drawn at half resolution into a light buffer that
/// decays every frame (the trails), then upscaled and added onto the picture.
/// Big, slowish bursts on purpose: the others see the camera as a small, compressed tile.
pub struct Fireworks {
  core: Core,
}

impl Fireworks {
  /// light buffer kept per frame: trail length
  pub const DECAY: f32 = 0.86;
  /// light one star adds per frame
  pub const GAIN: f32 = 1.3;
  /// how much the background darkens at full show: dark sky, vivid colours
  pub const DIM: f32 = 0.78;
  /// bloom strength
  pub const GLOW: f32 = 0.9;
  /// darkening under the light, so it reads over a bright face too (0 = none)
  pub const BACKDROP: f32 = 0.0;

  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> Fireworks {
    Fireworks { core: Core::new(w, h, fps, rng, Self::DECAY, Self::DIM, Self::BACKDROP) }
  }

  pub fn active(&self) -> bool {
    self.core.active(&Salvo)
  }

  /// Another salvo: 7-9 rockets over ~2.8 s, the last three close together as a finale.
  pub fn trigger(&mut self) {
    let c = &mut self.core;
    let n = c.rng.range(4, 7);
    let mut times: Vec<f32> = (0..n).map(|_| c.rng.uniform(0.0, 2.2)).collect();
    times.sort_by(f32::total_cmp);
    let finale = 2.5 + c.rng.uniform(0.0, 0.3);
    c.launches.extend(times.into_iter().map(|t| (t, 0)));
    for _ in 0..3 {
      let t = finale + c.rng.uniform(0.0, 0.25);
      c.launches.push((t, 0));
    }
  }

  pub fn stop(&mut self) {
    self.core.reset();
  }

  pub fn step(&mut self) {
    self.core.step(&mut Salvo);
  }

  /// The night and the light on the same picture (the background, for fireworks behind
  /// the person), in place.
  pub fn render(&mut self, img: &mut Rgb, dim: f32) {
    self.night(img, dim);
    self.light(img);
  }

  /// img dimmed (dim scales DIM) and lit up by the burst flash, in one colour lookup, in
  /// place (untouched when there is nothing to do).
  pub fn night(&self, img: &mut Rgb, dim: f32) {
    self.core.night(img, dim);
  }

  /// Paints the fireworks onto img in place. Upscaling and blending are the costly steps,
  /// so they only run on boxes around what glows: one per run of lit columns (bursts left
  /// and right of the head = two boxes).
  pub fn light(&mut self, img: &mut Rgb) {
    self.core.light(img);
  }
}

// ---------------------------------------------------------------- word fireworks

/// A star that flies from its letter's burst to its place in the letter.
struct LetterStar {
  /// its place in the letter
  home: [f32; 2],
  /// where its burst threw it from
  origin: [f32; 2],
  /// when (s on the clock)
  born: f32,
  col: [f32; 3],
}

/// The word being written: WordFireworks' own state and its Show.
#[derive(Default)]
struct Letters {
  /// per letter: target points, colour
  letters: Vec<(Vec<[f32; 2]>, [f32; 3])>,
  stars: Vec<LetterStar>,
  clock: f32,
  /// when the word starts burning out
  out_at: Option<f32>,
}

impl Letters {
  fn clear(&mut self) {
    *self = Letters::default();
  }

  /// The letter stars of one frame: flying in, twinkling, burning out (the part of
  /// WordFireworks.step after the core's).
  fn step(&mut self, fw: &mut Core) {
    let Some(out_at) = self.out_at else { return };
    let (dt, h) = (1.0 / fw.fps, fw.h as f32);
    self.clock += dt;
    if self.stars.is_empty() {
      return;
    }
    let k = (self.clock - out_at) / WordFireworks::OUT;
    if k >= 1.0 {
      self.clear();
      return;
    }
    // burning out: fading, crackling, the letters sagging down
    let (fade, sag) = if k > 0.0 { ((1.0 - k).powf(1.2), 0.5 * 0.25 * h * (self.clock - out_at).powi(2)) } else { (1.0, 0.0) };
    let rng = &mut fw.rng;
    for s in &self.stars {
      let age = self.clock - s.born;
      let u = (age / WordFireworks::FLY).clamp(0.0, 1.0);
      let up = ((age - dt) / WordFireworks::FLY).clamp(0.0, 1.0);
      let span = [s.home[0] - s.origin[0], s.home[1] - s.origin[1]];
      let (eu, eup) = (1.0 - (1.0 - u).powi(3), 1.0 - (1.0 - up).powi(3)); // thrown out fast, settling in
      let mut pos = [s.origin[0] + span[0] * eu, s.origin[1] + span[1] * eu];
      let mut prev = [s.origin[0] + span[0] * eup, s.origin[1] + span[1] * eup];
      let flying = u < 1.0;
      let mut bright = 1.6;
      let mut col = s.col;
      if !flying {
        pos[0] += rng.normal() * 1.1; // twinkle
        pos[1] += rng.normal() * 1.1;
        bright = 0.55 + 0.45 * rng.random();
        if rng.random() < 0.03 {
          col = [1.0; 3]; // glitter: white sparks here and there
        }
      }
      if k > 0.0 {
        bright *= fade;
        if k > 0.3 && rng.random() < 0.4 {
          bright = 0.0;
        }
        pos[1] += sag;
        prev[1] += sag;
      }
      let rgb = col.map(|c| c * bright * WordFireworks::LGAIN);
      if flying {
        // streaks from the burst to the letter
        for f in [1.0 / 3.0, 2.0 / 3.0] {
          fw.lb.splat(prev[0] + (pos[0] - prev[0]) * f, prev[1] + (pos[1] - prev[1]) * f, rgb);
        }
      }
      fw.lb.splat(pos[0], pos[1], rgb);
      // embers dripping off the finished letters
      if !flying && rng.random() < 0.012 && k <= 0.0 {
        let vel = [rng.normal() * 12.0, rng.uniform(5.0, 30.0)];
        let col = std::array::from_fn(|c| s.col[c] * 0.6 + FW_GOLD[c] * 0.4);
        fw.stars.push(Star::new(pos, vel, col, rng.uniform(0.6, 1.1), 0.8));
      }
    }
    fw.afterglow = (0.6 * fw.fps) as u32;
  }
}

impl Show for Letters {
  fn launch(&mut self, fw: &mut Core, li: usize) {
    let pts = &self.letters[li].0;
    let n = pts.len().max(1) as f32;
    let (cx, cy) = (pts.iter().map(|p| p[0]).sum::<f32>() / n, pts.iter().map(|p| p[1]).sum::<f32>() / n);
    let x0 = cx + fw.rng.uniform(-0.02, 0.02) * fw.w as f32;
    fw.rocket(x0, cy + 0.25 * fw.h as f32, cx, cy, WordFireworks::CLIMB, li);
  }

  fn burst(&mut self, fw: &mut Core, x: f32, y: f32, li: usize) {
    let (pts, col) = &self.letters[li];
    let col = *col;
    for &home in pts {
      self.stars.push(LetterStar { home, origin: [x, y], born: self.clock, col });
    }
    // plus a puff of loose stars around, so it reads as an explosion first
    let (h, rng) = (fw.h as f32, &mut fw.rng);
    for _ in 0..60 {
      let ang = rng.uniform(0.0, TAU);
      let sp = rng.uniform(0.3, 1.0) * 0.10 * h * 2.5;
      let life = rng.uniform(0.4, 0.8);
      fw.stars.push(Star::new([x, y], [ang.cos() * sp, ang.sin() * sp], col, life, 2.5));
    }
    for c in 0..3 {
      fw.flash[c] = fw.flash[c].max(col[c] * 0.12);
    }
  }

  fn busy(&self) -> bool {
    self.out_at.is_some_and(|o| self.clock < o)
  }

  fn active(&self) -> bool {
    !self.stars.is_empty() || self.out_at.is_some()
  }
}

/// Fireworks that write a word: a rocket per letter, left to right, and each burst throws
/// its stars onto the shape of its letter, where they stay twinkling and dripping embers,
/// so the word looks like a long-exposure photo of fireworks. When the whole word has
/// shone for a while it burns out, sagging and crackling. The sky behind the person goes
/// dark as for the plain fireworks (night); the word itself is in front of the person
/// (light), big, over the upper part of the picture. ~8 s; picking it again starts over.
pub struct WordFireworks {
  core: Core,
  word: Letters,
  font: Font,
}

impl WordFireworks {
  /// letter height, of the frame height
  pub const HEIGHT: f32 = 0.34;
  /// top edge of the word, of the frame height
  pub const TOP: f32 = 0.07;
  /// widest the word may get, of the frame width
  pub const WIDTH: f32 = 0.90;
  /// the word goes over the face: a shadow under it keeps it readable
  pub const BACKDROP: f32 = 0.55;
  /// s between the letters
  pub const STAGGER: f32 = 0.55;
  /// s a rocket climbs: a short one, from not far below its letter
  pub const CLIMB: f32 = 0.4;
  /// s for the stars to reach their places in the letter
  pub const FLY: f32 = 0.45;
  /// s the whole word shines after the last letter is complete
  pub const HOLD: f32 = 2.8;
  /// s to burn out
  pub const OUT: f32 = 1.4;
  /// shorter trails than the plain fireworks: the letters must stay sharp
  pub const DECAY: f32 = 0.78;
  /// light a letter star adds per frame
  pub const LGAIN: f32 = 0.35;
  /// px² of letter per star
  pub const DENSITY: f32 = 22.0;

  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> WordFireworks {
    WordFireworks {
      core: Core::new(w, h, fps, rng, Self::DECAY, Fireworks::DIM, Self::BACKDROP),
      word: Letters::default(),
      font: Font::load(200.0, &["Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold"]),
    }
  }

  pub fn active(&self) -> bool {
    self.core.active(&self.word)
  }

  pub fn stop(&mut self) {
    self.core.reset();
    self.word.clear();
  }

  /// Starts writing word (from the start, if a word is being written).
  pub fn trigger(&mut self, word: &str) {
    let (w, h) = (self.core.w as f32, self.core.h as f32);
    let (f, c) = (&self.font, &mut self.core);
    c.launches.clear();
    c.rockets.clear();
    self.word.clear();
    // PIL's getbbox: whole pixels, from the origin's left (or the ink's, if further left)
    // to the advance (or the ink's right end, if further right)
    let ink = f.bbox(word);
    let (l, t) = (ink[0].min(0.0).floor(), ink[1].floor());
    let (r, b) = (ink[2].max(f.length(word)).round(), ink[3].ceil());
    if r <= l || b <= t {
      return; // nothing to write
    }
    let scale = (Self::HEIGHT * h / (b - t)).min(Self::WIDTH * w / (r - l));
    let mask = f.mask(word, 0);
    let (ox, oy) = ((w - (r - l) * scale) / 2.0, Self::TOP * h);
    let chars: Vec<char> = word.chars().collect();
    for i in 0..chars.len() {
      // each letter: its pixels between the advances (x from the d.text origin)
      let pre: String = chars[..i].iter().collect();
      let upto: String = chars[..=i].iter().collect();
      let (lo, hi) = (f.length(&pre).floor() as i32, f.length(&upto).ceil() as i32);
      let mut ink: Vec<(i32, i32)> = Vec::new();
      for (my, row) in mask.fill.px.chunks_exact(mask.fill.w.max(1)).enumerate() {
        for (mx, &v) in row.iter().enumerate() {
          let x = mx as i32 + mask.x0;
          if v > 127 && x >= lo && x < hi {
            ink.push((x, my as i32 + mask.y0));
          }
        }
      }
      if ink.is_empty() {
        continue; // a space
      }
      let n = (ink.len() as f32 * scale * scale / Self::DENSITY).clamp(120.0, 600.0) as usize;
      // a sample without repeats (rng.choice(replace=False)): a partial shuffle
      let m = n.min(ink.len());
      for j in 0..m {
        let k = c.rng.range(j, ink.len());
        ink.swap(j, k);
      }
      let pts: Vec<[f32; 2]> =
        ink[..m].iter().map(|&(x, y)| [ox + (x as f32 - l + c.rng.random()) * scale, oy + (y as f32 - t + c.rng.random()) * scale]).collect();
      let li = self.word.letters.len();
      c.launches.push((li as f32 * Self::STAGGER, li));
      self.word.letters.push((pts, FW_LETTER_COLORS[li % FW_LETTER_COLORS.len()]));
    }
    if self.word.letters.is_empty() {
      return;
    }
    self.word.out_at = Some((self.word.letters.len() - 1) as f32 * Self::STAGGER + Self::CLIMB + Self::FLY + Self::HOLD);
  }

  pub fn step(&mut self) {
    self.core.step(&mut self.word);
    self.word.step(&mut self.core);
  }

  /// night and light on the same picture (the plain fireworks' render).
  pub fn render(&mut self, img: &mut Rgb, dim: f32) {
    self.night(img, dim);
    self.light(img);
  }

  /// The dark sky (behind the person; dim scales it), in place.
  pub fn night(&self, img: &mut Rgb, dim: f32) {
    self.core.night(img, dim);
  }

  /// The word and its sparks with a soft shadow under them (in front of the person), in
  /// place.
  pub fn light(&mut self, img: &mut Rgb) {
    self.core.light(img);
  }
}

// ---------------------------------------------------------------- sparks

/// Bare stars, no rockets and no night: for bursts other effects throw.
pub struct Sparks {
  core: Core,
}

impl Sparks {
  pub const DIM: f32 = 0.0;
  pub const DECAY: f32 = 0.75;

  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> Sparks {
    Sparks { core: Core::new(w, h, fps, rng, Self::DECAY, Self::DIM, Fireworks::BACKDROP) }
  }

  pub fn active(&self) -> bool {
    self.core.active(&Salvo)
  }

  pub fn stop(&mut self) {
    self.core.reset();
  }

  /// One star: at pos (full-res px) with velocity vel (px/s), colour col (0..1 RGB), life
  /// in s, and drag (with drag k a star travels v0 / k).
  pub fn add_star(&mut self, pos: [f32; 2], vel: [f32; 2], col: [f32; 3], life: f32, drag: f32) {
    self.core.stars.push(Star::new(pos, vel, col, life, drag));
  }

  pub fn step(&mut self) {
    self.core.step(&mut Salvo);
  }

  /// The sparks onto img, in place.
  pub fn light(&mut self, img: &mut Rgb) {
    self.core.light(img);
  }
}

// ---------------------------------------------------------------- mind blown

/// One puff of the mushroom cloud.
#[derive(Clone, Copy)]
struct Puff {
  x: f32,
  y: f32,
  r: f32,
  temp: f32,
  shade: f32,
  /// a lighter top-left (the cap puffs)
  hl: bool,
}

/// np.interp(temp, SMOKE[:, 0], SMOKE[:, 1:]): the cloud's colour at a temperature.
fn smoke_colour(temp: f32) -> [f32; 3] {
  let t = temp.clamp(SMOKE[0][0], SMOKE[SMOKE.len() - 1][0]);
  let i = SMOKE.windows(2).position(|p| t <= p[1][0]).unwrap_or(SMOKE.len() - 2);
  let (a, b) = (SMOKE[i], SMOKE[i + 1]);
  let f = if b[0] > a[0] { (t - a[0]) / (b[0] - a[0]) } else { 0.0 };
  std::array::from_fn(|c| a[c + 1] + (b[c + 1] - a[c + 1]) * f)
}

/// Mind blown: a white flash and a jolt, the top of your head bursts in sparks and a small
/// atomic mushroom cloud boils up right out of it: a fireball rising on a short column of
/// smoke and rolling into a cap that cools from white-hot through orange to brown-grey,
/// while a shockwave ring races out. Sized by the face (the cap about as wide as the head)
/// and shrunk further when there is not enough room above the head; the picture itself
/// stays as it is. The bang is the point, so the aftermath is short: ~3 s.
///
/// The jolt is the main loop's Shake: Python keeps a reference to it, here trigger() and
/// step() take it as a parameter (they kick it on the bang and on the rumble after it).
pub struct MindBlown {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  sparks: Sparks,
  t: Option<f32>,
  /// where it comes out of the head
  base: (f32, f32),
  stem_h: f32,
  cap_r: f32,
  /// puffs: (angle around, roll phase, size, shade) on the cap's torus
  cap: Vec<[f32; 4]>,
  /// (across, height, size, shade) on top of the cap
  dome: Vec<[f32; 4]>,
  /// (along, sideways jitter, size, shade) up the column
  stem: Vec<[f32; 4]>,
}

impl MindBlown {
  /// s for the cap to reach its height
  pub const RISE: f32 = 1.4;
  pub const FADE_AT: f32 = 2.3;
  pub const END: f32 = 3.2;
  /// s scale of the cooling, white-hot to dark, before it fades
  pub const COOL: f32 = 1.5;
  /// puffs
  pub const CAP: usize = 80;
  pub const DOME: usize = 22;
  pub const STEM: usize = 34;

  pub fn new(w: usize, h: usize, fps: f32, mut rng: Rng) -> MindBlown {
    let sparks = Sparks::new(w, h, fps, rng.fork());
    MindBlown {
      w,
      h,
      dt: 1.0 / fps,
      rng,
      sparks,
      t: None,
      base: (0.0, 0.0),
      stem_h: 0.0,
      cap_r: 0.0,
      cap: Vec::new(),
      dome: Vec::new(),
      stem: Vec::new(),
    }
  }

  pub fn active(&self) -> bool {
    self.t.is_some() || self.sparks.active()
  }

  pub fn stop(&mut self) {
    self.t = None;
    self.sparks.stop();
  }

  /// The bang over this head; kicks the shake.
  pub fn trigger(&mut self, head: Head, shake: &mut Shake) {
    let h = self.h as f32;
    let rng = &mut self.rng;
    self.t = Some(0.0);
    let Head { cx, top, fw, fh } = head;
    let by = top + 0.1 * fh; // where it comes out of the head
    // full size: a column half a face high, a cap about as wide as the head; smaller if the
    // top of the frame is in the way (cap top ~ column + 2.3 tube radii above the head)
    let (stem, cap) = (0.55 * fh, 0.5 * fw);
    let need = stem + 2.3 * 0.42 * cap;
    let f = ((by - 0.01 * h) / need).clamp(0.5, 1.0);
    self.stem_h = stem * f;
    self.cap_r = cap * f;
    // still no room (the head at the top edge): it grows out of the forehead instead, so
    // that the whole mushroom is in the picture
    self.base = (cx, by.max(0.01 * h + need * f));
    self.cap = (0..Self::CAP).map(|_| [rng.uniform(0.0, TAU), rng.uniform(0.0, TAU), rng.uniform(0.75, 1.25), rng.uniform(0.85, 1.0)]).collect();
    self.dome = (0..Self::DOME).map(|_| [rng.uniform(-1.0, 1.0), rng.random(), rng.uniform(0.8, 1.2), rng.uniform(0.85, 1.0)]).collect();
    self.stem = (0..Self::STEM).map(|_| [rng.random(), rng.normal(), rng.uniform(0.8, 1.2), rng.uniform(0.85, 1.0)]).collect();
    // the top of the head bursts
    for _ in 0..120 {
      let a = rng.uniform(PI, TAU); // upwards half
      let sp = rng.uniform(0.2, 1.0) * 2.0 * self.cap_r * 2.0; // with drag 2: they get ~2 cap radii far
      let s = SMOKE[rng.range(3, 6)];
      let life = rng.uniform(0.5, 1.1);
      self.sparks.add_star([self.base.0, self.base.1], [a.cos() * sp, a.sin() * sp], [s[1] / 255.0, s[2] / 255.0, s[3] / 255.0], life, 2.0);
    }
    shake.kick(0.025 * h);
  }

  /// One frame; kicks the shake again for the rumble after the bang.
  pub fn step(&mut self, shake: &mut Shake) {
    self.sparks.step();
    let Some(t0) = self.t else { return };
    let t = t0 + self.dt;
    self.t = Some(t);
    if t0 < 0.4 && 0.4 <= t {
      shake.kick(0.015 * self.h as f32); // the rumble after the bang
    }
    if t >= Self::END {
      self.t = None;
    }
  }

  /// The whole picture with the explosion, in place.
  pub fn render(&mut self, img: &mut Rgb) {
    let Some(t) = self.t else {
      self.sparks.light(img); // only sparks left
      return;
    };
    let (w, h) = (self.w, self.h);
    let (bx, by) = self.base;
    // light: the white flash, then the fireball glow warming the whole picture
    let (flash, warm) = ((1.0 - t / 0.25).max(0.0) * 0.7, (1.0 - t / 1.4).max(0.0) * 0.22);
    if flash > 0.0 || warm > 0.0 {
      let c = [255.0 * flash + 255.0 * warm, 255.0 * flash + 140.0 * warm, 255.0 * flash + 40.0 * warm];
      img.point(&screen_lut(1.0, c.map(|v| f64::from(v.min(255.0)))));
    }
    // the shockwave: a flat bright ring racing out from the head
    if (0.1..1.0).contains(&t) {
      let u = (t - 0.1) / 0.9;
      let (q, rx) = (4.0, u * 0.9 * w as f32);
      let mut ring = Gray::new(w / 4, h / 4);
      let b = [(bx - rx) / q, (by - 0.16 * rx) / q, (bx + rx) / q, (by + 0.16 * rx) / q];
      draw::ellipse_outline(&mut ring, b, [(255.0 * (1.0 - u).powf(1.5)) as u8], 3.0);
      ring.blur(1.5);
      if let Some((sx0, sy0, sx1, sy1)) = ring.bbox() {
        let mut blue = ring.clone();
        blue.point1(&scale_table(0.8));
        let ring3 = Rgb::merge(&ring, &ring, &blue);
        // only where the ring is (it is thin; the upscale reaches one small pixel further)
        let (rw, rh) = ring.size();
        let win = [sx0.saturating_sub(1) * w / rw, sy0.saturating_sub(1) * h / rh, ((sx1 + 1) * w).div_ceil(rw), ((sy1 + 1) * h).div_ceil(rh)];
        up_rows(img, 0, 0, w, h, &ring3, None, Some(win), add_row);
      }
    }
    self.cloud(img, t, bx, by);
    self.sparks.light(img);
  }

  fn cloud(&mut self, img: &mut Rgb, t: f32, bx: f32, by: f32) {
    let (w, h) = (self.w as f32, self.h as f32);
    let k = 1.0 - (1.0 - (t / Self::RISE).min(1.0)).powf(2.5);
    // ring radius, still growing
    let big_r = (0.15 + 0.85 * k) * self.cap_r * (1.0 + 0.15 * (t - Self::RISE).max(0.0) / 4.0);
    let rm = 0.42 * big_r; // tube radius
    let cy = by - self.stem_h * k - 0.6 * rm; // the cap rises on its column
    let stem_w = 0.3 * big_r;
    let cool = (t - 0.2).max(0.0);
    let fade = if t < Self::FADE_AT { 1.0 } else { (1.0 - (t - Self::FADE_AT) / (Self::END - Self::FADE_AT)).max(0.0) };
    // drawn back to front
    let mut order: Vec<Puff> = Vec::with_capacity(Self::STEM + Self::CAP + Self::DOME);
    // the column, scrolling up
    for &[v0, jit, sz, sh] in &self.stem {
      let v = (v0 + t * 0.35).rem_euclid(1.0);
      let y = by - v * (by - cy).max(0.0);
      let temp = 0.95 - cool / (0.8 * Self::COOL);
      order.push(Puff { x: bx + jit * stem_w * 0.35, y, r: stem_w * sz * (1.0 + 0.7 * (1.0 - v)), temp, shade: sh, hl: false });
    }
    // the cap: puffs on a rolling torus (seen a little from above) and a dome on top
    let mut ring: Vec<(f32, Puff)> = Vec::with_capacity(Self::CAP);
    for &[th, ph0, sz, sh] in &self.cap {
      let ph = ph0 + t * 1.3; // rolling: up on the outside, down on the inside
      let rr = big_r + rm * ph.cos();
      let (x, y) = (bx + rr * th.cos(), cy - rm * ph.sin() + 0.18 * rr * th.sin());
      let temp = (1.05 - cool / Self::COOL) * (0.8 + 0.25 * -ph.cos()); // the inside of the roll stays hotter
      ring.push((th.sin(), Puff { x, y, r: rm * sz, temp, shade: sh, hl: true }));
    }
    ring.sort_by(|a, b| a.0.total_cmp(&b.0));
    // back to front: the column, the far side of the ring, the dome, the near side
    order.extend(ring.iter().filter(|p| p.0 < 0.0).map(|p| p.1));
    for &[u, hgt, sz, sh] in &self.dome {
      let temp = 1.0 - cool / (0.95 * Self::COOL);
      order.push(Puff { x: bx + u * big_r * 0.6, y: cy - rm * (0.6 + 0.5 * hgt), r: rm * 1.15 * sz, temp, shade: sh, hl: true });
    }
    order.extend(ring.iter().filter(|p| p.0 >= 0.0).map(|p| p.1));
    if order.is_empty() {
      return;
    }
    let (mut ax, mut ay, mut zx, mut zy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in &order {
      let r = p.r.max(2.0);
      (ax, ay, zx, zy) = (ax.min(p.x - r), ay.min(p.y - r), zx.max(p.x + r), zy.max(p.y + r));
    }
    let (x0, y0) = ((ax - 4.0).max(0.0) as i32, (ay - 4.0).max(0.0) as i32);
    let (x1, y1) = ((zx + 4.0).min(w) as i32, (zy + 4.0).min(h) as i32);
    if x1 - x0 < 8 || y1 - y0 < 8 {
      return;
    }
    // puffs painted at half resolution onto a layer, back to front, then scaled up
    let (lw, lh) = ((x1 - x0) as usize / 2 + 1, (y1 - y0) as usize / 2 + 1);
    let (mut rgb, mut alpha) = (Rgb::new(lw, lh), Gray::new(lw, lh));
    for p in &order {
      let temp = (p.temp + 0.06 * (t * 9.0 + p.x).sin()).clamp(0.0, 1.0);
      let col = smoke_colour(temp).map(|c| c * p.shade);
      let r2 = ((p.r / 2.0) as i32).max(2);
      let mask = soft_disc(r2 as f32);
      let (px, py) = (((p.x - x0 as f32) / 2.0) as i32 - r2, ((p.y - y0 as f32) / 2.0) as i32 - r2);
      rgb.paste_color(col.map(|c| c as u8), px, py, &mask);
      alpha.paste_color([255], px, py, &mask);
      if p.hl {
        // a lighter top-left on the cap puffs: they look round
        let hr = ((r2 as f32 * 0.6) as i32).max(2);
        let light = col.map(|c| ((c * 1.08 + 6.0) as i32).min(255) as u8);
        let (hx, hy) = (px + r2 - hr - (r2 as f32 * 0.2) as i32, py + r2 - hr - (r2 as f32 * 0.28) as i32);
        rgb.paste_color(light, hx, hy, &soft_disc(hr as f32));
      }
    }
    rgb.blur(2.0);
    alpha.blur(2.0);
    if fade < 1.0 {
      alpha.point1(&scale_table(fade));
    }
    // img.paste(rgb, (x0, y0), alpha)
    up_rows(img, x0, y0, (x1 - x0) as usize, (y1 - y0) as usize, &rgb, Some(&alpha), None, paste_row);
  }
}

// ---------------------------------------------------------------- confetti

struct Piece {
  pos: [f32; 2],
  vel: [f32; 2],
  size: f32,
  theta: f32,
  spin: f32,
  phi: f32,
  flip: f32,
  sway: f32,
  ci: usize,
}

/// Two confetti cannons in the bottom corners: a few hundred paper pieces shoot up and
/// across, then flutter down in front of the person, tumbling (darker and lighter as they
/// flip over) and swaying. ~6 s; picking it again fires again.
pub struct Confetti {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  /// (seconds until it fires, pieces per cannon)
  volleys: Vec<(f32, usize)>,
  pieces: Vec<Piece>,
  t: f32,
}

impl Confetti {
  pub const COLORS: [[f32; 3]; 8] = [
    [255.0, 45.0, 70.0],
    [255.0, 200.0, 0.0],
    [30.0, 190.0, 255.0],
    [60.0, 225.0, 90.0],
    [255.0, 90.0, 205.0],
    [255.0, 135.0, 0.0],
    [150.0, 85.0, 255.0],
    [245.0, 245.0, 245.0],
  ];

  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> Confetti {
    Confetti { w, h, dt: 1.0 / fps, rng, volleys: Vec::new(), pieces: Vec::new(), t: 0.0 }
  }

  pub fn stop(&mut self) {
    self.volleys.clear();
    self.pieces.clear();
    self.t = 0.0;
  }

  pub fn active(&self) -> bool {
    !self.volleys.is_empty() || !self.pieces.is_empty()
  }

  pub fn trigger(&mut self) {
    self.volleys.extend([(0.0, 130), (0.45, 70)]);
  }

  fn fire(&mut self, n: usize) {
    let (w, h, rng) = (self.w as f32, self.h as f32, &mut self.rng);
    for side in [-1.0f32, 1.0] {
      // the left cannon aims up and to the right, the right one mirrored
      for _ in 0..n {
        let a = (-90.0 - side * 34.0f32).to_radians() + rng.normal() * 16f32.to_radians();
        let speed = rng.uniform(1.3, 2.7) * h;
        let flip = rng.uniform(6.0, 14.0) * *rng.choice(&[-1.0f32, 1.0]);
        self.pieces.push(Piece {
          pos: [w * (0.5 + side * 0.47) + rng.normal() * 0.01 * w, 1.02 * h],
          vel: [a.cos() * speed, a.sin() * speed],
          size: rng.uniform(0.024, 0.04) * h,
          theta: rng.uniform(0.0, PI),
          spin: rng.normal() * 4.0,
          phi: rng.uniform(0.0, TAU),
          flip,
          sway: rng.uniform(0.0, TAU),
          ci: rng.below(Self::COLORS.len()),
        });
      }
    }
  }

  pub fn step(&mut self) {
    if !self.active() {
      return;
    }
    let (dt, h) = (self.dt, self.h as f32);
    self.t += dt;
    let mut fire = Vec::new();
    self.volleys.retain_mut(|v| {
      v.0 -= dt;
      if v.0 <= 0.0 {
        fire.push(v.1);
      }
      v.0 > 0.0
    });
    for n in fire {
      self.fire(n);
    }
    let drag = (-2.6 * dt).exp(); // a lot of air drag: paper flutters
    for p in &mut self.pieces {
      p.vel[1] += 0.8 * h * dt; // gravity, against
      p.vel = [p.vel[0] * drag, p.vel[1] * drag];
      p.vel[0] += (self.t * 2.6 + p.sway).sin() * 0.35 * h * dt; // swaying
      p.pos = [p.pos[0] + p.vel[0] * dt, p.pos[1] + p.vel[1] * dt];
      p.theta += p.spin * dt;
      p.phi += p.flip * dt;
    }
    self.pieces.retain(|p| p.pos[1] < 1.06 * h);
  }

  /// Draws the pieces onto img in place: small polygons, flat colours, cheap.
  pub fn render(&self, img: &mut Rgb) {
    for p in &self.pieces {
      let a = p.size * 0.5;
      let b = a * 0.55 * p.phi.cos(); // seen edge-on as it flips over
      let (s, c) = p.theta.sin_cos();
      let (u, v) = ([c * a, s * a], [-s * b, c * b]);
      let [x, y] = p.pos;
      let quad = [(x + u[0] + v[0], y + u[1] + v[1]), (x + u[0] - v[0], y + u[1] - v[1]), (x - u[0] - v[0], y - u[1] - v[1]), (x - u[0] + v[0], y - u[1] + v[1])];
      let k = 0.55 + 0.45 * p.phi.cos().abs();
      let col = Self::COLORS[p.ci].map(|c| (c * k) as u8);
      draw::polygon(img, &quad, col);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::face::FaceTrack;
  use crate::testkit;
  use std::time::Instant;

  const FPS: f32 = 30.0;
  /// trigger 1.2 s in, like the Python test videos (swtest.sh)
  const AT: usize = 36;
  /// every how many frames one is saved
  const SAVE: usize = 5;

  /// Per-frame timings by part (step, night, light, ...): avg and worst of their sum over
  /// the frames the effect was on, and the avg of each part.
  #[derive(Default)]
  struct Timing {
    parts: Vec<(&'static str, f64)>,
    cur: Vec<(&'static str, f64)>,
    frames: Vec<f64>,
  }

  impl Timing {
    fn time<T>(&mut self, part: &'static str, f: impl FnOnce() -> T) -> T {
      let t0 = Instant::now();
      let r = f();
      self.cur.push((part, t0.elapsed().as_secs_f64() * 1e3));
      r
    }

    /// The end of a frame: counted when the effect was on.
    fn frame(&mut self, on: bool) {
      if on {
        self.frames.push(self.cur.iter().map(|p| p.1).sum());
        for &(name, ms) in &self.cur {
          match self.parts.iter_mut().find(|p| p.0 == name) {
            Some(p) => p.1 += ms,
            None => self.parts.push((name, ms)),
          }
        }
      }
      self.cur.clear();
    }

    fn report(&self, name: &str) {
      let n = self.frames.len().max(1) as f64;
      let worst = self.frames.iter().copied().fold(0.0, f64::max);
      let parts: Vec<String> = self.parts.iter().map(|(p, ms)| format!("{p} {:.2}", ms / n)).collect();
      eprintln!(
        "{name}: {} active frames, {:.2} ms avg, {:.2} ms worst per frame ({})",
        self.frames.len(),
        self.frames.iter().sum::<f64>() / n,
        worst,
        parts.join(", ")
      );
    }
  }

  fn head(sc: &testkit::Scene) -> Head {
    let mut track = FaceTrack::new(sc.img.w, sc.img.h);
    track.update(sc.face);
    track.head(Some(&sc.person))
  }

  /// Fireworks behind the person, the main loop's way: night and light on the background,
  /// the person composited over it.
  #[test]
  #[ignore]
  fn particles_fireworks() {
    let Some(sc) = testkit::scene() else { return };
    let out = testkit::out_dir("particles_fireworks");
    let mut fw = Fireworks::new(sc.img.w, sc.img.h, FPS, Rng::new(7));
    let mut tm = Timing::default();
    for i in 0..600 {
      if i == AT {
        fw.trigger();
      }
      let mut bg = sc.img.clone();
      tm.time("step", || fw.step());
      let on = fw.active();
      if on {
        // fw.render(bg) in two parts
        tm.time("night", || fw.night(&mut bg, 1.0));
        tm.time("light", || fw.light(&mut bg));
      }
      tm.frame(on);
      bg.composite(&sc.img, &sc.person); // the person in front
      if i % SAVE == 0 {
        testkit::save(&out, i, &bg);
      }
      if i > AT && !on {
        break;
      }
    }
    tm.report("fireworks");
  }

  fn word(name: &str, text: &str) {
    let Some(sc) = testkit::scene() else { return };
    let out = testkit::out_dir(name);
    let t0 = Instant::now();
    let mut wfw = WordFireworks::new(sc.img.w, sc.img.h, FPS, Rng::new(7));
    eprintln!("{name}: new() {:.1} ms (font)", t0.elapsed().as_secs_f64() * 1e3);
    let mut tm = Timing::default();
    for i in 0..600 {
      if i == AT {
        let t0 = Instant::now();
        wfw.trigger(text);
        eprintln!("{name}: trigger {:.1} ms, out at {:?} s", t0.elapsed().as_secs_f64() * 1e3, wfw.word.out_at);
        eprintln!("  font bbox {:?}, length {:.2}", wfw.font.bbox(text), wfw.font.length(text));
        for (pts, _) in &wfw.word.letters {
          let (mut a, mut b, mut s) = ([f32::MAX; 2], [f32::MIN; 2], [0f32; 2]);
          for p in pts {
            a = [a[0].min(p[0]), a[1].min(p[1])];
            b = [b[0].max(p[0]), b[1].max(p[1])];
            s = [s[0] + p[0], s[1] + p[1]];
          }
          let n = pts.len() as f32;
          eprintln!("  letter: {} stars, mean ({:.1}, {:.1}), x {:.1}..{:.1}, y {:.1}..{:.1}", pts.len(), s[0] / n, s[1] / n, a[0], b[0], a[1], b[1]);
        }
      }
      let mut img = sc.img.clone();
      tm.time("step", || wfw.step());
      let on = wfw.active();
      if on {
        tm.time("night", || wfw.night(&mut img, 1.0)); // the background
        img.composite(&sc.img, &sc.person); // the person over it
        tm.time("light", || wfw.light(&mut img)); // the word in front
      }
      tm.frame(on);
      if i % SAVE == 0 {
        testkit::save(&out, i, &img);
      }
      if i > AT && !on {
        break;
      }
    }
    tm.report(name);
  }

  #[test]
  #[ignore]
  fn particles_word_crisp() {
    word("particles_word_crisp", "CRISP");
  }

  #[test]
  #[ignore]
  fn particles_word_cetin() {
    word("particles_word_cetin", "CETIN");
  }

  #[test]
  #[ignore]
  fn particles_mind() {
    let Some(sc) = testkit::scene() else { return };
    let out = testkit::out_dir("particles_mind");
    let head = head(&sc);
    eprintln!("head {head:?}");
    let mut mind = MindBlown::new(sc.img.w, sc.img.h, FPS, Rng::new(7));
    let mut shake = Shake::new(Rng::new(8));
    let mut tm = Timing::default();
    for i in 0..600 {
      if i == AT {
        mind.trigger(head, &mut shake);
      }
      let mut img = sc.img.clone();
      tm.time("step", || mind.step(&mut shake));
      let on = mind.active();
      if on {
        tm.time("render", || mind.render(&mut img));
      }
      tm.frame(on);
      shake.apply(&mut img);
      if i % SAVE == 0 || (AT..AT + 30).contains(&i) {
        testkit::save(&out, i, &img);
      }
      if i > AT && !on {
        break;
      }
    }
    tm.report("mind blown");
  }

  #[test]
  #[ignore]
  fn particles_confetti() {
    let Some(sc) = testkit::scene() else { return };
    let out = testkit::out_dir("particles_confetti");
    let mut cf = Confetti::new(sc.img.w, sc.img.h, FPS, Rng::new(7));
    let mut tm = Timing::default();
    for i in 0..600 {
      if i == AT {
        cf.trigger();
      }
      let mut img = sc.img.clone();
      tm.time("step", || cf.step());
      let on = cf.active();
      if on {
        tm.time("render", || cf.render(&mut img));
      }
      tm.frame(on);
      if i % SAVE == 0 {
        testkit::save(&out, i, &img);
      }
      if i > AT && !on {
        break;
      }
    }
    tm.report("confetti");
  }
}
