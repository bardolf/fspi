//! A split-flap clock on the wall: the time on flaps that fold over, as on the old station
//! boards and flip clocks.

use crate::canvas::{Filter, Gray, Rgb, Rgba};
use crate::draw;
use crate::rng::Rng;
use crate::text::{self, Font};

/// "Flip clock" mode: a split-flap clock hanging on the wall in the top right corner,
/// behind you (step in front of it and you hide it): hours and minutes on big flaps,
/// seconds on small ones. When a digit changes its top half folds down over the bottom,
/// and the new bottom half drops into place. Switched on, every flap first rolls through
/// a few digits to the time, as a station board settles. Drawn sharp also over the blurred
/// room, so that it can be read. Local time. Clear all switches it off.
pub struct FlipClock {
  dt: f32,
  rng: Rng,
  pub on: bool,
  was_on: bool,
  /// where the housing goes (its top left), and the shadow's
  x0: i32,
  y0: i32,
  housing: Rgba,
  shadow: Gray,
  /// per flap: the cards it shows (big or small), where its top half goes
  flaps: [Flap; 6],
  big: Cards,
  small: Cards,
  /// the second shown, so that the time is read once a second only
  second: i64,
}

/// One digit's flap: the digit shown, the one it is to show, and a fold under way.
struct Flap {
  big: bool,
  x: i32,
  y: i32,
  shown: u8,
  target: u8,
  /// a fold from shown to `to`, 0..1
  fold: Option<(u8, f32)>,
  /// rolling in after the switch-on: one digit after another, quickly, to the target
  rolling: bool,
}

/// The halves of the ten digit cards at one size (rounded corners as alpha).
struct Cards {
  w: usize,
  /// the height of one half
  hh: usize,
  /// the gap between the halves (the split, housing showing through)
  gap: usize,
  top: Vec<Rgba>,
  bottom: Vec<Rgba>,
}

impl Cards {
  /// Cards of w x h (both halves and the gap), digits in font.
  fn new(w: usize, h: usize, font: &Font) -> Cards {
    let gap = (h / 40).max(2);
    let hh = (h - gap) / 2;
    let full_h = 2 * hh;
    let r = (0.09 * w as f32).max(2.0);
    let mut shape = Gray::new(w, full_h);
    draw::rounded_rectangle(&mut shape, [0.0, 0.0, w as f32 - 1.0, full_h as f32 - 1.0], r, [255]);
    let (mut top, mut bottom) = (Vec::new(), Vec::new());
    for d in 0..10u8 {
      // a dark card, lit from above: lighter at the top of each half, darkest by the split
      let mut card = Rgba::new(w, full_h);
      for y in 0..full_h {
        let (half, v) = if y < hh { (0, y as f32 / hh as f32) } else { (1, (y - hh) as f32 / hh as f32) };
        let k = if half == 0 { 1.0 - 0.35 * v } else { 0.82 - 0.22 * v };
        let c = [(58.0 * k) as u8, (58.0 * k) as u8, (62.0 * k) as u8, 255];
        for x in 0..w {
          card.px[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&c);
        }
      }
      let s = d.to_string();
      let b = font.ink_bbox(&s);
      let (x, y) = ((w as f32 - (b[2] - b[0])) / 2.0 - b[0], (full_h as f32 - (b[3] - b[1])) / 2.0 - b[1]);
      text::text(&mut card, x, y, &s, font, [238, 234, 222, 255]);
      for (a, &m) in card.px.chunks_exact_mut(4).zip(&shape.px) {
        a[3] = m;
      }
      top.push(card.crop(0, 0, w as i32, hh as i32));
      bottom.push(card.crop(0, hh as i32, w as i32, full_h as i32));
    }
    Cards { w, hh, gap, top, bottom }
  }
}

