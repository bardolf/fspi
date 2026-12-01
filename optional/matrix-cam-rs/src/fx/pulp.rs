//! Pulp: the chapter title card and the pulp magazine cover mode. These are Rust only: the
//! Python filter stays as it was and has none of them.

use std::f32::consts::TAU;
use std::path::PathBuf;

use crate::canvas::{Filter, Gray, Rgb, Rgba};
use crate::draw;
use crate::rng::Rng;
use crate::text::{self, Font};

/// A chapter title card: a hard cut to black, white serif lettering (a small spaced-out
/// line with the chapter, the title under it), a little film grain and gate weave, then a
/// hard cut back. Every run takes the next chapter of the list; ~/.config/matrix-cam/
/// chapters.txt changes the list: a chapter per line, "Kapitola třetí|Deploy v pátek" (a
/// line without "|" is a title alone; empty lines and "#" lines are skipped). ~3 s.
pub struct Chapter {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  /// the next chapter of the list
  n: usize,
  card: Gray,
  grain: Vec<Gray>,
  dy: i32,
  t: Option<f32>,
  /// the fonts, loaded up front (fontconfig and the font files take ~30 ms: not at the cut)
  title_f: Font,
  label_f: Font,
}

impl Chapter {
  pub const DEFAULT: &[&str] = &[
    "Kapitola třetí|Deploy v pátek",
    "Kapitola čtvrtá|Hotfix na produkci",
    "Kapitola pátá|Code review, které nikdo nečetl",
    "Kapitola šestá|Merge konflikt",
    "Epilog|Retrospektiva",
  ];
  const HOLD: f32 = 3.2;

  pub fn new(w: usize, h: usize, fps: f32, mut rng: Rng) -> Chapter {
    let grain = (0..4).map(|_| Gray::from_vec(w, h, (0..w * h).map(|_| rng.below(22) as u8).collect())).collect();
    let hf = h as f32;
    let title_f = Font::load((0.085 * hf).round(), &["Liberation Serif:bold", "DejaVu Serif:bold", "Noto Serif:bold"]);
    let label_f = Font::load((0.04 * hf).round(), &["Liberation Serif", "DejaVu Serif", "Noto Serif"]);
    Chapter { w, h, dt: 1.0 / fps, rng, n: 0, card: Gray::new(w, h), grain, dy: 0, t: None, title_f, label_f }
  }

  pub fn active(&self) -> bool {
    self.t.is_some()
  }

  pub fn stop(&mut self) {
    self.t = None;
  }

  fn chapters() -> Vec<String> {
    let file = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/matrix-cam/chapters.txt"));
    let text = file.and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    let list: Vec<String> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect();
    if list.is_empty() { Self::DEFAULT.iter().map(|s| s.to_string()).collect() } else { list }
  }

  pub fn trigger(&mut self) {
    let list = Self::chapters();
    let line = &list[self.n % list.len()];
    self.n += 1;
    let (label, title) = line.split_once('|').map(|(a, b)| (a.trim(), b.trim())).unwrap_or(("", line.trim()));
    self.card = self.card(label, title);
    self.dy = 0;
    self.t = Some(0.0);
  }

  /// The lettering on black: the label in small spaced-out capitals, the title under it,
  /// the pair a little above the middle; both made smaller when they are too long.
  fn card(&self, label: &str, title: &str) -> Gray {
    let (w, h) = (self.w, self.h);
    let (wf, hf) = (w as f32, h as f32);
    let mut card = Gray::new(w, h);
    let mut tf = self.title_f.sized(self.title_f.size);
    while tf.length(title) > 0.86 * wf && tf.size > 16.0 {
      tf = tf.sized((tf.size * 0.92).floor());
    }
    let label: Vec<String> = label.to_uppercase().chars().map(String::from).collect();
    let width = |f: &Font| label.iter().map(|c| f.length(c)).sum::<f32>() + 0.2 * f.size * label.len().saturating_sub(1) as f32;
    let mut lf = self.label_f.sized(self.label_f.size);
    while width(&lf) > 0.86 * wf && lf.size > 10.0 {
      lf = lf.sized((lf.size * 0.92).floor());
    }
    let (track, lw) = (0.2 * lf.size, width(&lf));
    // heights of the ink (capitals), so that the pair sits where it looks centred
    let lb = lf.ink_bbox("KAPITOLA");
    let tb = tf.ink_bbox(title);
    let (lh, gap) = if label.is_empty() { (0.0, 0.0) } else { (lb[3] - lb[1], 0.9 * lf.size) };
    let top = (hf - (lh + gap + tb[3] - tb[1])) / 2.0 - 0.02 * hf;
    let mut x = (wf - lw) / 2.0;
    for c in &label {
      text::text(&mut card, x, top - lb[1], c, &lf, [205]);
      x += lf.length(c) + track;
    }
    text::text(&mut card, (wf - tf.length(title)) / 2.0, top + lh + gap - tb[1], title, &tf, [255]);
    card
  }

