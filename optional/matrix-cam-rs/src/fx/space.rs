//! Space opera: the jump to hyperspace, the opening titles scrolling into the stars, and the
//! hologram mode (Hyperspace, Crawl, Hologram and starfield of the Python filter).

use std::path::PathBuf;

use crate::canvas::{Filter, Gray, Rgb, lut1, scale_lut};
use crate::draw;
use crate::rng::Rng;
use crate::text::Font;

/// Still stars on black: n dots of random brightness, a few bigger ones, a faint glow.
pub fn starfield(w: usize, h: usize, rng: &mut Rng, n: usize) -> Rgb {
  let mut img = Rgb::new(w, h);
  for _ in 0..n {
    let (x, y) = (rng.uniform(0.0, w as f32), rng.uniform(0.0, h as f32));
    let b = rng.uniform(0.3, 1.0).powi(2);
    let c = [(255.0 * b * rng.uniform(0.8, 1.0)) as u8, (255.0 * b * rng.uniform(0.88, 1.0)) as u8, (255.0 * b) as u8];
    let r = if rng.random() < 0.07 { rng.uniform(1.2, 1.9) } else { 0.7 };
    draw::ellipse(&mut img, [x - r, y - r, x + r, y + r], c);
  }
  let mut glow = img.clone();
  glow.blur(2.0);
  glow.point(&scale_lut([1.6; 3]));
  img.add(&glow);
  img
}

/// Jump to hyperspace: the room behind you goes dark and fills with stars, they stretch
/// into streaks rushing past faster and faster, a flash, a moment in a blue tunnel of light,
/// another flash, and the stars stand still again before the room comes back. The stars fly
/// at you in 3-D, each streak from where a star was a moment ago to where it is now (drawn
/// at half size); behind you with the person mask, the flashes and the blue light on you
/// too. ~3.6 s.
pub struct Hyperspace {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  sw: usize,
  sh: usize,
  tunnel: Rgb,
  t: Option<f32>,
  x: Vec<f32>,
  y: Vec<f32>,
  z: Vec<f32>,
  kicked: bool,
}

impl Hyperspace {
  const N: usize = 420;
  const DARK: f32 = 0.5;
  const GO: f32 = 1.4;
  const JUMP: f32 = 1.45;
  const ARRIVE: f32 = 2.8;
  const BACK: f32 = 3.0;
  const END: f32 = 3.6;
  const F: f32 = 0.55; // focal length, of the width

  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> Hyperspace {
    let (sw, sh) = (w / 2, h / 2);
    let mut tunnel = Rgb::new(sw, sh);
    for y in 0..sh {
      for x in 0..sw {
        let r = (x as f32 - sw as f32 / 2.0).hypot(y as f32 - sh as f32 / 2.0) / (sw as f32 / 2.0);
        let ring = 0.12 + 0.55 * (-((r - 0.55) / 0.35).powi(2)).exp(); // the tunnel: bright in a ring
        tunnel.set(x, y, [(ring * 35.0) as u8, (ring * 105.0) as u8, (ring * 255.0) as u8]);
      }
    }
    Hyperspace { w, h, dt: 1.0 / fps, rng, sw, sh, tunnel, t: None, x: vec![], y: vec![], z: vec![], kicked: false }
  }

  pub fn active(&self) -> bool {
    self.t.is_some()
  }

  pub fn stop(&mut self) {
    self.t = None;
  }

  pub fn trigger(&mut self) {
    self.t = Some(0.0);
    let rng = &mut self.rng;
    self.x = (0..Self::N).map(|_| rng.uniform(-1.4, 1.4)).collect();
    self.y = (0..Self::N).map(|_| rng.uniform(-0.8, 0.8)).collect();
    self.z = (0..Self::N).map(|_| rng.uniform(0.1, 2.0)).collect();
    self.kicked = false;
  }

  /// How fast the stars come (depth per second), and for how long a streak is exposed.
  fn speed(t: f32) -> (f32, f32) {
    if t < Self::DARK {
      (0.08, 0.04)
    } else if t < Self::GO {
      (0.08 + 7.0 * ((t - Self::DARK) / (Self::GO - Self::DARK)).powi(3), 0.04)
    } else if t < Self::ARRIVE {
      (9.0, 0.06)
    } else {
      (0.05, 0.04) // arrived: the streaks snap back into stars
    }
  }

