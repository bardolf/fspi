//! "Into the bushes" mode: the old meme gesture of backing slowly into a hedge until it
//! closes over you, pretending you were never there. Our own hedge, drawn leaf by leaf.

use crate::canvas::{Filter, Gray, Rgb, lut1};
use crate::draw;
use crate::face::Head;
use crate::rng::Rng;

/// Switched on, a thick hedge takes the place of the room behind you; after a moment you
/// back slowly into it: you get smaller (further away) and darker, and its leaves close
/// in from the sides until the last ones cover your face, and only the hedge is left,
/// a leaf stirring now and then. Switched off, you come back out and the room returns.
/// Clear all (the panic key) ends it at once.
pub struct Bush {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  pub on: bool,
  /// the hedge instead of the room, 0..1
  k: f32,
  /// standing in front of it before backing in (s)
  hold: f32,
  /// how far into the hedge you are, 0..1 (1: gone)
  p: f32,
  /// the leaves moving: 1 while you move, dying down after
  stir: f32,
  t: f32,
  /// made the first time it is switched on, on a thread of its own (~35 ms: not on the
  /// frame); the hedge comes in once it is there
  made: Option<Made>,
  making: Option<std::thread::JoinHandle<Made>>,
  make_rng: Option<Rng>,
  /// the front leaves laid out around you (at each switch-on, from where you are)
  laid: bool,
  /// where you back in to: the middle of your face
  cx: f32,
  cy: f32,
}

struct Made {
  /// the hedge behind you
  hedge: Rgb,
  /// the leaves in front of you, in no order yet
  leaves: Vec<Leaf>,
  /// the front leaves drawn, and per pixel when its leaf closes (0..254 of the way
  /// in, 255: no leaf there)
  front: Rgb,
  order: Gray,
}

struct Leaf {
  x: f32,
  y: f32,
  len: f32,
  wid: f32,
  ang: f32,
  col: [f32; 3],
}

impl Bush {
  const FADE: f32 = 0.5; // s: the hedge coming in (and going)
  const HOLD: f32 = 0.7; // s: in front of it before backing in
  const IN: f32 = 3.4; // s: backing in
  const OUT: f32 = 1.1; // s: coming back out
  const BACK: f32 = 0.12; // how much smaller you get, gone in

  pub fn new(w: usize, h: usize, fps: f32, mut rng: Rng) -> Bush {
    let make_rng = Some(rng.fork());
    Bush {
      w,
      h,
      dt: 1.0 / fps,
      rng,
      making: None,
      make_rng,
      on: false,
      k: 0.0,
      hold: 0.0,
      p: 0.0,
      stir: 0.0,
      t: 0.0,
      made: None,
      laid: false,
      cx: w as f32 / 2.0,
      cy: h as f32 / 2.0,
    }
  }

  pub fn active(&self) -> bool {
    (self.on && self.made.is_some()) || self.k > 0.0
  }

  /// At once, no backing out: the panic key.
  pub fn stop(&mut self) {
    (self.k, self.hold, self.p, self.stir) = (0.0, 0.0, 0.0, 0.0);
    self.laid = false;
  }

  pub fn step(&mut self) {
    if self.on && self.made.is_none() && self.making.is_none() {
      let (w, h, rng) = (self.w, self.h, self.make_rng.take().unwrap_or_else(|| self.rng.fork()));
      match std::thread::Builder::new().name("bush".into()).spawn(move || Self::make(w, h, rng)) {
        Ok(j) => self.making = Some(j),
        Err(e) => eprintln!("matrix-cam-rs: bush: {e}"),
      }
    }
    if self.making.as_ref().is_some_and(|j| j.is_finished()) {
      self.made = Some(self.making.take().unwrap().join().expect("the hedge"));
    }
    if !self.active() {
      self.t = 0.0; // (a clock left running for days would lose its fractions)
      return;
    }
    let dt = self.dt;
    self.t += dt;
    let p0 = self.p;
    if self.on {
      if self.k < 1.0 {
        self.k = (self.k + dt / Self::FADE).min(1.0);
      } else if self.hold < Self::HOLD {
        self.hold += dt;
      } else {
        self.p = (self.p + dt / Self::IN).min(1.0);
      }
    } else if self.p > 0.0 {
      self.p = (self.p - dt / Self::OUT).max(0.0);
    } else if self.k > 0.0 {
      self.k = (self.k - dt / Self::FADE).max(0.0);
      self.hold = 0.0;
      if self.k == 0.0 {
        self.laid = false; // next time around wherever you are then
      }
    }
    self.stir = if self.p != p0 { 1.0 } else { self.stir * (-dt / 0.45).exp() };
  }