  pub fn step(&mut self) {
    if let Some(t) = self.t {
      let t = t + self.dt;
      self.t = (t < Self::HOLD).then_some(t);
    }
  }

  pub fn render(&mut self, img: &mut Rgb) {
    if self.t.is_none() {
      return;
    }
    if self.rng.random() < 0.15 {
      self.dy = self.rng.integers(-1, 2); // the film weaving in the gate
    }
    let grain = &self.grain[self.rng.below(self.grain.len())];
    let flick = self.rng.uniform(0.93, 1.0);
    let (w, h) = (self.w, self.h);
    for y in 0..h {
      let sy = (y as i32 - self.dy).clamp(0, h as i32 - 1) as usize;
      let (card, g) = (&self.card.px[sy * w..(sy + 1) * w], &grain.px[y * w..(y + 1) * w]);
      for ((p, &c), &n) in img.px[y * w * 3..(y + 1) * w * 3].chunks_exact_mut(3).zip(card).zip(g) {
        p.fill(((f32::from(c) + f32::from(n)) * flick).min(255.0) as u8);
      }
    }
  }
}

/// "Pulp" mode: you on the cover of a cheap 1940s pulp magazine. Sunburst rays in yellow
/// and orange instead of the room, a red masthead with the title in big yellow letters
/// (behind your head, as on real covers), a price tag and a tilted yellow blurb in front;
/// all of it printed: saturated warm inks, a coarse halftone screen with the plates a
/// little out of register, on yellowed paper with worn edges and corners, a crease and a
/// coffee ring. MATRIX_CAM_PULP="TITLE|BLURB" (in ~/.config/matrix-cam/env) changes the
/// texts. An on/off mode: Clear all switches it off.
pub struct Pulp {
  pub on: bool,
  /// what makes the layers (back from its thread once they are made: the month changes)
  maker: Option<Maker>,
  /// the layers being made: ~250 ms at 720p, on a thread of their own, so that the first
  /// switch-on does not stop the picture; the mode shows once they are there
  making: Option<std::thread::JoinHandle<(Layers, Maker)>>,
  layers: Option<Layers>,
  frames: u32,
}

struct Maker {
  w: usize,
  h: usize,
  rng: Rng,
  title: String,
  blurb: String,
}

struct Layers {
  /// the sunburst with the masthead: everything behind you
  art: Rgb,
  /// in front of you: the price tag, the blurb
  front: Vec<(Rgba, i32, i32)>,
  /// per channel, the halftone threshold (its own screen angle each, values evenly spread)
  screen: Rgb,
  paper: Rgb,
  /// where the ink has rubbed off (255: bare paper), the same in all three channels (so
  /// that the print runs straight along the rows)
  wear: Rgb,
  /// the month on the masthead
  month: usize,
}

impl Pulp {
  pub const DEFAULT: &str = "CRISP FICTION|KDO ROZBIL PIPELINE?";
  const RED: [u8; 3] = [178, 30, 26];
  const YELLOW: [u8; 3] = [255, 212, 38];
  const INK: [u8; 3] = [24, 16, 14];
  const CREAM: [u8; 3] = [240, 226, 180];
  /// halftone: how hard the dots are, and how much of the picture they make (of 256)
  const SHARP: i32 = 3;
  const DOTS: i32 = 141;
  /// the plates out of register: where the red and the blue channel slipped to (px)
  const SLIP: [(i32, i32); 3] = [(2, 1), (0, 0), (-1, 2)];
  /// screen angles per channel (degrees)
  const ANGLES: [f32; 3] = [15.0, 75.0, 0.0];

  pub fn new(w: usize, h: usize, rng: Rng) -> Pulp {
    let env = std::env::var("MATRIX_CAM_PULP").unwrap_or_default();
    let text = if env.trim().is_empty() { Self::DEFAULT.to_string() } else { env.trim().to_string() };
    let (title, blurb) = text.split_once('|').unwrap_or((&text, ""));
    let maker = Maker { w, h, rng, title: title.trim().to_uppercase(), blurb: blurb.trim().to_uppercase() };
    Pulp { on: false, maker: Some(maker), making: None, layers: None, frames: 0 }
  }