impl FlipClock {
  const FLIP: f32 = 0.32; // s: one fold (both halves)
  const ROLL: f32 = 0.11; // s: one fold while rolling in

  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> FlipClock {
    let k = 0.9 * h as f32 / 720.0;
    let px = |v: f32| (v * k).round().max(1.0) as usize;
    let font = Font::load(1.0, &["DejaVu Sans Condensed:bold", "DejaVu Sans:bold"]);
    let (bw, bh, sw, sh) = (px(54.0), px(82.0), px(34.0), px(52.0));
    let big = Cards::new(bw, bh, &font.sized((0.9 * bh as f32).round()));
    let small = Cards::new(sw, sh, &font.sized((0.9 * sh as f32).round()));
    let (pad, pair, colon, gap2) = (px(11.0), px(4.0), px(18.0), px(12.0));
    let big_h = 2 * big.hh + big.gap;
    let small_h = 2 * small.hh + small.gap;
    let hw = pad + 2 * big.w + pair + colon + 2 * big.w + pair + gap2 + 2 * small.w + pair + pad;
    let hh = pad + big_h + pad;
    let (x0, y0) = ((w as f32 - 0.035 * w as f32 - hw as f32) as i32, (0.06 * h as f32) as i32);
    // the flaps: where each card's top half goes, in the housing
    let mut xs = Vec::new();
    let mut x = pad;
    for (i, &(cw, gap)) in [(big.w, pair), (big.w, colon), (big.w, pair), (big.w, gap2), (small.w, pair), (small.w, 0)].iter().enumerate() {
      let y = if i < 4 { pad } else { pad + big_h - small_h };
      xs.push((x as i32, y as i32));
      x += cw + gap;
    }
    let flap = |i: usize| Flap { big: i < 4, x: xs[i].0, y: xs[i].1, shown: 0, target: 0, fold: None, rolling: false };
    let flaps = std::array::from_fn(flap);
    // the housing: a dark case with rounded corners, a lighter rim along the top, the two
    // dots between hours and minutes and the hinge pins of every flap
    let r = px(10.0) as f32;
    let mut housing = Rgba::new(hw, hh);
    draw::rounded_rectangle(&mut housing, [0.0, 0.0, hw as f32 - 1.0, hh as f32 - 1.0], r, [72, 72, 76, 255]);
    draw::rounded_rectangle(&mut housing, [1.0, px(2.0) as f32, hw as f32 - 2.0, hh as f32 - 2.0], r, [20, 20, 22, 255]);
    let cx = (pad + 2 * big.w + pair + colon / 2) as f32;
    let dot = px(3.0) as f32;
    for f in [0.36, 0.64] {
      let cy = (pad as f32 + big_h as f32 * f).round();
      draw::ellipse(&mut housing, [cx - dot, cy - dot, cx + dot, cy + dot], [150, 148, 140, 255]);
    }
    for f in &flaps {
      let (cw, half, gap) = if f.big { (big.w, big.hh, big.gap) } else { (small.w, small.hh, small.gap) };
      let (pw, ph) = (px(2.0) as f32, px(7.0) as f32);
      let cy = (f.y as usize + half) as f32 + gap as f32 / 2.0;
      for xx in [f.x as f32 - pw, (f.x as usize + cw) as f32] {
        draw::rectangle(&mut housing, [xx, cy - ph / 2.0, xx + pw - 1.0, cy + ph / 2.0], [96, 96, 100, 255]);
      }
    }
    // its soft shadow on the wall, down and to the left of the light
    let blur = px(9.0) as f32;
    let m = (3.0 * blur) as usize;
    let mut shadow = Gray::new(hw + 2 * m, hh + 2 * m);
    draw::rounded_rectangle(&mut shadow, [m as f32, m as f32, (m + hw) as f32 - 1.0, (m + hh) as f32 - 1.0], r, [150]);
    shadow.blur(blur);
    FlipClock { dt: 1.0 / fps, rng, on: false, was_on: false, x0, y0, housing, shadow, flaps, big, small, second: -1 }
  }

  pub fn active(&self) -> bool {
    self.on
  }

  /// The time now, local: (seconds since the epoch, [H, H, M, M, S, S]).
  fn now() -> (i64, [u8; 6]) {
    // SAFETY: time(NULL) and localtime_r with valid pointers
    unsafe {
      let t = libc::time(std::ptr::null_mut());
      let mut tm: libc::tm = std::mem::zeroed();
      libc::localtime_r(&t, &mut tm);
      let d = |v: libc::c_int| [(v / 10) as u8, (v % 10) as u8];
      let (h, m, s) = (d(tm.tm_hour), d(tm.tm_min), d(tm.tm_sec));
      (t, [h[0], h[1], m[0], m[1], s[0], s[1]])
    }
  }