  /// shake: the jolt of the jump (the Python effect kicks the shared Shake it holds).
  pub fn step(&mut self, shake: &mut super::Shake) {
    let Some(t) = self.t.as_mut() else { return };
    *t += self.dt;
    let t = *t;
    if t >= Self::END {
      self.t = None;
      return;
    }
    let (v, _) = Self::speed(t);
    for i in 0..Self::N {
      self.z[i] -= v * self.dt;
      if self.z[i] < 0.05 {
        // past us: far away again, somewhere else
        self.z[i] += 1.95;
        self.x[i] = self.rng.uniform(-1.4, 1.4);
        self.y[i] = self.rng.uniform(-0.8, 0.8);
      }
    }
    if t < Self::ARRIVE {
      // the tunnel turns, slowly
      let a = self.tunnel_k() * 0.5 * self.dt;
      let (s, c) = a.sin_cos();
      for i in 0..Self::N {
        let (x, y) = (self.x[i], self.y[i]);
        self.x[i] = x * c - y * s;
        self.y[i] = x * s + y * c;
      }
    }
    if !self.kicked && t >= Self::JUMP {
      shake.kick(7.0);
      self.kicked = true;
    }
  }

  fn space(&self) -> f32 {
    let t = self.t.unwrap_or(0.0);
    if t < Self::DARK {
      t / Self::DARK
    } else if t < Self::BACK {
      1.0
    } else {
      (1.0 - (t - Self::BACK) / (Self::END - Self::BACK)).max(0.0)
    }
  }

  fn tunnel_k(&self) -> f32 {
    let t = self.t.unwrap_or(0.0);
    if (Self::JUMP..Self::ARRIVE).contains(&t) { ((t - Self::JUMP) / 0.15).min(1.0) } else { 0.0 }
  }

  fn flash(&self) -> f32 {
    let t = self.t.unwrap_or(0.0);
    (-((t - Self::JUMP) / 0.06).powi(2)).exp() + 0.7 * (-((t - Self::ARRIVE) / 0.06).powi(2)).exp()
  }

  /// The stars on the background (dim < 1: without a person mask, over everything).
  pub fn behind(&mut self, bg: &mut Rgb, dim: f32) {
    let Some(t) = self.t else { return };
    let (space, tun) = (self.space(), self.tunnel_k());
    let mut layer = if tun > 0.0 {
      let mut l = self.tunnel.clone();
      l.point(&scale_lut([tun; 3]));
      l
    } else {
      Rgb::new(self.sw, self.sh)
    };
    let (v, expo) = Self::speed(t);
    let (f, cx, cy) = (Self::F * self.sw as f32, self.sw as f32 / 2.0, self.sh as f32 / 2.0);
    let blue = 0.35 * tun;
    for i in 0..Self::N {
      let (z0, z1) = (self.z[i], self.z[i] + v * expo + 0.004);
      let (x0, y0) = (cx + f * self.x[i] / z0, cy + f * self.y[i] / z0);
      let (x1, y1) = (cx + f * self.x[i] / z1, cy + f * self.y[i] / z1);
      let b = (0.5 / z0).clamp(0.12, 1.0) * space;
      if b <= 0.03 || (x0 - cx).abs() >= cx * 3.0 || (y0 - cy).abs() >= cy * 3.0 {
        continue;
      }
      let col = [(b * 225.0 * (1.0 - blue)) as u8, (b * 235.0 * (1.0 - 0.5 * blue)) as u8, (b * 255.0) as u8];
      draw::line(&mut layer, (x1, y1), (x0, y0), col, if z0 < 0.35 { 2.0 } else { 1.0 });
    }
    let mut glow = layer.reduce(2);
    glow.blur(1.2);
    let glow = glow.resize(self.sw, self.sh, Filter::Bilinear);
    layer.add(&glow);
    let stars = layer.resize(self.w, self.h, Filter::Bilinear);
    let k = space * dim;
    if k > 0.99 {
      // nothing left of the room
      *bg = stars;
      return;
    }
    if k > 0.01 {
      bg.point(&scale_lut([1.0 - k; 3]));
    }
    bg.add(&stars);
  }