  /// On, and its layers made.
  pub fn active(&self) -> bool {
    self.on && self.layers.is_some()
  }

  pub fn step(&mut self) {
    if !self.on {
      return;
    }
    if self.layers.is_none()
      && self.making.is_none()
      && let Some(mut m) = self.maker.take()
    {
      let spawned = std::thread::Builder::new().name("pulp".into()).spawn(move || {
        let l = m.make();
        (l, m)
      });
      match spawned {
        Ok(j) => self.making = Some(j),
        Err(e) => eprintln!("matrix-cam-rs: pulp cover: {e}"),
      }
    }
    if self.making.as_ref().is_some_and(|j| j.is_finished()) {
      let (l, m) = self.making.take().unwrap().join().expect("pulp layers");
      (self.layers, self.maker) = (Some(l), Some(m));
    }
    // the month on the masthead, checked every half a minute (a cover left on over the 1st)
    self.frames = self.frames.wrapping_add(1);
    if self.frames % 900 == 0
      && let (Some(l), Some(m)) = (self.layers.as_mut(), self.maker.as_ref())
      && month_now() != l.month
    {
      l.art = Maker::sunburst(m.w, m.h);
      l.month = m.masthead(&mut l.art);
    }
  }

  /// The room behind you: the cover's art with the masthead.
  pub fn behind(&mut self, bg: &mut Rgb) {
    if let Some(l) = &self.layers {
      bg.px.copy_from_slice(&l.art.px);
    }
  }
}

impl Maker {
  fn make(&mut self) -> Layers {
    let (w, h) = (self.w, self.h);
    let mut art = Self::sunburst(w, h);
    let month = self.masthead(&mut art);
    let front = self.labels();
    let screen = Self::screens(w, h);
    let (paper, wear) = self.paper();
    Layers { art, front, screen, paper, wear: wear.to_rgb(), month }
  }

  /// Rays from behind your head, yellow and orange, darkening to red-brown at the edges.
  fn sunburst(w: usize, h: usize) -> Rgb {
    let (c1, c2, edge) = ([255.0, 206.0, 64.0], [242.0, 128.0, 36.0], [150.0, 34.0, 22.0]);
    let (cx, cy) = (0.5 * w as f32, 0.42 * h as f32);
    let mut art = Rgb::new(w, h);
    for y in 0..h {
      for x in 0..w {
        let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
        let ray = ((dy.atan2(dx) * 10.0).sin() * 3.0).clamp(-1.0, 1.0) * 0.5 + 0.5;
        let rr = (dx / (0.5 * w as f32)).hypot(dy / (0.5 * h as f32));
        let dark = 0.85 * ((rr - 0.35) / 0.85).clamp(0.0, 1.0).powf(1.2);
        let mut p = [0u8; 3];
        for c in 0..3 {
          let v = c2[c] + (c1[c] - c2[c]) * ray;
          p[c] = (v + (edge[c] - v) * dark) as u8;
        }
        art.set(x, y, p);
      }
    }
    art
  }

  /// The red band at the top with the title, and the black strip under it with the issue;
  /// the month written there.
  fn masthead(&self, art: &mut Rgb) -> usize {
    let (w, h) = (self.w as f32, self.h as f32);
    let band = (0.19 * h).round();
    art.fill_rect(0, 0, w as i32, band as i32, Pulp::RED);
    let strip = (0.235 * h).round();
    art.fill_rect(0, band as i32, w as i32, strip as i32, Pulp::INK);
    // the title: big, slanted, yellow with a black outline and a hard shadow, in the band
    // right of the price tag
    let base = Font::load((0.17 * h).round(), &["DejaVu Sans Condensed:bold:oblique", "DejaVu Sans:bold"]);
    let mut f = base.sized(base.size);
    while f.length(&self.title) > 0.78 * w && f.size > 12.0 {
      f = base.sized((f.size * 0.94).floor());
    }
    let b = f.ink_bbox(&self.title);
    let x = 0.17 * w + (0.8 * w - (b[2] - b[0])) / 2.0 - b[0];
    let y = (band - (b[3] - b[1])) / 2.0 - b[1];
    let stroke = 2.max((f.size / 16.0) as usize);
    let sh = (0.012 * h).round();
    text::text_stroked(art, x + sh, y + sh, &self.title, &f, Pulp::INK, stroke, Pulp::INK);
    text::text_stroked(art, x, y, &self.title, &f, Pulp::YELLOW, stroke, Pulp::INK);
    // the issue line
    let small = Font::load((0.03 * h).round(), &["DejaVu Sans Condensed:bold", "DejaVu Sans:bold"]);
    let month_i = month_now();
    let month = MONTHS[month_i];
    let mid = "★ NAPÍNAVÉ PŘÍBĚHY ZE SPRINTŮ A PORAD ★";
    let sb = small.ink_bbox("Č. 42");
    let ty = band + ((strip - band) - (sb[3] - sb[1])) / 2.0 - sb[1];
    text::text(art, 0.19 * w, ty, "Č. 42", &small, Pulp::CREAM);
    text::text(art, 0.19 * w + (0.78 * w - small.length(mid)) / 2.0, ty, mid, &small, Pulp::CREAM);
    text::text(art, 0.97 * w - small.length(month), ty, month, &small, Pulp::CREAM);
    month_i
  }