  pub fn step(&mut self) {
    if !self.on {
      self.was_on = false;
      return;
    }
    let (t, digits) = Self::now();
    if t != self.second || !self.was_on {
      self.second = t;
      for (f, &d) in self.flaps.iter_mut().zip(&digits) {
        f.target = d;
      }
    }
    if !self.was_on {
      // switched on: each flap starts a few digits back and rolls in
      self.was_on = true;
      for f in &mut self.flaps {
        f.shown = (f.target + 10 - self.rng.integers(2, 7) as u8) % 10;
        (f.fold, f.rolling) = (None, true);
      }
    }
    let dt = self.dt;
    for f in &mut self.flaps {
      if let Some((to, u)) = f.fold {
        let u = u + dt / if f.rolling { Self::ROLL } else { Self::FLIP };
        if u >= 1.0 {
          (f.shown, f.fold) = (to, None);
        } else {
          f.fold = Some((to, u));
        }
      }
      if f.fold.is_none() && f.shown != f.target {
        // rolling in: through every digit; after that straight to the new one (a real
        // clock's card set has only the digits of its place, so it is one fold either way)
        let to = if f.rolling { (f.shown + 1) % 10 } else { f.target };
        f.fold = Some((to, 0.0));
      }
      if f.rolling && f.fold.is_none() && f.shown == f.target {
        f.rolling = false;
      }
    }
  }

  /// A card half scaled to height hh (folding: seen at an angle), a little wider by w_k,
  /// darkened by shade; its top left where it lands.
  fn folded(half: &Rgba, hh: usize, w_k: f32, shade: f32) -> Rgba {
    let w = ((half.w as f32 * w_k).round() as usize).max(1);
    let mut s = half.resize(w, hh.max(1), Filter::Bilinear);
    for p in s.px.chunks_exact_mut(4) {
      for c in &mut p[..3] {
        *c = (f32::from(*c) * shade) as u8;
      }
    }
    s
  }

  /// The clock on the wall (bg: the room behind you).
  pub fn render(&mut self, bg: &mut Rgb) {
    if !self.on {
      return;
    }
    let blur_m = (self.shadow.w as i32 - self.housing.w as i32) / 2;
    let (sx, sy) = (self.x0 - blur_m - (self.housing.h / 14) as i32, self.y0 - blur_m + (self.housing.h / 9) as i32);
    bg.paste_color([0, 0, 0], sx, sy, &self.shadow);
    bg.alpha_composite(&self.housing, self.x0, self.y0);
    for f in &self.flaps {
      let c = if f.big { &self.big } else { &self.small };
      let (x, y) = (self.x0 + f.x, self.y0 + f.y);
      let yb = y + (c.hh + c.gap) as i32; // the bottom half's top
      let hinge = y + c.hh as i32 + c.gap as i32 / 2;
      let Some((to, u)) = f.fold else {
        bg.alpha_composite(&c.top[f.shown as usize], x, y);
        bg.alpha_composite(&c.bottom[f.shown as usize], x, yb);
        continue;
      };
      // behind the fold: the new top half already, the old bottom half still
      bg.alpha_composite(&c.top[to as usize], x, y);
      bg.alpha_composite(&c.bottom[f.shown as usize], x, yb);
      let half_pi = std::f32::consts::FRAC_PI_2;
      if u < 0.5 {
        // the old top half folding down towards you: shorter, wider at the near edge, darker
        let a = u / 0.5 * half_pi;
        let hh = (c.hh as f32 * a.cos()).round() as usize;
        if hh > 0 {
          let s = Self::folded(&c.top[f.shown as usize], hh, 1.0 + 0.07 * a.sin(), 1.0 - 0.55 * a.sin());
          bg.alpha_composite(&s, x - (s.w as i32 - c.w as i32) / 2, hinge - hh as i32);
        }
      } else {
        // the new bottom half dropping from level to hanging, lit more as it comes down
        let b = (u - 0.5) / 0.5 * half_pi;
        let hh = (c.hh as f32 * b.sin()).round() as usize;
        if hh > 0 {
          let s = Self::folded(&c.bottom[to as usize], hh, 1.0 + 0.07 * b.cos(), 0.5 + 0.5 * b.sin());
          bg.alpha_composite(&s, x - (s.w as i32 - c.w as i32) / 2, yb);
        }
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::testkit;

  /// The clock on the test scene, still and in the middle of folds.
  #[test]
  #[ignore]
  fn clock_look() {
    let Some(sc) = testkit::scene() else { return };
    let (w, h) = (sc.img.w, sc.img.h);
    let out = testkit::out_dir("clock");
    let mut c = FlipClock::new(w, h, 30.0, Rng::new(5));
    c.on = true;
    for i in 0..40 {
      c.step();
      if i % 4 == 1 {
        let mut img = sc.img.clone();
        let t0 = std::time::Instant::now();
        c.render(&mut img);
        if i == 1 {
          eprintln!("clock render {:?}", t0.elapsed());
        }
        let mut bg = img.clone();
        bg.composite(&sc.img, &sc.person);
        testkit::save(&out, i / 4, &bg);
      }
    }
  }
}