  /// A leaf: a pointed lens, split along its midrib into a lit and a shaded half.
  fn draw_leaf(img: &mut Rgb, l: &Leaf, shade: f32) {
    const N: usize = 8;
    let (s, c) = l.ang.sin_cos();
    let at = |u: f32, v: f32| (l.x + u * c - v * s, l.y + u * s + v * c);
    let side = |sign: f32| -> Vec<(f32, f32)> {
      let mut pts: Vec<(f32, f32)> = (0..=N)
        .map(|i| {
          let u = -1.0 + 2.0 * i as f32 / N as f32;
          at(u * l.len / 2.0, sign * l.wid / 2.0 * (1.0 - u * u))
        })
        .collect();
      pts.push(at(l.len / 2.0, 0.0));
      pts.push(at(-l.len / 2.0, 0.0));
      pts
    };
    let col = |k: f32| l.col.map(|v| (v * k).clamp(0.0, 255.0) as u8);
    draw::polygon(img, &side(1.0), col(shade));
    draw::polygon(img, &side(-1.0), col(1.0));
  }

  /// Leaves spread over the frame: coverage times the frame's area, sizes len (of the
  /// height), brightness k; lit from above.
  fn leaves(w: usize, h: usize, rng: &mut Rng, coverage: f32, len: (f32, f32), k: f32) -> Vec<Leaf> {
    let (wf, hf) = (w as f32, h as f32);
    let mean = (len.0 + len.1) / 2.0 * hf;
    let n = (coverage * wf * hf / (0.667 * mean * 0.45 * mean)) as usize;
    (0..n)
      .map(|_| {
        let (x, y) = (rng.uniform(-0.02 * wf, 1.02 * wf), rng.uniform(-0.02 * hf, 1.02 * hf));
        let len = rng.uniform(len.0, len.1) * hf;
        let light = k * (0.8 + 0.35 * (1.0 - y / hf)) * rng.uniform(0.75, 1.15);
        let (r, g, b) = (rng.uniform(30.0, 85.0), rng.uniform(95.0, 160.0), rng.uniform(25.0, 55.0));
        Leaf { x, y, len, wid: len * rng.uniform(0.38, 0.52), ang: rng.uniform(0.0, std::f32::consts::TAU), col: [r * light, g * light, b * light] }
      })
      .collect()
  }

  fn make(w: usize, h: usize, mut rng: Rng) -> Made {
    let rng = &mut rng;
    // the hedge: dark depths, then three layers of leaves, each nearer and brighter
    let mut hedge = Rgb::filled(w, h, [10, 28, 10]);
    for (cov, len, k) in [(1.3, (0.035, 0.055), 0.42), (1.0, (0.032, 0.05), 0.68), (0.8, (0.03, 0.048), 1.0)] {
      for l in Self::leaves(w, h, rng, cov, len, k) {
        Self::draw_leaf(&mut hedge, &l, 0.8);
      }
    }
    // volume: big soft patches of shadow and light, as on a real clipped hedge
    let (bw, bh) = (w / 48 + 2, h / 48 + 2);
    let lumps = Gray::from_vec(bw, bh, (0..bw * bh).map(|_| rng.below(256) as u8).collect()).resize(w, h, Filter::Bicubic);
    for (p, &v) in hedge.px.chunks_exact_mut(3).zip(&lumps.px) {
      let k = 0.6 + 0.6 * f32::from(v) / 255.0;
      for c in p {
        *c = (f32::from(*c) * k).min(255.0) as u8;
      }
    }
    // the leaves that close over you: nearer, so bigger and brighter
    let leaves = Self::leaves(w, h, rng, 1.7, (0.05, 0.08), 1.1);
    Made { hedge, leaves, front: Rgb::new(w, h), order: Gray::filled(w, h, [255]) }
  }

  /// The front leaves around you: those far from your face close first, those on it
  /// last; drawn so that the leaf that closes first lies on top.
  fn lay(&mut self, head: Head) {
    let (wf, hf) = (self.w as f32, self.h as f32);
    (self.cx, self.cy) = (head.cx, head.top + 1.05 * head.fh);
    let (cx, cy) = (self.cx, self.cy);
    let made = self.made.as_mut().unwrap();
    let mut when: Vec<(f32, usize)> = made
      .leaves
      .iter()
      .enumerate()
      .map(|(i, l)| {
        let d = ((l.x - cx) / (0.28 * wf)).hypot((l.y - cy) / (0.5 * hf)).min(1.0);
        ((0.97 - 0.85 * d + self.rng.uniform(-0.07, 0.07)).clamp(0.0, 0.99), i)
      })
      .collect();
    when.sort_by(|a, b| b.0.total_cmp(&a.0));
    made.front.fill([0, 0, 0]);
    made.order.fill([255]);
    for (t, i) in when {
      Self::draw_leaf(&mut made.front, &made.leaves[i], 0.78);
      Self::draw_leaf_gray(&mut made.order, &made.leaves[i], (t * 254.0) as u8);
    }
    self.laid = true;
  }

  /// The same lens shape as draw_leaf, in one value (for the order map).
  fn draw_leaf_gray(img: &mut Gray, l: &Leaf, v: u8) {
    const N: usize = 8;
    let (s, c) = l.ang.sin_cos();
    let at = |u: f32, v: f32| (l.x + u * c - v * s, l.y + u * s + v * c);
    let mut pts: Vec<(f32, f32)> = (0..=N)
      .map(|i| {
        let u = -1.0 + 2.0 * i as f32 / N as f32;
        at(u * l.len / 2.0, l.wid / 2.0 * (1.0 - u * u))
      })
      .collect();
    pts.extend((0..=N).rev().map(|i| {
      let u = -1.0 + 2.0 * i as f32 / N as f32;
      at(u * l.len / 2.0, -l.wid / 2.0 * (1.0 - u * u))
    }));
    draw::polygon(img, &pts, [v]);
  }