  /// The flashes and the blue light of the tunnel, over everything.
  pub fn in_front(&self, img: &mut Rgb) {
    if self.t.is_none() {
      return;
    }
    let (tun, flash) = (self.tunnel_k(), self.flash());
    if tun > 0.0 {
      img.point(&scale_lut([1.0 - 0.3 * tun, 1.0 - 0.1 * tun, 1.0 + 0.2 * tun]));
    }
    if flash > 0.02 {
      img.blend_color([235, 242, 255], (0.9 * flash).min(0.9));
    }
  }
}

/// Opening titles: the room behind you turns into stars, you dim, and gold lettering
/// scrolls up and away into the distance: an episode title and a few paragraphs about the
/// work. The text lies on a plane seen in perspective (one homography per frame; scrolling
/// is a shift on the plane), fading out far away. ~/.config/matrix-cam/crawl.txt changes the
/// text: paragraphs separated by blank lines, the first one the title, a line each. ~20 s;
/// clear (0) ends it.
pub struct Crawl {
  w: usize,
  h: usize,
  dt: f32,
  stars: Rgb,
  strip: Option<Gray>, // the text, made at the first run (crawl.txt is read then)
  /// its fonts, loaded up front (fontconfig and the files take ~30 ms: not mid-call)
  title_f: Font,
  body_f: Font,
  coef: [f64; 8],
  fade: Vec<u8>, // per output row: far away the text fades into the dark
  t: Option<f32>,
  end: f32,
}

impl Crawl {
  pub const DEFAULT: &str = "EPIZODA XLII
VÝSTUP NA MAKALU

Je to doba velkého vývoje. Statečný tým CRISPu se vydal zdolat vrchol MAKALU, projekt za projektem, ticket za ticketem.

Ve sprintech, code review a merge requestech doručuje nové funkce dřív, než kdokoli stihne napsat „a kdy to bude?“

Zatímco CETIN staví síť napříč celou zemí, vývojáři CRISPu hlídají, aby každý commit prošel pipeline a každé nasazení svítilo zeleně.

Teď se celý tým sešel na tomto meetingu, aby rozhodl o osudu dalšího releasu…";
  const TW: f64 = 1000.0; // plane px: width ...
  const WIN: f64 = 1500.0; // ... and the length of it in view
  const SPEED: f32 = 105.0; // plane px per second
  const IN: f32 = 0.8;
  const OUT: f32 = 1.0;
  const GOLD: [u8; 3] = [255, 206, 72];
  const DIM: f32 = 0.45; // what is left of you while it runs

  pub fn new(w: usize, h: usize, fps: f32, mut rng: Rng) -> Crawl {
    let stars = starfield(w, h, &mut rng, 260);
    // where the plane lands in the picture: far edge narrow up high, near edge just past the
    // bottom, about as wide as the frame (the nearest line still fits)
    let (wf, hf) = (w as f64, h as f64);
    let y0 = 0.09 * hf;
    let quad = [(0.34 * wf, y0), (0.66 * wf, y0), (1.04 * wf, 1.04 * hf), (-0.04 * wf, 1.04 * hf)];
    let rect = [(0.0, 0.0), (Self::TW, 0.0), (Self::TW, Self::WIN), (0.0, Self::WIN)];
    let mut a = [[0f64; 9]; 8];
    for (k, (&(x, y), &(u, v))) in quad.iter().zip(&rect).enumerate() {
      a[2 * k] = [x, y, 1.0, 0.0, 0.0, 0.0, -x * u, -y * u, u];
      a[2 * k + 1] = [0.0, 0.0, 0.0, x, y, 1.0, -x * v, -y * v, v];
    }
    let coef = solve8(a);
    let fade = (0..h)
      .map(|y| {
        let u = ((y as f32 - (y0 as f32 + 0.03 * h as f32)) / (0.42 * h as f32)).clamp(0.0, 1.0);
        (u * u * (3.0 - 2.0 * u) * 255.0) as u8
      })
      .collect();
    let fonts = ["Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold"];
    let (title_f, body_f) = (Font::load(64.0, &fonts), Font::load(44.0, &fonts));
    Crawl { w, h, dt: 1.0 / fps, stars, strip: None, title_f, body_f, coef, fade, t: None, end: 0.0 }
  }

  fn text() -> String {
    let file = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/matrix-cam/crawl.txt"));
    let text = file.and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    let text = text.trim();
    if text.is_empty() { Self::DEFAULT.to_string() } else { text.to_string() }
  }