  /// The price tag (top left, over the band's edge) and the blurb (bottom left, tilted).
  fn labels(&self) -> Vec<(Rgba, i32, i32)> {
    let (w, h) = (self.w as f32, self.h as f32);
    let mut out = Vec::new();
    // price tag: a yellow disc with a black rim
    let r = (0.085 * h).round();
    let n = (2.0 * r + 4.0) as usize;
    let mut tag = Rgba::new(n, n);
    let c = n as f32 / 2.0;
    draw::ellipse(&mut tag, [c - r, c - r, c + r, c + r], [Pulp::INK[0], Pulp::INK[1], Pulp::INK[2], 255]);
    let ri = r - (0.006 * h).max(3.0);
    draw::ellipse(&mut tag, [c - ri, c - ri, c + ri, c + ri], [Pulp::YELLOW[0], Pulp::YELLOW[1], Pulp::YELLOW[2], 255]);
    let f = Font::load((0.075 * h).round(), &["DejaVu Sans Condensed:bold", "DejaVu Sans:bold"]);
    let b = f.ink_bbox("10¢");
    text::text(&mut tag, c - (b[0] + b[2]) / 2.0, c - (b[1] + b[3]) / 2.0, "10¢", &f, [Pulp::INK[0], Pulp::INK[1], Pulp::INK[2], 255]);
    let tag = tag.rotate_expand(12.0);
    let (tx, ty) = (0.085 * w, 0.215 * h);
    out.push((tag.clone(), (tx - tag.w as f32 / 2.0) as i32, (ty - tag.h as f32 / 2.0) as i32));
    // blurb: black on a yellow box with a black frame, tilted up to the right
    if !self.blurb.is_empty() {
      let f = Font::load((0.058 * h).round(), &["DejaVu Sans Condensed:bold", "DejaVu Sans:bold"]);
      let mut f = f.sized(f.size);
      while f.length(&self.blurb) > 0.6 * w && f.size > 12.0 {
        f = f.sized((f.size * 0.94).floor());
      }
      let b = f.ink_bbox(&self.blurb);
      let (px, py) = (0.4 * f.size, 0.3 * f.size);
      let (bw, bh) = ((b[2] - b[0] + 2.0 * px).ceil() as usize, (b[3] - b[1] + 2.0 * py).ceil() as usize);
      let mut boxed = Rgba::new(bw, bh);
      let ink = [Pulp::INK[0], Pulp::INK[1], Pulp::INK[2], 255];
      boxed.fill(ink);
      let fr = (0.005 * h).max(3.0);
      draw::rectangle(&mut boxed, [fr, fr, bw as f32 - fr, bh as f32 - fr], [Pulp::YELLOW[0], Pulp::YELLOW[1], Pulp::YELLOW[2], 255]);
      text::text(&mut boxed, px - b[0], py - b[1], &self.blurb, &f, ink);
      let boxed = boxed.rotate_expand(4.0);
      let (x, y) = (0.035 * w, h - boxed.h as f32 - 0.055 * h);
      out.push((boxed, x as i32, y as i32));
    }
    out
  }