  /// img: the picture so far (you over the room, tinted); raw: the camera picture (you,
  /// untinted); person: the person mask; tint: the green Matrix tint of the rest.
  pub fn render(&mut self, img: &mut Rgb, raw: &Rgb, person: &Gray, head: Head, tint: f32) {
    if !self.active() || self.made.is_none() {
      return;
    }
    if !self.laid {
      self.lay(head);
    }
    let (w, h) = (self.w, self.h);
    let e = self.p * self.p * (3.0 - 2.0 * self.p); // eased
    let made = self.made.as_ref().unwrap();
    // the hedge instead of the room; in the tint of the rest: when it is all hedge, the
    // whole picture is tinted at the end, while it comes and goes the hedge alone
    let tint_all = self.k >= 1.0;
    if tint_all {
      img.px.copy_from_slice(&made.hedge.px);
    } else if tint > 0.01 {
      let mut hedge = made.hedge.clone();
      crate::fx::tint(&mut hedge, tint);
      img.blend(&hedge, self.k);
    } else {
      img.blend(&made.hedge, self.k);
    }
    // you, backing in: smaller towards your face (further away), darker, fading as the
    // last leaves close
    let op = 1.0 - ((e - 0.6) / 0.37).clamp(0.0, 1.0);
    if op > 0.0 {
      // smaller about the middle of your face: only the part of the frame with you in it
      // (the mask's box), scaled down and put back so that that point stays where it was
      if let Some((x0, y0, x1, y1)) = person.bbox() {
        let s = 1.0 - Self::BACK * e;
        let (bw, bh) = (x1 - x0, y1 - y0);
        let (sw, sh) = (((bw as f32 * s).round() as usize).max(1), ((bh as f32 * s).round() as usize).max(1));
        let (ox, oy) = ((self.cx + (x0 as f32 - self.cx) * s).round() as i32, (self.cy + (y0 as f32 - self.cy) * s).round() as i32);
        let (x0, y0, x1, y1) = (x0 as i32, y0 as i32, x1 as i32, y1 as i32);
        let (mut you, mut mask) = (raw.crop(x0, y0, x1, y1), person.crop(x0, y0, x1, y1));
        if (sw, sh) != (bw, bh) {
          (you, mask) = (you.resize(sw, sh, Filter::Bilinear), mask.resize(sw, sh, Filter::Bilinear));
        }
        you.scale(1.0 - 0.45 * e);
        if !tint_all {
          crate::fx::tint(&mut you, tint);
        }
        if op < 1.0 {
          mask.point1(&lut1(|v| v * op));
        }
        img.paste_masked(&you, ox, oy, &mask);
      }
    }
    // the front leaves that have closed by now, stirring while you move
    let a = 0.4 + 1.6 * self.stir;
    let (dx, dy) = (((self.t * 11.0).sin() * a).round() as i32, ((self.t * 15.0 + 1.0).sin() * 0.7 * a).round() as i32);
    let thr = (e * 255.0) as u8;
    if thr > 0 {
      for y in 0..h {
        let sy = (y as i32 - dy).clamp(0, h as i32 - 1) as usize;
        let (orow, frow) = (&made.order.px[sy * w..(sy + 1) * w], &made.front.px[sy * w * 3..(sy + 1) * w * 3]);
        let drow = &mut img.px[y * w * 3..(y + 1) * w * 3];
        for x in 0..w {
          let sx = (x as i32 - dx).clamp(0, w as i32 - 1) as usize;
          if orow[sx] < thr {
            drow[x * 3..x * 3 + 3].copy_from_slice(&frow[sx * 3..sx * 3 + 3]);
          }
        }
      }
    }
    if tint_all {
      crate::fx::tint(img, tint);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::face::FaceTrack;
  use crate::testkit;

  /// Backing in on the test scene: a frame at a few points of the way.
  #[test]
  #[ignore]
  fn bush_look() {
    let Some(sc) = testkit::scene() else { return };
    let (w, h) = (sc.img.w, sc.img.h);
    let out = testkit::out_dir("bush");
    let mut tr = FaceTrack::new(w, h);
    tr.update(sc.face);
    let head = tr.head(Some(&sc.person));
    let mut b = Bush::new(w, h, 30.0, Rng::new(4));
    b.on = true;
    while !b.active() {
      b.step();
      std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let mut i = 0;
    for n in 0..170 {
      b.step();
      if n % 24 == 0 {
        let mut img = sc.img.clone();
        let t0 = std::time::Instant::now();
        b.render(&mut img, &sc.img, &sc.person, head, 0.0);
        eprintln!("frame {n}: {:?}", t0.elapsed());
        testkit::save(&out, i, &img);
        i += 1;
      }
    }
  }
}