  /// The text on the flat plane, L: centred title lines, then justified paragraphs.
  fn make_strip(title_f: &Font, body_f: &Font) -> Gray {
    let tw = Self::TW as f32;
    let space = body_f.length(" ");
    let text = Self::text();
    let para_re = regex::Regex::new(r"\n\s*\n").unwrap();
    let paras: Vec<&str> = para_re.split(&text).map(str::trim).filter(|p| !p.is_empty()).collect();
    // (y, title?, words, justified)
    let mut lines: Vec<(f32, bool, Vec<&str>, bool)> = Vec::new();
    let mut y = 0.0;
    for (i, p) in paras.iter().enumerate() {
      if i == 0 {
        for line in p.lines() {
          lines.push((y, true, vec![line.trim()], false));
          y += 1.3 * title_f.size;
        }
        y += body_f.size;
        continue;
      }
      let mut cur: Vec<&str> = Vec::new();
      for word in p.split_whitespace() {
        let mut test = cur.join(" ");
        if !test.is_empty() {
          test.push(' ');
        }
        test.push_str(word);
        if !cur.is_empty() && body_f.length(&test) > tw {
          lines.push((y, false, std::mem::take(&mut cur), true));
          y += 1.34 * body_f.size;
        }
        cur.push(word);
      }
      if !cur.is_empty() {
        lines.push((y, false, cur, false));
        y += 1.34 * body_f.size;
      }
      y += 0.75 * body_f.size;
    }
    let mut strip = Gray::new(Self::TW as usize, y as usize + 8);
    for (y, title, words, justify) in lines {
      let font = if title { &title_f } else { &body_f };
      if title {
        let s = words[0];
        crate::text::text(&mut strip, (tw - font.length(s)) / 2.0, y, s, font, [255]);
        continue;
      }
      let ink: f32 = words.iter().map(|wd| font.length(wd)).sum();
      let gap = if words.len() > 1 { (tw - ink) / (words.len() - 1) as f32 } else { 0.0 };
      if justify && words.len() > 1 && gap < 3.0 * space {
        // stretched to both edges
        let mut x = 0.0;
        for wd in &words {
          crate::text::text(&mut strip, x, y, wd, font, [255]);
          x += font.length(wd) + gap;
        }
      } else {
        crate::text::text(&mut strip, 0.0, y, &words.join(" "), font, [255]);
      }
    }
    strip
  }

  pub fn active(&self) -> bool {
    self.t.is_some()
  }

  pub fn stop(&mut self) {
    self.t = None;
  }

  pub fn trigger(&mut self) {
    let strip_h = self.strip.get_or_insert_with(|| Self::make_strip(&self.title_f, &self.body_f)).h as f64;
    self.t = Some(0.0);
    // over when the last line is half faded away: the plane's row seen a fifth of the way down
    let [_, _, _, d, e, f, g, h] = self.coef;
    let (x, y) = (self.w as f64 / 2.0, 0.2 * self.h as f64);
    let row = (d * x + e * y + f) / (g * x + h * y + 1.0);
    self.end = ((strip_h - row + Self::WIN) / Self::SPEED as f64) as f32;
  }

  pub fn step(&mut self) {
    if let Some(t) = self.t.as_mut() {
      *t += self.dt;
      if *t >= self.end {
        self.t = None;
      }
    }
  }

  fn k(&self) -> f32 {
    let t = self.t.unwrap_or(0.0);
    (t / Self::IN).min(1.0).min(((self.end - t) / Self::OUT).max(0.0))
  }

  /// The stars instead of the room (dim < 1: without a person mask, over everything).
  pub fn behind(&self, bg: &mut Rgb, dim: f32) {
    let k = self.k();
    if k < 1.0 || dim < 1.0 {
      bg.point(&scale_lut([1.0 - k * dim; 3]));
      let mut s = self.stars.clone();
      s.point(&scale_lut([k; 3]));
      bg.add(&s);
    } else {
      bg.px.copy_from_slice(&self.stars.px);
    }
  }

  /// You, darker, so the letters read over you.
  pub fn dim(&self, img: &mut Rgb) {
    img.point(&scale_lut([1.0 - (1.0 - Self::DIM) * self.k(); 3]));
  }