  /// The halftone thresholds: per channel a round-dot screen at its own angle, the values
  /// spread evenly over 0..255 (through their histogram), so that the dots of a channel
  /// at v cover (255 - v)/255 of the paper and the tones survive the print.
  fn screens(w: usize, h: usize) -> Rgb {
    let p = (h as f32 / 120.0).round().max(4.0); // the dot pitch, px
    let mut screen = Rgb::new(w, h);
    for (c, deg) in Pulp::ANGLES.iter().enumerate() {
      let (s, co) = deg.to_radians().sin_cos();
      let mut f = vec![0f32; w * h];
      for y in 0..h {
        for x in 0..w {
          let (xf, yf) = (x as f32, y as f32);
          let (u, v) = (xf * co + yf * s, -xf * s + yf * co);
          f[y * w + x] = 0.5 + 0.25 * ((TAU * u / p).cos() + (TAU * v / p).cos());
        }
      }
      const BINS: usize = 4096;
      let mut hist = vec![0u32; BINS];
      for &v in &f {
        hist[((v * BINS as f32) as usize).min(BINS - 1)] += 1;
      }
      let mut cdf = vec![0u8; BINS];
      let mut acc = 0u64;
      for (i, &n) in hist.iter().enumerate() {
        acc += u64::from(n);
        cdf[i] = (acc * 255 / (w * h) as u64) as u8;
      }
      for (i, &v) in f.iter().enumerate() {
        screen.px[i * 3 + c] = cdf[((v * BINS as f32) as usize).min(BINS - 1)];
      }
    }
    screen
  }

  /// Yellowed paper (blotchy, fibrous, browner at the edges, a coffee ring and a crease)
  /// and where the ink has rubbed off (along the edges, the corners, the crease).
  fn paper(&mut self) -> (Rgb, Gray) {
    let (w, h) = (self.w, self.h);
    let (wf, hf) = (w as f32, h as f32);
    let rng = &mut self.rng;
    // slow blotches: noise at 1/32 size, smoothly enlarged
    let (bw, bh) = (w / 32 + 2, h / 32 + 2);
    let blot = Gray::from_vec(bw, bh, (0..bw * bh).map(|_| rng.below(256) as u8).collect()).resize(w, h, Filter::Bicubic);
    let wblot = Gray::from_vec(bw, bh, (0..bw * bh).map(|_| rng.below(256) as u8).collect()).resize(w, h, Filter::Bicubic);
    let base = [236.0, 222.0, 184.0];
    let (rx, ry, rr) = (0.84 * wf, 0.7 * hf, 0.105 * hf); // the coffee ring
    let crease = |y: f32| 0.63 * wf + 0.01 * wf * (y / hf * 3.0).sin();
    let mut paper = Rgb::new(w, h);
    let mut wear = Gray::new(w, h);
    for y in 0..h {
      let yf = y as f32 + 0.5;
      let xc = crease(yf);
      for x in 0..w {
        let xf = x as f32 + 0.5;
        let i = y * w + x;
        let fine = rng.normal();
        let b = f32::from(blot.px[i]) / 255.0 - 0.5;
        // browner towards the edges
        let d = xf.min(wf - xf).min(yf).min(hf - yf);
        let edge = (1.0 - d / (0.12 * hf)).clamp(0.0, 1.0).powi(2);
        // the coffee ring: a dark rim, a faint stain inside, uneven around
        let (dx, dy) = (xf - rx, yf - ry);
        let dist = dx.hypot(dy);
        let uneven = 1.0 + 0.35 * (3.0 * dy.atan2(dx) + 1.0).sin();
        let ring = uneven * (0.8 * (-((dist - rr) / (0.006 * hf)).powi(2)).exp() + 0.2 * (-((dist - rr) / (0.02 * hf)).powi(2)).exp())
          + if dist < rr { 0.06 } else { 0.0 };
        // the crease: a lighter ridge with a shadow just right of it
        let cr = xf - xc;
        let fold = 0.05 * (-(cr / 1.5).powi(2)).exp() - 0.07 * (-((cr - 2.5) / 2.5).powi(2)).exp();
        let mut p = [0u8; 3];
        for c in 0..3 {
          let brown = [0.10, 0.14, 0.26][c];
          let stain = [0.10, 0.18, 0.32][c];
          let v = (base[c] + 18.0 * b + 4.0 * fine * if c == 2 { 0.7 } else { 1.0 }) * (1.0 - brown * edge) * (1.0 - stain * ring.min(1.2))
            * (1.0 + fold);
          p[c] = v.clamp(0.0, 255.0) as u8;
        }
        paper.set(x, y, p);
        // rubbed off: near the edges (most at the corners) and along the crease, in specks
        let dc = [(0.0, 0.0), (wf, 0.0), (0.0, hf), (wf, hf)].iter().map(|&(cx, cy)| (xf - cx).hypot(yf - cy)).fold(f32::MAX, f32::min);
        let worn = 0.75 * (-d / 6.0).exp() + 0.55 * (-dc / (0.06 * hf)).exp() + 0.5 * (-(cr / 1.3).powi(2)).exp();
        let n = 0.6 * (f32::from(wblot.px[i]) / 255.0 - 0.5) + 0.25 * rng.normal();
        wear.px[i] = (((worn + n - 0.55) * 4.0).clamp(0.0, 1.0) * 255.0) as u8;
      }
    }
    wear.blur(0.7);
    (paper, wear)
  }

}