  /// The letters, over everything but the overlays.
  pub fn in_front(&self, img: &mut Rgb) {
    let (Some(t), Some(strip)) = (self.t, self.strip.as_ref()) else { return };
    let off = t as f64 * Self::SPEED as f64 - Self::WIN; // the plane's row at the far edge of the view
    let [a, b, c, d, e, f, g, h] = self.coef;
    let (d, e, f) = (d + off * g, e + off * h, f + off);
    let k = self.k();
    let (w, sw, sh) = (self.w, strip.w as f32, strip.h as f32);
    for y in 0..self.h {
      let fade = f32::from(self.fade[y]) * k;
      if fade < 1.0 {
        continue;
      }
      let yc = y as f64 + 0.5;
      let row = &mut img.px[y * w * 3..(y + 1) * w * 3];
      for x in 0..w {
        let xc = x as f64 + 0.5;
        let den = g * xc + h * yc + 1.0;
        let (u, v) = (((a * xc + b * yc + c) / den) as f32 - 0.5, ((d * xc + e * yc + f) / den) as f32 - 0.5);
        if u < -0.5 || v < -0.5 || u > sw - 0.5 || v > sh - 0.5 {
          continue;
        }
        let (x0, y0) = (u.floor(), v.floor());
        let (fx, fy) = (u - x0, v - y0);
        let at = |xx: f32, yy: f32| {
          let (xi, yi) = ((xx as i32).clamp(0, strip.w as i32 - 1) as usize, (yy as i32).clamp(0, strip.h as i32 - 1) as usize);
          f32::from(strip.px[yi * strip.w + xi])
        };
        let top = at(x0, y0) + (at(x0 + 1.0, y0) - at(x0, y0)) * fx;
        let bot = at(x0, y0 + 1.0) + (at(x0 + 1.0, y0 + 1.0) - at(x0, y0 + 1.0)) * fx;
        let m = (top + (bot - top) * fy) * fade / 255.0;
        if m < 1.0 {
          continue;
        }
        let m = m / 255.0;
        let p = &mut row[x * 3..x * 3 + 3];
        for c in 0..3 {
          p[c] = (f32::from(p[c]) + (f32::from(Self::GOLD[c]) - f32::from(p[c])) * m + 0.5) as u8;
        }
      }
    }
  }
}

/// The 8 coefficients of a homography from 4 point pairs: Gauss-Jordan on [A | b].
fn solve8(mut a: [[f64; 9]; 8]) -> [f64; 8] {
  for col in 0..8 {
    let piv = (col..8).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs())).unwrap();
    a.swap(col, piv);
    let p = a[col][col];
    for k in col..9 {
      a[col][k] /= p;
    }
    for r in 0..8 {
      if r != col {
        let f = a[r][col];
        for k in col..9 {
          a[r][k] -= f * a[col][k];
        }
      }
    }
  }
  std::array::from_fn(|i| a[i][8])
}

/// "Hologram" mode: you as a flickering blue projection in a dark room. The person mask
/// cuts you out and you turn into translucent blue-white light: scanlines you can see the
/// room through, a brighter band rolling up, a faint glow around you, now and then a flicker
/// or a slice of you jumping sideways, and a cone of light rising from a projector at the
/// bottom. Switched on you build up from the bottom, switched off you flicker out.
pub struct Hologram {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  pub on: bool,
  state: State,
  t: f32,
  age: f32,
  lift: [u8; 256],
  tint: [[u8; 256]; 3],
  room: [u8; 256],
  bloom: [u8; 256],
  cone: Gray, // quarter size
  scan: Vec<f32>,
  glitch: Vec<[i32; 4]>, // frames left, y0, y1, dx
}

#[derive(Clone, Copy, PartialEq)]
enum State {
  Off,
  Opening,
  On,
  Closing,
}