impl Pulp {
  /// The print: the labels in front, then inks, halftone, paper and wear over the picture.
  pub fn render(&mut self, img: &mut Rgb) {
    let Some(l) = &self.layers else { return };
    let (w, h) = (img.w, img.h);
    for (lab, x, y) in &l.front {
      img.alpha_composite(lab, *x, *y);
    }
    // inks: more saturated, more contrast, warmer
    let (s, k, warm) = (1.4, 1.15, [6.0, 0.0, -12.0]);
    let lw = [0.299, 0.587, 0.114];
    let mut m = [0f32; 12];
    for i in 0..3 {
      for j in 0..3 {
        m[4 * i + j] = k * ((1.0 - s) * lw[j] + if i == j { s } else { 0.0 });
      }
      m[4 * i + 3] = 128.0 * (1.0 - k) + warm[i];
    }
    img.convert_matrix(m);
    let src = img.clone();
    let mut row = vec![0u8; w * 3];
    for y in 0..h {
      // the plates slipped: each ink comes from a little way off
      for (c, &(dx, dy)) in Self::SLIP.iter().enumerate() {
        let sy = (y as i32 - dy).clamp(0, h as i32 - 1) as usize;
        let srow = &src.px[sy * w * 3..(sy + 1) * w * 3];
        for x in 0..w {
          let sx = (x as i32 - dx).clamp(0, w as i32 - 1) as usize;
          row[x * 3 + c] = srow[sx * 3 + c];
        }
      }
      let r = y * w * 3..(y + 1) * w * 3;
      let (screen, paper, wear) = (&l.screen.px[r.clone()], &l.paper.px[r.clone()], &l.wear.px[r.clone()]);
      for ((((o, &v), &s), &p), &wr) in img.px[r].iter_mut().zip(&row).zip(screen).zip(paper).zip(wear) {
        let (v, s, p, wr) = (i32::from(v), i32::from(s), i32::from(p), i32::from(wr));
        let dot = ((v - s) * Self::SHARP + 128).clamp(0, 255);
        let v = (v * (256 - Self::DOTS) + dot * Self::DOTS) >> 8; // halftone, partly
        let v = (v * p * 257) >> 16; // ink on paper
        *o = (v + (((p - v) * wr * 257) >> 16)) as u8; // and rubbed off
      }
    }
  }
}

const MONTHS: [&str; 12] = [
  "LEDEN", "ÚNOR", "BŘEZEN", "DUBEN", "KVĚTEN", "ČERVEN", "ČERVENEC", "SRPEN", "ZÁŘÍ", "ŘÍJEN", "LISTOPAD", "PROSINEC",
];

/// This month, 0..11 (local time).
fn month_now() -> usize {
  // SAFETY: time(NULL) and localtime_r with valid pointers
  unsafe {
    let t = libc::time(std::ptr::null_mut());
    let mut tm: libc::tm = std::mem::zeroed();
    libc::localtime_r(&t, &mut tm);
    tm.tm_mon.clamp(0, 11) as usize
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::testkit;

  /// A look at both on the test scene.
  #[test]
  #[ignore]
  fn pulp_look() {
    let Some(sc) = testkit::scene() else { return };
    let (w, h) = (sc.img.w, sc.img.h);
    let out = testkit::out_dir("pulp");
    // chapter card
    let mut ch = Chapter::new(w, h, 30.0, Rng::new(2));
    ch.trigger();
    let mut img = sc.img.clone();
    ch.render(&mut img);
    testkit::save(&out, 0, &img);
    // pulp cover
    let mut p = Pulp::new(w, h, Rng::new(3));
    p.on = true;
    while !p.active() {
      p.step();
      std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut bg = sc.img.clone();
    p.behind(&mut bg);
    bg.composite(&sc.img, &sc.person);
    let t0 = std::time::Instant::now();
    p.render(&mut bg);
    eprintln!("pulp render {:?}", t0.elapsed());
    testkit::save(&out, 1, &bg);
  }
}