impl Hologram {
  const TINT: [f32; 3] = [0.5, 1.0, 1.4]; // the colour of it all, per channel (blue clips: cyan-white highlights)
  const ROOM: f32 = 0.12; // what is left of the room's brightness
  const ALPHA: f32 = 0.8; // how solid you are
  const ON: f32 = 0.7;
  const OFF: f32 = 0.45;

  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> Hologram {
    // It is all one colour, so it is all worked out as one brightness and tinted at the end.
    let lift = lut1(|v| (26.0 + 229.0 * (v / 255.0).powf(0.7)).floor()); // mid tones up: you are light
    let tint = Self::TINT.map(|k| lut1(|v| (v * k).floor()));
    let room = lut1(|v| (v * Self::ROOM).floor());
    let bloom = lut1(|v| (v * 0.45).floor());
    // the cone of light from a projector just under the bottom edge, as brightness; at a
    // quarter of the size, like your glow: both are soft
    let (qw, qh) = (w / 4, h / 4);
    let mut cone = Gray::new(qw, qh);
    for y in 0..qh {
      for x in 0..qw {
        let (xf, yf, qwf, qhf) = (x as f32, y as f32, qw as f32, qh as f32);
        let half = 0.03 * qwf + (qhf - yf) / qhf * 0.33 * qwf;
        let mut c = (1.0 - (xf - qwf / 2.0).abs() / half).clamp(0.0, 1.0).powf(1.6) * (yf / qhf).powf(1.3) * 0.3;
        c *= 0.85 + 0.15 * ((xf - qwf / 2.0).atan2(qhf + 5.0 - yf) * 60.0).cos(); // faint rays
        c += 0.7 * (-(((xf - qwf / 2.0) / (0.09 * qwf)).powi(2) + ((yf - qhf) / (0.035 * qhf)).powi(2))).exp(); // the lens
        cone.px[y * qw + x] = (c.clamp(0.0, 1.0) * 255.0) as u8;
      }
    }
    let scan = (0..h).map(|y| 1.0 - 0.5 * (0.5 - 0.5 * (std::f32::consts::TAU * y as f32 / 4.0).cos())).collect(); // period 4 px
    Hologram { w, h, dt: 1.0 / fps, rng, on: false, state: State::Off, t: 0.0, age: 0.0, lift, tint, room, bloom, cone, scan, glitch: vec![] }
  }

  pub fn active(&self) -> bool {
    self.state != State::Off
  }

  pub fn stop(&mut self) {
    self.on = false;
    self.state = State::Off;
  }

  pub fn step(&mut self) {
    self.t += self.dt;
    self.age += self.dt;
    match self.state {
      State::Off | State::Closing if self.on => (self.state, self.t) = (State::Opening, 0.0),
      State::On | State::Opening if !self.on => (self.state, self.t) = (State::Closing, 0.0),
      State::Opening if self.t >= Self::ON => self.state = State::On,
      State::Closing if self.t >= Self::OFF => self.state = State::Off,
      _ => {}
    }
    if self.state == State::Off {
      (self.t, self.age) = (0.0, 0.0); // (clocks left running for days would lose their fractions)
    }
    self.glitch.retain_mut(|g| {
      g[0] -= 1;
      g[0] > 0
    });
    if self.rng.random() < 0.025 {
      // a slice of you jumps sideways for a few frames
      for _ in 0..self.rng.integers(1, 4) {
        let y0 = self.rng.uniform(0.0, self.h as f32 - 20.0) as i32;
        let side = if self.rng.random() < 0.5 { -1.0 } else { 1.0 };
        self.glitch.push([self.rng.integers(2, 6), y0, y0 + self.rng.uniform(6.0, 50.0) as i32, (side * self.rng.uniform(6.0, 30.0)) as i32]);
      }
    }
  }

  pub fn render(&mut self, img: &mut Rgb, person: &Gray) {
    if self.state == State::Off {
      return;
    }
    let (w, h) = (self.w, self.h);
    let k = match self.state {
      State::Opening => self.t / Self::ON,
      State::Closing => 1.0 - self.t / Self::OFF,
      _ => 1.0,
    };
    let lum = img.to_gray();
    // how solid each row is: scanlines, the rolling band, the flicker, the build-up
    let band_y = h as f32 + 80.0 - (self.age * 140.0) % (h as f32 + 240.0);
    let mut flick = if self.rng.random() < 0.04 { self.rng.uniform(0.45, 0.8) } else { self.rng.uniform(0.93, 1.0) };
    let build = if self.state == State::Opening { self.rng.uniform(0.5, 1.0) } else { 1.0 };
    if self.state == State::Closing {
      flick *= k * self.rng.uniform(0.2, 1.0);
    }
    let rows: Vec<u8> = (0..h)
      .map(|y| {
        let yf = y as f32;
        let mut r = self.scan[y] * (0.82 + 0.4 * (-((yf - band_y) / 28.0).powi(2)).exp());
        if self.state == State::Opening {
          // built up from the bottom, unsteadily
          r *= ((yf - h as f32 * (1.0 - k * 1.15)) / 40.0).clamp(0.0, 1.0) * build;
        }
        ((r * Self::ALPHA * flick).clamp(0.0, 1.0) * 255.0) as u8
      })
      .collect();
    let mut alpha = Gray::new(w, h);
    for y in 0..h {
      let g = u32::from(rows[y]);
      for (a, &p) in alpha.px[y * w..(y + 1) * w].iter_mut().zip(&person.px[y * w..(y + 1) * w]) {
        *a = ((u32::from(p) * g + 127) / 255) as u8;
      }
    }
    let mut you = lum.clone();
    for g in &self.glitch {
      let (y0, y1, dx) = (g[1], g[2].min(h as i32), g[3]);
      for im in [&mut you, &mut alpha] {
        let slice = im.crop(0, y0, w as i32, y1);
        im.paste(&slice, dx, y0);
      }
    }
    // light on the dark room: the projector's cone and the light of you glowing out into it
    let mut glow = you.reduce(4);
    glow.point1(&self.lift);
    glow.multiply(&alpha.reduce(4));
    glow.blur(4.0);
    glow.point1(&self.bloom);
    glow.add(&self.cone);
    let light = glow.resize(w, h, Filter::Bilinear);
    let orig = (k < 1.0).then(|| img.clone());
    for i in 0..w * h {
      let a = u32::from(alpha.px[i]);
      let fg = u32::from(self.lift[you.px[i] as usize]);
      let bg = u32::from(self.room[lum.px[i] as usize].saturating_add(light.px[i]));
      let mono = ((fg * a + bg * (255 - a) + 127) / 255) as usize;
      for c in 0..3 {
        img.px[i * 3 + c] = self.tint[c][mono];
      }
    }
    if let Some(o) = orig {
      // the room darkening as it switches on
      let mut out = o;
      out.blend(img, k);
      *img = out;
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::testkit;

  fn run(name: &str, frames: usize, mut f: impl FnMut(usize, &mut Rgb) -> bool) {
    let Some(sc) = testkit::scene() else { return };
    let out = testkit::out_dir(name);
    let (mut total, mut worst, mut n) = (0.0f64, 0.0f64, 0);
    for i in 0..frames {
      let mut img = sc.img.clone();
      let t = std::time::Instant::now();
      let drawn = f(i, &mut img);
      let ms = t.elapsed().as_secs_f64() * 1e3;
      if drawn {
        (total, worst, n) = (total + ms, worst.max(ms), n + 1);
      }
      if i % 3 == 0 {
        testkit::save(&out, i, &img);
      }
    }
    eprintln!("{name}: {:.2} ms avg, {:.2} ms worst over {n} frames", total / n.max(1) as f64, worst);
  }

  #[test]
  #[ignore]
  fn space_hyper() {
    let Some(sc) = testkit::scene() else { return };
    let mut hy = Hyperspace::new(1280, 720, 30.0, Rng::new(1));
    let mut shake = super::super::Shake::new(Rng::new(2));
    hy.trigger();
    run("space_hyper", 115, |_, img| {
      hy.step(&mut shake);
      if !hy.active() {
        return false;
      }
      let mut bg = img.clone();
      hy.behind(&mut bg, 1.0);
      bg.composite(img, &sc.person);
      *img = bg;
      hy.in_front(img);
      shake.apply(img);
      true
    });
  }

  #[test]
  #[ignore]
  fn space_crawl() {
    let Some(sc) = testkit::scene() else { return };
    let mut cr = Crawl::new(1280, 720, 30.0, Rng::new(1));
    let t = std::time::Instant::now();
    cr.trigger();
    eprintln!("strip {} ms, {:.1} s", t.elapsed().as_millis(), cr.end);
    run("space_crawl", 610, |_, img| {
      cr.step();
      if !cr.active() {
        return false;
      }
      let mut bg = img.clone();
      cr.behind(&mut bg, 1.0);
      cr.dim(img);
      bg.composite(img, &sc.person);
      *img = bg;
      cr.in_front(img);
      true
    });
  }

  #[test]
  #[ignore]
  fn space_holo() {
    let Some(sc) = testkit::scene() else { return };
    let mut ho = Hologram::new(1280, 720, 30.0, Rng::new(1));
    run("space_holo", 210, |i, img| {
      ho.on = (5..160).contains(&i);
      ho.step();
      ho.render(img, &sc.person);
      ho.active()
    });
  }
}
