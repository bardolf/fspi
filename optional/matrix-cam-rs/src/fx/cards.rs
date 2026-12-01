//! Cards and captions: the effects that put something over the picture or replace it for
//! a moment, ported from the Python filter: CodeVision ("Neo sees the code"), Stamp (rubber
//! stamps), DejaVu (the glitch replay), Away (the BRB card), NameTag (the lower third),
//! Shades ("deal with it") and Caption (meme text).

use std::path::PathBuf;
use std::process::Command;

use ab_glyph::{Font as _, FontVec, PxScale, VariableFont, point};

use crate::canvas::{Filter, Gray, Rgb, Rgba, lut1, mul255};
use crate::draw;
use crate::face::Head;
use crate::fx::{Shake, outlined_mask};
use crate::img::{Lerp, Scratch, gaussian_blur, reduce};
use crate::rng::Rng;
use crate::text::{Font, TextMask};

const GREEN: [u8; 3] = [40, 255, 90];
const HEAD: [u8; 3] = [215, 255, 225];
const BG_CODE: f32 = 0.2; // code vision: background brightness relative to the person

/// Python's round(): halves to even.
fn pyround(v: f32) -> i32 {
  v.round_ties_even() as i32
}


// ---------------------------------------------------------------- glyph atlas

/// The CJK font of the rain (file, face index in the collection), as find_font.
fn find_cjk_font() -> Option<(PathBuf, u32)> {
  for family in ["Noto Sans Mono CJK JP", "Noto Sans CJK JP", "Droid Sans Japanese"] {
    let Ok(out) = Command::new("fc-match").args(["-f", "%{family}|%{file}|%{index}", family]).output() else { continue };
    let out = String::from_utf8_lossy(&out.stdout);
    let mut it = out.split('|');
    let (Some(fam), Some(file), Some(index)) = (it.next(), it.next(), it.next()) else { continue };
    if fam.contains(family.split(' ').next().unwrap_or(family)) && std::path::Path::new(file).is_file() {
      return Some((file.into(), index.parse().unwrap_or(0)));
    }
  }
  None
}

/// build_atlas: every glyph centred in a cw x ch cell (coverage 0..255, n x ch x cw), the
/// half-width katakana mirrored like in the film, then digits and symbols. Without a CJK
/// font only the digits and symbols, from DejaVu Sans Mono (Python: PIL's default font).
fn build_atlas(font_size: usize, cw: usize, ch: usize) -> (Vec<u8>, usize) {
  let extra = "0123456789Z:.\"=*+-<>|".chars().map(|c| (c, false));
  let (path, index, chars): (PathBuf, u32, Vec<(char, bool)>) = match find_cjk_font() {
    Some((p, i)) => (p, i, (0xFF66..0xFF9E).filter_map(char::from_u32).map(|c| (c, true)).chain(extra).collect()),
    None => {
      eprintln!("matrix-cam: no CJK font found, using digits only");
      let (p, _) = crate::text::fc_file(&["DejaVu Sans Mono", "DejaVu Sans"]).expect("no font for the code (fontconfig)");
      (p, 0, extra.collect())
    }
  };
  let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
  let mut font = FontVec::try_from_vec_and_index(data, index).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
  font.set_variation(b"wght", 500.0); // Medium, as the Python filter asks for
  let em = font_size as f32 * font.height_unscaled() / font.units_per_em().unwrap_or(1000.0);
  let mut atlas = Vec::with_capacity(chars.len() * cw * ch);
  for &(c, mirror) in &chars {
    let mut cell = vec![0u8; cw * ch];
    if let Some(g) = font.outline_glyph(font.glyph_id(c).with_scale_and_position(PxScale::from(em), point(0.0, 0.0))) {
      let b = g.px_bounds();
      let (x0, y0) = (((cw as f32 - b.width()) / 2.0).floor(), ((ch as f32 - b.height()) / 2.0).floor());
      g.draw(|x, y, v| {
        let (px, py) = (x0 + x as f32, y0 + y as f32);
        if px >= 0.0 && py >= 0.0 && (px as usize) < cw && (py as usize) < ch {
          let px = if mirror { cw - 1 - px as usize } else { px as usize };
          cell[py as usize * cw + px] = (v * 255.0 + 0.5).min(255.0) as u8;
        }
      });
    }
    atlas.extend_from_slice(&cell);
  }
  (atlas, chars.len())
}

// ---------------------------------------------------------------- code vision

/// Where CodeVision is: off -> in -> on -> out -> off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeState {
  Off,
  In,
  On,
  Out,
}

/// One-shot "Neo sees the code" moment (end of The Matrix): for a few seconds the whole
/// picture becomes flowing green code whose brightness follows the video, with the person
/// (segmentation mask) standing out from the background. Rain-wipes in column by column,
/// holds, rain-wipes back out. Triggered on demand (SIGRTMIN, `matrix-cam code`).
pub struct CodeVision {
  w: usize,
  h: usize,
  cw: usize,
  ch: usize,
  cols: usize,
  rows: usize,
  gw: usize,
  gh: usize,
  ox: usize,
  oy: usize,
  ng: usize,
  atlas: Vec<u8>, // LEVELS x ng x ch x cw, pre-scaled
  fps: f32,
  rng: Rng,
  hold: f32,
  // every column is an endless strip of glyphs that slowly scrolls down
  strip: usize,
  streams: Vec<u16>, // cols x strip
  sbright: Vec<f32>, // cols x strip
  offset: Vec<f32>,  // kept in [0, strip): the same rows as Python's ever-growing one
  speed: Vec<f32>,   // rows per frame
  state: CodeState,
  front: Vec<f32>,
  fspeed: Vec<f32>,
  timer: u32,
  lo: f32,
  hi: f32,
  lum: Vec<f32>, // rows x cols
  /// glyph brightness -> colour: black .. matrix green .. near-white for the brightest strokes
  colour: [[u8; 3]; 256],
  glow_lut: [u8; 256],
  // per-frame buffers
  cell_l: Vec<u8>,
  cell_p: Vec<u8>,
  acc: Vec<u32>,
  pad: Vec<f32>,
  cover: Vec<bool>,
  mask: Vec<u8>, // gw x gh
  qw: usize,
  qh: usize,
  q: Vec<u8>,
  qv: Vec<f32>,
  sums: Vec<u32>,
  scratch: Scratch,
  qx: Lerp,
  qy: Lerp,
}

impl CodeVision {
  const LEVELS: usize = 32;
  const LOCAL_CONTRAST: f32 = 1.5; // unsharp amount on the brightness grid
  const STREAM_VARIATION: f32 = 0.25; // random brightness spread along the flowing strips (0 = flat)

  /// CodeVision(w, h, args.code_font_size, args.fps, rng, args.code_seconds).
  pub fn new(w: usize, h: usize, fps: f32, mut rng: Rng, font_size: usize, hold_seconds: f32) -> CodeVision {
    let cw = 5.max(pyround(font_size as f32 * 0.72)) as usize;
    let ch = 7.max(pyround(font_size as f32 * 1.12)) as usize;
    let (cols, rows) = (w / cw, h / ch);
    let (gw, gh) = (cols * cw, rows * ch);
    let (base, ng) = build_atlas(font_size, cw, ch);
    let cell = cw * ch;
    let mut atlas = vec![0u8; Self::LEVELS * ng * cell];
    for li in 0..Self::LEVELS {
      let lv = li as f32 / (Self::LEVELS - 1) as f32;
      for (o, &b) in atlas[li * ng * cell..(li + 1) * ng * cell].iter_mut().zip(&base) {
        *o = (f32::from(b) * lv + 0.5) as u8;
      }
    }
    let strip = rows * 2;
    let streams = (0..cols * strip).map(|_| rng.below(ng) as u16).collect();
    let sbright = (0..cols * strip).map(|_| 1.0 - Self::STREAM_VARIATION * rng.random()).collect();
    let offset = (0..cols).map(|_| rng.uniform(0.0, strip as f32)).collect();
    let speed = (0..cols).map(|_| rng.uniform(4.0, 12.0) / fps).collect();
    let mut colour = [[0u8; 3]; 256];
    for (v, c) in colour.iter_mut().enumerate() {
      for k in 0..3 {
        let (g, hd, v) = (f32::from(GREEN[k]), f32::from(HEAD[k]), v as f32);
        c[k] = if v <= 190.0 { g * v / 190.0 } else { g + (hd - g) * (v - 190.0) / 65.0 } as u8;
      }
    }
    let (qw, qh) = (gw.div_ceil(4), gh.div_ceil(4));
    CodeVision {
      w,
      h,
      cw,
      ch,
      cols,
      rows,
      gw,
      gh,
      ox: (w - gw) / 2,
      oy: (h - gh) / 2,
      ng,
      atlas,
      fps,
      rng,
      hold: hold_seconds * fps,
      strip,
      streams,
      sbright,
      offset,
      speed,
      state: CodeState::Off,
      front: vec![0.0; cols],
      fspeed: vec![0.0; cols],
      timer: 0,
      lo: 0.05,
      hi: 0.95,
      lum: vec![0.0; rows * cols],
      colour,
      glow_lut: lut1(|v| (v * 0.7).floor()),
      cell_l: vec![0; rows * cols],
      cell_p: vec![0; rows * cols],
      acc: vec![0; cols],
      pad: vec![0.0; (rows + 2) * (cols + 2)],
      cover: vec![false; rows * cols],
      mask: vec![0; gw * gh],
      qw,
      qh,
      q: vec![0; qw * qh],
      qv: vec![0.0; qw],
      sums: Vec::new(),
      scratch: Scratch::default(),
      qx: Lerp::new(qw, gw),
      qy: Lerp::new(qh, gh),
    }
  }

  pub fn active(&self) -> bool {
    self.state != CodeState::Off
  }

  /// The main loop skips the rain while this is On (the whole picture is code).
  pub fn state(&self) -> CodeState {
    self.state
  }

  fn start_wipe(&mut self, state: CodeState) {
    self.state = state;
    let rows = self.rows as f32;
    for f in &mut self.front {
      *f = -self.rng.uniform(0.0, rows * 0.6);
    }
    for s in &mut self.fspeed {
      *s = rows / (0.9 * self.fps) * self.rng.uniform(0.8, 1.5);
    }
  }

  pub fn trigger(&mut self) {
    if matches!(self.state, CodeState::Off | CodeState::Out) {
      self.start_wipe(CodeState::In);
    }
    self.timer = 0; // pressing again while it is on extends it
  }

  pub fn stop(&mut self) {
    self.state = CodeState::Off; // at once, no wipe out
  }

  pub fn step(&mut self) {
    if self.state == CodeState::Off {
      return;
    }
    let strip = self.strip as f32;
    for (o, &s) in self.offset.iter_mut().zip(&self.speed) {
      *o += s;
      if *o >= strip {
        *o -= strip;
      }
    }
    match self.state {
      CodeState::In | CodeState::Out => {
        for (f, &s) in self.front.iter_mut().zip(&self.fspeed) {
          *f += s;
        }
        if self.front.iter().all(|&f| f >= self.rows as f32) {
          self.state = if self.state == CodeState::In { CodeState::On } else { CodeState::Off };
          self.timer = 0;
        }
      }
      _ => {
        self.timer += 1;
        if self.timer as f32 >= self.hold {
          self.start_wipe(CodeState::Out);
        }
      }
    }
    let n = self.cols * self.strip / 150 + 1; // glyphs keep mutating as they flow
    for _ in 0..n {
      let (c, s) = (self.rng.below(self.cols), self.rng.below(self.strip));
      self.streams[c * self.strip + s] = self.rng.below(self.ng) as u16;
    }
  }

  /// Block averages over the grid's cells (a BOX resize of the grid area to cols x rows).
  fn cells<const CH: usize>(&mut self, px: &[u8], gray: bool) {
    let (w, cw, ch, cols) = (self.w, self.cw, self.ch, self.cols);
    let n = (cw * ch) as u32;
    for r in 0..self.rows {
      self.acc.fill(0);
      for py in 0..ch {
        let y = self.oy + r * ch + py;
        let row = &px[(y * w + self.ox) * CH..(y * w + self.ox + self.gw) * CH];
        for (a, cell) in self.acc.iter_mut().zip(row.chunks_exact(cw * CH)) {
          if CH == 3 {
            // convert("L"): PIL's ITU-R 601-2 luma
            for p in cell.chunks_exact(3) {
              *a += (u32::from(p[0]) * 19595 + u32::from(p[1]) * 38470 + u32::from(p[2]) * 7471 + 0x8000) >> 16;
            }
          } else {
            *a += cell.iter().map(|&v| u32::from(v)).sum::<u32>();
          }
        }
      }
      let out = if gray { &mut self.cell_l } else { &mut self.cell_p };
      for (o, &a) in out[r * cols..(r + 1) * cols].iter_mut().zip(&self.acc) {
        *o = ((a + n / 2) / n) as u8;
      }
    }
  }

  /// Brightness grid from the video (call before the rain is painted on it).
  pub fn sample(&mut self, img: &Rgb, person: Option<&Gray>) {
    let (rows, cols) = (self.rows, self.cols);
    self.cells::<3>(&img.px, true);
    if let Some(p) = person {
      self.cells::<1>(&p.px, false);
    }
    // auto-levels taken from the person when there is one (so the face uses the whole
    // range even in front of a bright wall), smoothed over time
    let mut hist = [0u32; 256];
    let mut n = 0u32;
    if person.is_some() {
      for (&l, &p) in self.cell_l.iter().zip(&self.cell_p) {
        if p >= 128 {
          hist[l as usize] += 1;
          n += 1;
        }
      }
    }
    if n <= 50 {
      hist = [0; 256];
      for &l in &self.cell_l {
        hist[l as usize] += 1;
      }
      n = self.cell_l.len() as u32;
    }
    let (lo, hi) = (percentile(&hist, n, 3.0), percentile(&hist, n, 97.0));
    self.lo += 0.15 * (lo - self.lo);
    self.hi += 0.15 * (hi - self.hi);
    let span = (self.hi - self.lo).max(0.05);
    for (o, &l) in self.lum.iter_mut().zip(&self.cell_l) {
      *o = ((f32::from(l) / 255.0 - self.lo) / span).clamp(0.0, 1.0).powf(0.75);
    }
    // local contrast: features read better in code
    let pw = cols + 2;
    for r in 0..rows + 2 {
      let sr = r.saturating_sub(1).min(rows - 1);
      for c in 0..pw {
        let sc = c.saturating_sub(1).min(cols - 1);
        self.pad[r * pw + c] = self.lum[sr * cols + sc];
      }
    }
    for r in 0..rows {
      for c in 0..cols {
        let mut s = 0.0;
        for i in 0..3 {
          for j in 0..3 {
            s += self.pad[(r + i) * pw + c + j];
          }
        }
        let l = &mut self.lum[r * cols + c];
        *l = (*l + Self::LOCAL_CONTRAST * (*l - s / 9.0)).clamp(0.0, 1.0);
      }
    }
    if person.is_some() {
      // the person stands out of a dimmer sea of code, like the agents
      for (l, &p) in self.lum.iter_mut().zip(&self.cell_p) {
        *l *= BG_CODE + (1.0 - BG_CODE) * f32::from(p) / 255.0;
      }
    }
  }

  /// The code over the picture, in place: all of it while On, the columns the wipe has
  /// covered while it comes in or goes out.
  pub fn render(&mut self, img: &mut Rgb) {
    if self.state == CodeState::Off {
      return;
    }
    let (rows, cols, cw, ch, gw, strip, ng) = (self.rows, self.cols, self.cw, self.ch, self.gw, self.strip, self.ng);
    let full = self.state == CodeState::On;
    let cell = cw * ch;
    for r in 0..rows {
      for c in 0..cols {
        let off = self.offset[c] as usize % strip;
        let si = c * strip + (r + strip - off) % strip;
        let mut level = (0.07 + 0.93 * self.lum[r * cols + c]) * self.sbright[si];
        let covered = if full {
          true
        } else {
          let f = self.front[c];
          let head = f.trunc() as i32 == r as i32; // the bright heads of the wipe
          let cov = head || if self.state == CodeState::In { (r as f32) < f } else { (r as f32) >= f };
          if head {
            level = 1.0;
          } else if !cov {
            level = 0.0;
          }
          cov
        };
        self.cover[r * cols + c] = covered;
        let li = ((level * (Self::LEVELS - 1) as f32 + 0.5) as usize).min(Self::LEVELS - 1);
        let g = &self.atlas[(li * ng + self.streams[si] as usize) * cell..][..cell];
        for py in 0..ch {
          self.mask[(r * ch + py) * gw + c * cw..][..cw].copy_from_slice(&g[py * cw..(py + 1) * cw]);
        }
      }
    }
    // glow: quarter size, blurred, upscaled on the fly and screened into the glyph mask
    reduce::<1>(&self.mask, gw, self.gh, 4, &mut self.q, &mut self.sums);
    gaussian_blur::<1>(&mut self.q, self.qw, self.qh, 2.0, &mut self.scratch);
    let (w, ox, oy, qw) = (self.w, self.ox, self.oy, self.qw);
    for gy in 0..self.gh {
      let r = gy / ch;
      let (q0, q1, fy) = (self.qy.i0[gy] * qw, self.qy.i1[gy] * qw, self.qy.f[gy]);
      for (x, v) in self.qv.iter_mut().enumerate() {
        let (p, q) = (f32::from(self.q[q0 + x]), f32::from(self.q[q1 + x]));
        *v = p + (q - p) * fy;
      }
      let mrow = &self.mask[gy * gw..(gy + 1) * gw];
      let orow = &mut img.px[((oy + gy) * w + ox) * 3..((oy + gy) * w + ox + gw) * 3];
      for c in 0..cols {
        if !self.cover[r * cols + c] {
          continue;
        }
        for gx in c * cw..(c + 1) * cw {
          let (p, q) = (self.qv[self.qx.i0[gx]], self.qv[self.qx.i1[gx]]);
          let g = u32::from(self.glow_lut[(p + (q - p) * self.qx.f[gx] + 0.5) as usize]);
          let s = 255 - mul255(255 - u32::from(mrow[gx]), 255 - g);
          orow[gx * 3..gx * 3 + 3].copy_from_slice(&self.colour[s as usize]);
        }
      }
    }
    if full {
      // the whole picture is code: black around the grid
      let (gh, h) = (self.gh, self.h);
      img.fill_rect(0, 0, w as i32, oy as i32, [0; 3]);
      img.fill_rect(0, (oy + gh) as i32, w as i32, h as i32, [0; 3]);
      img.fill_rect(0, oy as i32, ox as i32, (oy + gh) as i32, [0; 3]);
      img.fill_rect((ox + gw) as i32, oy as i32, w as i32, (oy + gh) as i32, [0; 3]);
    }
  }
}

/// numpy's percentile (linear) of values v/255 given as a histogram of n values.
fn percentile(hist: &[u32; 256], n: u32, q: f32) -> f32 {
  let nth = |k: u32| {
    let mut c = 0;
    for (v, &cnt) in hist.iter().enumerate() {
      c += cnt;
      if c > k {
        return v as f32;
      }
    }
    255.0
  };
  let idx = q / 100.0 * (n.max(1) - 1) as f32;
  let k = idx.floor() as u32;
  let (a, b) = (nth(k), nth((k + 1).min(n.max(1) - 1)));
  (a + (b - a) * (idx - k as f32)) / 255.0
}

// ---------------------------------------------------------------- stamps

/// Rubber stamps: menu id -> text, ink colour.
pub const STAMPS: [(&str, &str, [u8; 3]); 2] = [("approved", "SCHVÁLENO", [20, 185, 70]), ("rejected", "ZAMÍTNUTO", [230, 25, 40])];

/// A rubber stamp slammed onto the picture: it drops from big and faint onto the lower
/// middle of the frame (over the chest, so the face stays free), the picture jolts on the
/// impact, it holds a moment and fades. Ink with gaps and uneven density, like the real
/// thing. One stamp at a time: a new one replaces the one shown.
///
/// Python keeps the Shake it kicks; here `step` takes it as a parameter.
pub struct Stamp {
  w: usize,
  h: usize,
  fps: f32,
  rng: Rng,
  /// made up front (a dropped frame if done on the trigger); a trigger only turns one at a
  /// random angle
  faces: Vec<(&'static str, Rgba)>,
  /// the current stamp: ink colour and its alpha mask, rotated, at the final size
  cur: Option<(Rgb, Gray)>,
  cx: f32,
  cy: f32,
  t: f32,
  hit: bool,
}

impl Stamp {
  const WIDTH: f32 = 0.5; // of the frame width: readable in a small tile
  const CENTER: f32 = 0.74; // vertical position of the centre, of the frame height
  const DROP: f32 = 0.16; // s from the top of the throw to the impact
  const HOLD: f32 = 2.6; // s on the picture after the impact
  const FADE: f32 = 0.5; // s
  const INK: f32 = 0.95; // opacity of full ink
  const HALO: f32 = 0.35; // soft light rim under the ink, so it reads on a dark shirt too

  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> Stamp {
    let font = Font::load(100.0, &["Red Hat Display:black", "Noto Sans:bold", "DejaVu Sans:bold"]);
    let mut s = Stamp { w, h, fps, rng, faces: Vec::new(), cur: None, cx: 0.0, cy: 0.0, t: 0.0, hit: false };
    for (kind, text, ink) in STAMPS {
      let face = s.face(&font, text, ink);
      s.faces.push((kind, face));
    }
    s
  }

  pub fn active(&self) -> bool {
    self.cur.is_some()
  }

  pub fn stop(&mut self) {
    self.cur = None;
  }

  /// Uniform noise of cells x cells px blobs, upscaled smoothly to w x h, 0..1.
  fn noise(rng: &mut Rng, w: usize, h: usize, cells: usize) -> Vec<f32> {
    let (nw, nh) = (2.max(w / cells), 2.max(h / cells));
    let n = Gray::from_vec(nw, nh, (0..nw * nh).map(|_| (rng.random() * 255.0) as u8).collect());
    n.resize(w, h, Filter::Bicubic).px.iter().map(|&v| f32::from(v) / 255.0).collect()
  }

  /// The stamp face at its final size, RGBA: double rounded border around the text,
  /// ink with uneven density and gaps, a soft light rim underneath.
  fn face(&mut self, f: &Font, text: &str, ink: [u8; 3]) -> Rgba {
    let rng = &mut self.rng;
    let [l, t, r, b] = f.bbox(text).map(|v| v.round());
    let (tw, th) = (r - l, b - t);
    let (px, py) = (46.0, 34.0); // padding inside the inner border
    let (o, i, gap) = (11.0, 4.0, 7.0); // outer and inner border width, gap between them
    let (wf, hf) = (tw + 2.0 * (px + o + gap + i), th + 2.0 * (py + o + gap + i));
    let (ww, hh) = (wf as usize, hf as usize);
    let mut a = Gray::new(ww, hh);
    draw::rounded_rectangle_outline(&mut a, [0.0, 0.0, wf - 1.0, hf - 1.0], 26.0, [255], o);
    draw::rounded_rectangle_outline(&mut a, [o + gap, o + gap, wf - 1.0 - o - gap, hf - 1.0 - o - gap], 16.0, [255], i);
    crate::text::text(&mut a, (wf - tw) / 2.0 - l, (hf - th) / 2.0 - t, text, f, [255]);
    // ink: smooth patches of thinner ink, blotches with none, fine speckle
    let density = Self::noise(rng, ww, hh, 40);
    let gaps = Self::noise(rng, ww, hh, 9);
    let mut alpha = Gray::new(ww, hh);
    for (k, o) in alpha.px.iter_mut().enumerate() {
      let g = if gaps[k] < 0.13 { 0.35 } else { 1.0 } * if rng.random() < 0.03 { 0.4 } else { 1.0 };
      let v = f32::from(a.px[k]) / 255.0 * (0.82 + 0.18 * density[k]) * g * Self::INK;
      *o = (v * 255.0) as u8;
    }
    alpha.blur(0.7);
    let scale = Self::WIDTH * self.w as f32 / wf;
    let (sw, sh) = (pyround(wf * scale) as usize, pyround(hf * scale) as usize);
    // the ink is one colour, so resizing the alpha alone is what PIL's premultiplied resize gives
    let alpha = alpha.resize(sw, sh, Filter::Lanczos);
    let mut halo_a = alpha.clone();
    halo_a.max_filter(5);
    halo_a.blur(5.0);
    halo_a.point1(&lut1(|v| (v * Self::HALO).floor()));
    let mut face = Rgb::filled(sw, sh, [255, 255, 255]).with_alpha(&halo_a);
    face.alpha_composite(&Rgb::filled(sw, sh, ink).with_alpha(&alpha), 0, 0);
    face
  }

  /// stamp.trigger(kind), kind a key of STAMPS ("approved", "rejected").
  pub fn trigger(&mut self, kind: &str) {
    let Some(i) = self.faces.iter().position(|(k, _)| *k == kind) else { return };
    let deg = self.rng.uniform(6.0, 13.0) * *self.rng.choice(&[-1.0f32, 1.0]);
    // turned premultiplied, as PIL does for RGBA, so the rim keeps its colour
    let rot = premultiply(&self.faces[i].1).rotate_expand(deg);
    self.cur = Some(unpremultiply(&rot));
    self.cx = self.w as f32 * (0.5 + self.rng.uniform(-0.04, 0.04));
    self.cy = self.h as f32 * Self::CENTER;
    self.t = 0.0;
    self.hit = false;
  }

  /// One frame; kicks `shake` (the main loop's Shake) on the impact.
  pub fn step(&mut self, shake: &mut Shake) {
    if self.cur.is_none() {
      return;
    }
    self.t += 1.0 / self.fps;
    if !self.hit && self.t >= Self::DROP {
      self.hit = true;
      shake.kick(0.014 * self.h as f32);
    }
    if self.t >= Self::DROP + Self::HOLD + Self::FADE {
      self.cur = None;
    }
  }

  /// Pastes the stamp onto img in place.
  pub fn render(&mut self, img: &mut Rgb) {
    let Some((s, mask)) = &self.cur else { return };
    let t = self.t;
    let (scale, alpha) = if t < Self::DROP {
      // thrown down: shrinking faster and faster, ink getting solid
      let u = t / Self::DROP;
      (2.3 - 1.3 * u * u, 0.25 + 0.75 * u)
    } else {
      // a little squash on the impact, then still; fading at the end
      let k = (t - Self::DROP) * self.fps;
      (if k < 2.0 { 0.96 } else { 1.0 }, ((Self::DROP + Self::HOLD + Self::FADE - t) / Self::FADE).min(1.0))
    };
    let (sw, sh) = if scale != 1.0 {
      (1.max(pyround(s.w as f32 * scale)) as usize, 1.max(pyround(s.h as f32 * scale)) as usize)
    } else {
      (s.w, s.h)
    };
    let lut = if alpha < 0.999 { lut1(|v| (v * alpha).floor()) } else { lut1(|v| v) };
    let (x, y) = (pyround(self.cx - sw as f32 / 2.0), pyround(self.cy - sh as f32 / 2.0));
    paste_scaled(img, s, mask, x, y, sw, sh, &lut);
  }
}

/// RGBA -> RGBa (colour times alpha), PIL's convert before it resamples RGBA.
fn premultiply(src: &Rgba) -> Rgba {
  let mut o = src.clone();
  for p in o.px.chunks_exact_mut(4) {
    let a = u32::from(p[3]);
    for k in 0..3 {
      p[k] = mul255(u32::from(p[k]), a) as u8;
    }
  }
  o
}

/// RGBa -> the colour (divided by alpha again) and the alpha.
fn unpremultiply(src: &Rgba) -> (Rgb, Gray) {
  let (mut rgb, mut a) = (Rgb::new(src.w, src.h), Gray::new(src.w, src.h));
  for ((d, m), s) in rgb.px.chunks_exact_mut(3).zip(a.px.iter_mut()).zip(src.px.chunks_exact(4)) {
    let al = u32::from(s[3]);
    *m = s[3];
    for k in 0..3 {
      d[k] = if al == 0 || al == 255 { s[k] } else { (255 * u32::from(s[k]) / al).min(255) as u8 };
    }
  }
  (rgb, a)
}

/// img.paste(src.resize((dw, dh), BILINEAR), (x, y), mask.resize((dw, dh), BILINEAR).point(lut)),
/// computed only where it lands on img and without the resized copies.
#[allow(clippy::too_many_arguments)]
fn paste_scaled(img: &mut Rgb, src: &Rgb, mask: &Gray, x: i32, y: i32, dw: usize, dh: usize, lut: &[u8; 256]) {
  let (x0, y0) = (x.max(0), y.max(0));
  let (x1, y1) = ((x + dw as i32).min(img.w as i32), (y + dh as i32).min(img.h as i32));
  if x0 >= x1 || y0 >= y1 {
    return;
  }
  let iw = img.w;
  let blend = |d: &mut [u8], s: [u8; 3], m: u32| {
    if m == 255 {
      d.copy_from_slice(&s);
    } else {
      for k in 0..3 {
        d[k] = (mul255(u32::from(s[k]), m) + mul255(u32::from(d[k]), 255 - m)).min(255) as u8;
      }
    }
  };
  if dw == src.w && dh == src.h {
    for dy in y0..y1 {
      let sy = (dy - y) as usize;
      for dx in x0..x1 {
        let sx = (dx - x) as usize;
        let m = u32::from(lut[mask.px[sy * src.w + sx] as usize]);
        if m != 0 {
          let s = (sy * src.w + sx) * 3;
          let d = (dy as usize * iw + dx as usize) * 3;
          blend(&mut img.px[d..d + 3], [src.px[s], src.px[s + 1], src.px[s + 2]], m);
        }
      }
    }
    return;
  }
  let (lx, ly) = (Lerp::new(src.w, dw), Lerp::new(src.h, dh));
  for dy in y0..y1 {
    let j = (dy - y) as usize;
    let (r0, r1, fy) = (ly.i0[j] * src.w, ly.i1[j] * src.w, ly.f[j]);
    for dx in x0..x1 {
      let i = (dx - x) as usize;
      let (c0, c1, fx) = (lx.i0[i], lx.i1[i], lx.f[i]);
      let bil = |a: u8, b: u8, c: u8, d: u8| {
        let top = f32::from(a) + (f32::from(b) - f32::from(a)) * fx;
        let bot = f32::from(c) + (f32::from(d) - f32::from(c)) * fx;
        (top + (bot - top) * fy + 0.5) as u8
      };
      let mp = &mask.px;
      let m = u32::from(lut[bil(mp[r0 + c0], mp[r0 + c1], mp[r1 + c0], mp[r1 + c1]) as usize]);
      if m == 0 {
        continue;
      }
      let p = |r: usize, c: usize, k: usize| src.px[(r + c) * 3 + k];
      let s: [u8; 3] = std::array::from_fn(|k| bil(p(r0, c0, k), p(r0, c1, k), p(r1, c0, k), p(r1, c1, k)));
      let d = (dy as usize * iw + dx as usize) * 3;
      blend(&mut img.px[d..d + 3], s, m);
    }
  }
}

// ---------------------------------------------------------------- déjà vu

/// "A glitch in the Matrix": the picture tears, the last SECONDS play once more (whatever
/// was on screen, effects included), and it tears back to live, like the black cat walking
/// by twice. Keeps the last SECONDS of output frames for it, as I420 (half the memory of
/// RGB) in a ring allocated once: one frame copy per frame, no other work.
pub struct DejaVu {
  w: usize,
  h: usize,
  rng: Rng,
  cap: usize,
  flen: usize,
  ring: Vec<u8>, // cap frames of flen bytes
  next: usize,   // the slot the next live frame goes to
  len: usize,    // frames kept
  /// the frames being played again: (oldest slot, how many)
  replay: Option<(usize, usize)>,
  i: usize,
  rgb: Rgb, // a torn frame in the making
  row: Vec<u8>,
}

impl DejaVu {
  const SECONDS: f32 = 1.5;
  const GLITCH: usize = 3; // frames of tearing on the way in and on the way out

  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> DejaVu {
    let cap = ((Self::SECONDS * fps) as usize).max(1);
    let flen = w * h * 3 / 2;
    // zeroed, so the pages are only touched when frames land in them
    DejaVu { w, h, rng, cap, flen, ring: vec![0; cap * flen], next: 0, len: 0, replay: None, i: 0, rgb: Rgb::new(w, h), row: vec![0; w * 3] }
  }

  pub fn active(&self) -> bool {
    self.replay.is_some()
  }

  /// Replays only with at least half of SECONDS kept.
  pub fn trigger(&mut self) {
    if self.replay.is_none() && self.len >= self.cap / 2 {
      self.replay = Some(((self.next + self.cap - self.len) % self.cap, self.len));
      self.i = 0;
    }
  }

  pub fn stop(&mut self) {
    self.replay = None;
    self.len = 0;
    self.next = 0;
  }

  fn push(&mut self, yuv: &[u8]) {
    self.ring[self.next * self.flen..(self.next + 1) * self.flen].copy_from_slice(yuv);
    self.next = (self.next + 1) % self.cap;
    self.len = (self.len + 1).min(self.cap);
  }

  /// Takes the live output frame (I420, as crate::img::to_i420 lays it out) and replaces it
  /// in place with the one to send.
  pub fn frame(&mut self, yuv: &mut [u8]) {
    assert_eq!(yuv.len(), self.flen, "an I420 frame of {}x{}", self.w, self.h);
    let Some((start, n)) = self.replay else {
      self.push(yuv);
      return;
    };
    let (g, i) = (Self::GLITCH, self.i);
    self.i += 1;
    if i < g {
      // tearing into the past
      let strength = (i + 1) as f32 / g as f32;
      self.glitch(if i < g - 1 { None } else { Some(start) }, yuv, strength);
    } else if i < g + n {
      let s = (start + i - g) % self.cap;
      yuv.copy_from_slice(&self.ring[s * self.flen..(s + 1) * self.flen]);
    } else if i < 2 * g + n {
      // and back
      self.glitch(None, yuv, 1.0 - (i - g - n) as f32 / g as f32);
    } else {
      self.stop(); // fresh frames only, the next one does not replay this one
      self.push(yuv);
    }
  }

  /// A torn frame (of the kept slot, or of yuv itself) into yuv: colour channels apart,
  /// horizontal bands shifted, a green cast.
  fn glitch(&mut self, slot: Option<usize>, yuv: &mut [u8], strength: f32) {
    let (w, h) = (self.w, self.h);
    match slot {
      Some(s) => i420_to_rgb(&self.ring[s * self.flen..(s + 1) * self.flen], w, h, &mut self.rgb.px),
      None => i420_to_rgb(yuv, w, h, &mut self.rgb.px),
    }
    // red k px to the right, blue k px to the left, wrapping around (ImageChops.offset)
    let k = (6.0 + 18.0 * strength) as usize % w;
    for row in self.rgb.px.chunks_exact_mut(w * 3) {
      self.row.copy_from_slice(row);
      for x in 0..w {
        row[x * 3] = self.row[((x + w - k) % w) * 3];
        row[x * 3 + 2] = self.row[((x + k) % w) * 3 + 2];
      }
    }
    for _ in 0..self.rng.integers(4, 9) {
      let y = self.rng.integers(0, h as i32 - 8) as usize;
      let bh = self.rng.integers(6, 50) as usize;
      let dx = (self.rng.normal() * 45.0 * strength) as i32; // int(): towards zero
      let shift = dx.rem_euclid(w as i32) as usize * 3;
      for row in self.rgb.px[y * w * 3..h.min(y + bh) * w * 3].chunks_exact_mut(w * 3) {
        row.rotate_right(shift);
      }
    }
    crate::fx::tint(&mut self.rgb, 0.4 * strength);
    crate::img::to_i420(&self.rgb.px, w, h, yuv);
  }
}

/// I420 (BT.601, limited range) to RGB: the inverse of crate::img::to_i420, the chroma of
/// each 2x2 block used for all four pixels.
fn i420_to_rgb(yuv: &[u8], w: usize, h: usize, rgb: &mut [u8]) {
  let (yp, uv) = yuv.split_at(w * h);
  let (up, vp) = uv.split_at(w * h / 4);
  let cw = w / 2;
  for (y, (yrow, out)) in yp.chunks_exact(w).zip(rgb.chunks_exact_mut(w * 3)).enumerate() {
    let (urow, vrow) = (&up[(y / 2) * cw..(y / 2 + 1) * cw], &vp[(y / 2) * cw..(y / 2 + 1) * cw]);
    for (x, (&yv, px)) in yrow.iter().zip(out.chunks_exact_mut(3)).enumerate() {
      let c = 298 * (i32::from(yv) - 16) + 128;
      let (d, e) = (i32::from(urow[x / 2]) - 128, i32::from(vrow[x / 2]) - 128);
      px[0] = ((c + 409 * e) >> 8).clamp(0, 255) as u8;
      px[1] = ((c - 100 * d - 208 * e) >> 8).clamp(0, 255) as u8;
      px[2] = ((c + 516 * d) >> 8).clamp(0, 255) as u8;
    }
  }
}

// ---------------------------------------------------------------- be right back

/// The "be right back" card: the whole picture blurred hard and dimmed (the room stays
/// private while you are gone), a big glowing BRB in Matrix green and the Czech line under
/// it. The glow breathes slowly, so the others can tell the picture is live, not frozen.
/// On while the "brb" mode is (`on`); fades in and out.
pub struct Away {
  w: usize,
  h: usize,
  dt: f32,
  pub on: bool,
  level: f32, // 0 = the live picture .. 1 = the card
  t: f32,
  dim: [u8; 256],
  core: Gray,
  glow: Gray,
  rgb: Rgb,
  pos: (i32, i32),
  // per-frame buffers
  sw: usize,
  small: Vec<u8>,
  sums: Vec<u32>,
  scratch: Scratch,
  rows: Vec<f32>,
  bx: Lerp,
  by: Lerp,
  card: Rgb,
  mask: Gray,
}

impl Away {
  const TEXT: (&str, &str) = ("BRB", "Hned jsem zpátky");
  const BLUR: f32 = 48.0; // px
  const DIM: f32 = 0.45;
  const FADE: f32 = 0.4; // s
  const BREATH: f32 = 2.4; // s per glow cycle

  pub fn new(w: usize, h: usize, fps: f32) -> Away {
    let (hf, wf) = (h as f32, w as f32);
    let big = Font::load(pyround(0.30 * hf) as f32, &["Red Hat Display:black", "Noto Sans:bold", "DejaVu Sans:bold"]);
    let small = Font::load(pyround(0.065 * hf) as f32, &["Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold"]);
    let [l1, t1, r1, b1] = big.bbox(Self::TEXT.0);
    let [l2, t2, r2, b2] = small.bbox(Self::TEXT.1);
    let (pad, gap) = (pyround(0.06 * hf) as f32, pyround(0.045 * hf) as f32);
    let ww = (r1 - l1).max(r2 - l2) + 2.0 * pad;
    let hh = (b1 - t1) + gap + (b2 - t2) + 2.0 * pad;
    let (bw, bh) = (ww as usize, hh as usize);
    let (mut head, mut line) = (Gray::new(bw, bh), Gray::new(bw, bh));
    crate::text::text(&mut head, (ww - (r1 - l1)) / 2.0 - l1, pad - t1, Self::TEXT.0, &big, [255]);
    crate::text::text(&mut line, (ww - (r2 - l2)) / 2.0 - l2, pad + (b1 - t1) + gap - t2, Self::TEXT.1, &small, [255]);
    let mut core = head.clone();
    core.lighter(&line);
    let mut glow = core.clone();
    glow.max_filter(7);
    glow.blur(pyround(0.025 * hf) as f32);
    // near-white BRB like the heads of the rain streams, the line in Matrix green
    let mut rgb = Rgb::filled(bw, bh, [120, 255, 150]);
    rgb.composite(&Rgb::filled(bw, bh, HEAD), &head);
    let (sw, sh) = (w.div_ceil(4), h.div_ceil(4));
    Away {
      w,
      h,
      dt: 1.0 / fps,
      on: false,
      level: 0.0,
      t: 0.0,
      dim: lut1(|v| (v * Self::DIM).floor()),
      core,
      glow,
      rgb,
      pos: (((wf - ww) / 2.0).floor() as i32, ((hf - hh) / 2.0).floor() as i32),
      sw,
      small: vec![0; sw * sh * 3],
      sums: Vec::new(),
      scratch: Scratch::default(),
      rows: vec![0.0; sh * w * 3],
      bx: Lerp::new(sw, w),
      by: Lerp::new(sh, h),
      card: Rgb::new(w, h),
      mask: Gray::new(bw, bh),
    }
  }

  pub fn active(&self) -> bool {
    self.on || self.level > 0.0
  }

  pub fn stop(&mut self) {
    self.on = false;
    self.level = 0.0;
  }

  pub fn step(&mut self) {
    self.t += self.dt;
    let target = if self.on { 1.0 } else { 0.0 };
    let rate = self.dt / Self::FADE;
    self.level += (target - self.level).clamp(-rate, rate);
    if !self.on && self.level == 0.0 {
      self.t = 0.0; // (a clock left running for days would lose its fractions)
    }
  }

  /// The card over img (blended in while it fades), in place.
  pub fn render(&mut self, img: &mut Rgb) {
    if self.level <= 0.0 {
      return;
    }
    let (w, h, sw) = (self.w, self.h, self.sw);
    let sh = self.small.len() / (sw * 3);
    // blur_image(img, BLUR): quarter size, GaussianBlur(BLUR / 4), back up bilinearly; dimmed
    reduce::<3>(&img.px, w, h, 4, &mut self.small, &mut self.sums);
    gaussian_blur::<3>(&mut self.small, sw, sh, Self::BLUR / 4.0, &mut self.scratch);
    for (y, out) in self.rows.chunks_exact_mut(w * 3).enumerate() {
      self.bx.row::<3>(&self.small[y * sw * 3..(y + 1) * sw * 3], out);
    }
    let direct = self.level >= 1.0; // no blend needed: the card goes straight into img
    let card = if direct { &mut *img } else { &mut self.card };
    let n = w * 3;
    for y in 0..h {
      let (r0, r1, fy) = (self.by.i0[y] * n, self.by.i1[y] * n, self.by.f[y]);
      let (a, b) = (&self.rows[r0..r0 + n], &self.rows[r1..r1 + n]);
      for ((o, &p), &q) in card.px[y * n..(y + 1) * n].iter_mut().zip(a).zip(b) {
        *o = self.dim[(p + (q - p) * fy + 0.5) as u8 as usize];
      }
    }
    let g = 0.55 + 0.35 * (0.5 + 0.5 * (std::f32::consts::TAU * self.t / Self::BREATH).sin());
    let glut = lut1(|v| (v * g).floor());
    for (m, (&c, &gl)) in self.mask.px.iter_mut().zip(self.core.px.iter().zip(&self.glow.px)) {
      *m = c.max(glut[gl as usize]);
    }
    card.paste_masked(&self.rgb, self.pos.0, self.pos.1, &self.mask);
    if !direct {
      let l = self.level;
      img.blend(&self.card, (3.0 - 2.0 * l) * l * l); // smoothstep
    }
  }
}

// ---------------------------------------------------------------- name tag

const SCRAMBLE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789#$%&@*+=<>";

/// MATRIX_CAM_NAME, else the full name of the user account (GECOS), else $USER.
pub fn default_name() -> String {
  let mut name = std::env::var("MATRIX_CAM_NAME").unwrap_or_default().trim().to_string();
  if name.is_empty() {
    // SAFETY: getpwuid returns a pointer to static storage or null; it is read at once
    // (the effects are made before any other thread could call it).
    unsafe {
      let pw = libc::getpwuid(libc::getuid());
      if !pw.is_null() && !(*pw).pw_gecos.is_null() {
        let gecos = std::ffi::CStr::from_ptr((*pw).pw_gecos).to_string_lossy();
        name = gecos.split(',').next().unwrap_or("").trim().to_string();
      }
    }
  }
  if name.is_empty() { std::env::var("USER").unwrap_or_default() } else { name }
}

/// One line of the name tag, rendered up front: each letter's mask and where it goes, and
/// the scrambling glyphs in the same font.
struct TagLine {
  chars: Vec<char>,
  at: Vec<f32>,    // getlength(text[:i])
  adv: Vec<f32>,   // getlength(ch)
  masks: Vec<TextMask>,
  scramble: Vec<(TextMask, f32)>,
  x: f32,
  y: f32,
  start: f32,
}

impl TagLine {
  fn new(text: &str, font: &Font, x: f32, y: f32, start: f32) -> TagLine {
    let chars: Vec<char> = text.chars().collect();
    let at = (0..chars.len()).map(|i| font.length(&chars[..i].iter().collect::<String>())).collect();
    let adv = chars.iter().map(|c| font.length(&c.to_string())).collect();
    let masks = chars.iter().map(|c| font.mask(&c.to_string(), 0)).collect();
    let scramble = SCRAMBLE.chars().map(|c| (font.mask(&c.to_string(), 0), font.length(&c.to_string()))).collect();
    TagLine { chars, at, adv, masks, scramble, x, y, start }
  }
}

/// Name tag, a lower third: a dark bar slides in from the left and your name decodes into
/// it out of scrambled glyphs, Matrix style, left to right, the role under it right after;
/// it holds, scrambles away and slides out. Name and role: MATRIX_CAM_NAME and
/// MATRIX_CAM_ROLE (in ~/.config/matrix-cam/env), the name defaulting to the full name of
/// the user account. Placed above the bottom edge, where the apps put their own name label. ~7 s.
pub struct NameTag {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  has_text: bool,
  lines: Vec<TagLine>, // the name, and the role when there is one
  base: Rgba,          // the empty bar
  bar: Rgba,
  t: Option<f32>,
}

impl NameTag {
  // s: bar in, between letters, scrambling before a letter settles
  const SLIDE: f32 = 0.3;
  const STEP: f32 = 0.06;
  const LEAD: f32 = 0.3;
  const HOLD_TO: f32 = 5.4;
  const OUT: f32 = 0.7;

  /// Name and role from the environment (default_name(), MATRIX_CAM_ROLE).
  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> NameTag {
    let role = std::env::var("MATRIX_CAM_ROLE").unwrap_or_default().trim().to_string();
    Self::with_text(w, h, fps, rng, &default_name(), &role)
  }

  /// With a given name and role ("" for none).
  pub fn with_text(w: usize, h: usize, fps: f32, rng: Rng, name: &str, role: &str) -> NameTag {
    let hf = h as f32;
    let f1 = Font::load(pyround(0.08 * hf) as f32, &["Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold"]);
    let f2 = Font::load(pyround(0.048 * hf) as f32, &["Red Hat Display:medium", "Noto Sans", "DejaVu Sans"]);
    // the bar is the same every time: its size and the letters' places worked out once
    let (pad, gap) = (pyround(0.022 * hf) as f32, pyround(0.008 * hf) as f32);
    let [_, t1, _, b1] = f1.bbox(if name.is_empty() { " " } else { name });
    let [_, t2, _, b2] = f2.bbox(if role.is_empty() { " " } else { role });
    let tw = f1.length(name).max(if role.is_empty() { 0.0 } else { f2.length(role) });
    let bw = (tw + 2.0 * pad + 10.0) as usize;
    let bh = ((b1 - t1) + if role.is_empty() { 0.0 } else { gap + b2 - t2 } + 2.0 * pad) as usize;
    let mut base = Rgba::new(bw, bh);
    draw::rounded_rectangle(&mut base, [0.0, 0.0, bw as f32 - 1.0, bh as f32 - 1.0], 8.0, [0, 12, 4, 165]);
    draw::rectangle(&mut base, [0.0, 0.0, 5.0, bh as f32 - 1.0], [40, 255, 90, 235]); // the green edge
    let mut lines = vec![TagLine::new(name, &f1, pad + 10.0, pad - t1, Self::SLIDE)];
    if !role.is_empty() {
      // starts while the name is still settling
      let start = Self::SLIDE + Self::STEP * name.chars().count() as f32 * 0.5;
      lines.push(TagLine::new(role, &f2, pad + 10.0, pad + (b1 - t1) + gap - t2, start));
    }
    NameTag { w, h, dt: 1.0 / fps, rng, has_text: !name.is_empty() || !role.is_empty(), lines, bar: base.clone(), base, t: None }
  }

  pub fn active(&self) -> bool {
    self.t.is_some()
  }

  pub fn stop(&mut self) {
    self.t = None;
  }

  pub fn trigger(&mut self) {
    if self.has_text {
      self.t = Some(0.0);
    }
  }

  pub fn step(&mut self) {
    if let Some(t) = self.t {
      let t = t + self.dt;
      self.t = (t < Self::HOLD_TO + Self::OUT + Self::SLIDE).then_some(t);
    }
  }

  /// One line, each letter scrambling until its turn and then settling; scrambling
  /// away again (right to left) at the end.
  fn line(bar: &mut Rgba, l: &TagLine, t: f32, rng: &mut Rng) {
    let n = l.chars.len();
    for i in 0..n {
      let settle = l.start + Self::STEP * i as f32 + Self::LEAD;
      if t < l.start + Self::STEP * i as f32 {
        continue; // not there yet
      }
      let out = Self::HOLD_TO + Self::STEP * 0.5 * (n - 1 - i) as f32;
      if t >= out + 0.25 {
        continue; // gone
      }
      let cx = l.x + l.at[i];
      if l.chars[i] == ' ' {
        continue;
      }
      if t < settle || t >= out {
        let (g, gl) = &l.scramble[rng.below(l.scramble.len())];
        let c = if rng.random() < 0.7 { [40, 255, 90, 255] } else { [200, 255, 215, 255] };
        g.draw(bar, cx + (l.adv[i] - gl) / 2.0, l.y, c, c);
      } else {
        let c = [240, 255, 245, 255];
        l.masks[i].draw(bar, cx, l.y, c, c);
      }
    }
  }

  pub fn render(&mut self, img: &mut Rgb) {
    let Some(t) = self.t else { return };
    let (w, h) = (self.w as f32, self.h as f32);
    self.bar.px.copy_from_slice(&self.base.px);
    for l in &self.lines {
      Self::line(&mut self.bar, l, t, &mut self.rng);
    }
    // slides in from the left edge and back out
    let end = Self::HOLD_TO + Self::OUT;
    let k = if t < end { (t / Self::SLIDE).min(1.0) } else { (1.0 - (t - end) / Self::SLIDE).max(0.0) };
    let k = 1.0 - (1.0 - k).powi(3);
    let x = (0.06 * w - (1.0 - k) * (self.bar.w as f32 + 0.06 * w)) as i32; // int(): towards zero
    img.alpha_composite(&self.bar, x, (0.80 * h - self.bar.h as f32) as i32);
  }
}

// ---------------------------------------------------------------- meme: deal with it

/// pixel sunglasses, 30 x 6 cells: # black, o white shine
const SHADES: [&str; 6] = [
  "##############################",
  "##############################",
  "  ###o#######    ###o#######  ",
  "   ###o######    ####o######  ",
  "    ########      ########    ",
  "     ######        ######     ",
];

/// "Deal with it": pixel sunglasses come down from above the frame, slowly and steadily,
/// right onto your eyes (the face detector runs on every frame meanwhile, so they stay on
/// them), then DEAL WITH IT appears at the bottom; a few seconds later the glasses are
/// whisked off. ~6 s.
pub struct Shades {
  w: usize,
  h: usize,
  dt: f32,
  pixels: Rgb,
  alpha: Gray,
  text: TextMask,
  tw: f32,
  t: Option<f32>,
  /// pixel art: scaled with hard edges, remade only when the face size changes
  cache: Option<(usize, Rgb, Gray)>,
}

impl Shades {
  const DROP: f32 = 1.6;
  const HOLD_TO: f32 = 5.4;
  const OFF: f32 = 0.35;
  const TEXT: &str = "DEAL WITH IT";

  pub fn new(w: usize, h: usize, fps: f32) -> Shades {
    let (cw, ch) = (SHADES[0].len(), SHADES.len());
    let (mut pixels, mut alpha) = (Rgb::new(cw, ch), Gray::new(cw, ch));
    for (y, row) in SHADES.iter().enumerate() {
      for (x, c) in row.bytes().enumerate() {
        if c != b' ' {
          pixels.set(x, y, if c == b'o' { [255, 255, 255] } else { [12, 12, 14] });
          alpha.set(x, y, [255]);
        }
      }
    }
    let font = Font::load(pyround(0.1 * h as f32) as f32, &["DejaVu Sans Mono:bold", "Noto Sans Mono:bold"]);
    Shades { w, h, dt: 1.0 / fps, pixels, alpha, text: outlined_mask(Self::TEXT, &font, None), tw: font.length(Self::TEXT), t: None, cache: None }
  }

  pub fn active(&self) -> bool {
    self.t.is_some()
  }

  pub fn stop(&mut self) {
    self.t = None;
  }

  pub fn trigger(&mut self) {
    self.t = Some(0.0);
  }

  pub fn step(&mut self) {
    if let Some(t) = self.t {
      let t = t + self.dt;
      self.t = (t < Self::HOLD_TO + Self::OFF).then_some(t);
    }
  }

  /// shades.render(img, track.head(person)), in place.
  pub fn render(&mut self, img: &mut Rgb, head: Head) {
    let Some(t) = self.t else { return };
    let (w, h) = (self.w as f32, self.h as f32);
    let width = (1.2 * head.fw).max(0.0) as usize;
    if width > 0 && self.cache.as_ref().is_none_or(|c| c.0 != width) {
      let gh = width * SHADES.len() / SHADES[0].len();
      self.cache = Some((width, self.pixels.resize(width, gh, Filter::Nearest), self.alpha.resize(width, gh, Filter::Nearest)));
    }
    if let Some((_, glasses, mask)) = &self.cache
      && width > 0
    {
      let gh = glasses.h as f32;
      let eyes = head.top + 0.97 * head.fh; // the eye line: 42 % into the face box (the box takes in the forehead)
      let y_on = eyes - gh * 0.55;
      let y = if t < Self::DROP {
        -gh + (y_on + gh) * t / Self::DROP // coming down at an even pace, like the original
      } else if t < Self::HOLD_TO {
        y_on
      } else {
        y_on - (y_on + gh) * (t - Self::HOLD_TO) / Self::OFF // whisked off upwards
      };
      img.paste_masked(glasses, (head.cx - width as f32 / 2.0) as i32, y as i32, mask);
    }
    if (Self::DROP + 0.3..Self::HOLD_TO).contains(&t) {
      self.text.draw(img, (w - self.tw) / 2.0, 0.8 * h, [255, 255, 255], [0, 0, 0]);
    }
  }
}

// ---------------------------------------------------------------- meme: caption

/// A meme caption: big white letters with a thick black outline, a line at the top and,
/// a beat later, the punch line at the bottom. MATRIX_CAM_MEME="TOP|BOTTOM" (in
/// ~/.config/matrix-cam/env) changes the text. ~6 s.
pub struct Caption {
  w: usize,
  h: usize,
  dt: f32,
  /// per line: the lettering (None for an empty line), its width, its y (of the frame height)
  lines: Vec<(Option<TextMask>, f32, f32)>,
  t: Option<f32>,
}

impl Caption {
  pub const DEFAULT: &str = "TENHLE MEETING|MOHL BÝT E-MAIL";
  const BEAT: f32 = 0.9;
  const HOLD_TO: f32 = 6.0;
  const OUT: f32 = 0.4;

  /// The text from MATRIX_CAM_MEME, else DEFAULT.
  pub fn new(w: usize, h: usize, fps: f32) -> Caption {
    let env = std::env::var("MATRIX_CAM_MEME").unwrap_or_default();
    let env = env.trim();
    Self::with_text(w, h, fps, if env.is_empty() { Self::DEFAULT } else { env })
  }

  /// With a given "TOP|BOTTOM" text.
  pub fn with_text(w: usize, h: usize, fps: f32, meme: &str) -> Caption {
    let (top, bottom) = meme.split_once('|').unwrap_or((meme, ""));
    let base = Font::load(pyround(0.13 * h as f32) as f32, &["DejaVu Sans Condensed:bold", "DejaVu Sans:bold"]);
    let lines = [(top, 0.04), (bottom, 0.83)]
      .into_iter()
      .map(|(text, y)| {
        let text = text.trim().to_uppercase();
        let f = Self::fit(&base, &text, w, h);
        let mask = (!text.is_empty()).then(|| outlined_mask(&text, &f, None));
        (mask, f.length(&text), y)
      })
      .collect();
    Caption { w, h, dt: 1.0 / fps, lines, t: None }
  }

  /// The biggest condensed bold font that fits the text across the frame.
  fn fit(base: &Font, text: &str, w: usize, h: usize) -> Font {
    let mut size = pyround(0.13 * h as f32);
    while size > 12 {
      let f = base.sized(size as f32);
      if f.length(text) <= 0.92 * w as f32 {
        return f;
      }
      size = (size as f32 * 0.92) as i32;
    }
    base.sized(size as f32)
  }

  pub fn active(&self) -> bool {
    self.t.is_some()
  }

  pub fn stop(&mut self) {
    self.t = None;
  }

  pub fn trigger(&mut self) {
    self.t = Some(0.0);
  }

  pub fn step(&mut self) {
    if let Some(t) = self.t {
      let t = t + self.dt;
      self.t = (t < Self::HOLD_TO + Self::OUT).then_some(t);
    }
  }

  pub fn render(&mut self, img: &mut Rgb) {
    let Some(t) = self.t else { return };
    for (i, (mask, tw, y)) in self.lines.iter().enumerate() {
      let start = i as f32 * Self::BEAT;
      let Some(mask) = mask else { continue };
      if t < start || t >= Self::HOLD_TO {
        continue;
      }
      mask.draw(img, (self.w as f32 - tw) / 2.0, y * self.h as f32, [255, 255, 255], [0, 0, 0]);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::face::FaceTrack;
  use crate::testkit;
  use std::time::Instant;

  fn head_of(sc: &testkit::Scene) -> Head {
    let mut tr = FaceTrack::new(sc.img.w, sc.img.h);
    tr.update(sc.face);
    tr.head(Some(&sc.person))
  }

  fn report(name: &str, ms: &[f64]) {
    let avg = ms.iter().sum::<f64>() / ms.len().max(1) as f64;
    let worst = ms.iter().copied().fold(0.0, f64::max);
    eprintln!("{name}: {} frames, avg {avg:.2} ms, worst {worst:.2} ms", ms.len());
  }

  /// Runs an effect frame by frame on fresh copies of the scene until it ends (or `max`
  /// frames): `frame(i, img)` steps and draws it; the time of that is what is measured.
  /// Every `every`-th frame is saved.
  fn run(name: &str, max: usize, every: usize, mut frame: impl FnMut(usize, &mut Rgb) -> bool) {
    let Some(sc) = testkit::scene() else { return };
    let out = testkit::out_dir(name);
    let mut ms = Vec::new();
    for i in 0..max {
      let mut img = sc.img.clone();
      let t = Instant::now();
      let on = frame(i, &mut img);
      ms.push(t.elapsed().as_secs_f64() * 1e3);
      if i % every == 0 {
        testkit::save(&out, i, &img);
      }
      if !on {
        break;
      }
    }
    report(name, &ms);
  }

  #[test]
  #[ignore]
  fn cards_code() {
    let Some(sc) = testkit::scene() else { return };
    let t = Instant::now();
    let mut code = CodeVision::new(1280, 720, 30.0, Rng::new(1), 9, 4.0);
    eprintln!("code vision made in {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    code.trigger();
    run("cards_code", 400, 3, |_, img| {
      code.step();
      if code.active() {
        code.sample(img, Some(&sc.person));
        code.render(img);
      }
      code.active()
    });
  }

  #[test]
  #[ignore]
  fn cards_stamp() {
    for kind in ["approved", "rejected"] {
      let t = Instant::now();
      let mut stamp = Stamp::new(1280, 720, 30.0, Rng::new(if kind == "approved" { 1 } else { 2 }));
      eprintln!("stamps made in {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
      let mut shake = Shake::new(Rng::new(3));
      let t = Instant::now();
      stamp.trigger(kind);
      eprintln!("trigger {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
      run(&format!("cards_stamp_{kind}"), 200, 1, |_, img| {
        stamp.step(&mut shake);
        stamp.render(img);
        shake.apply(img);
        stamp.active() || shake.active()
      });
    }
  }

  /// The scene with a name tag sliding in (so the replay shows something that moved),
  /// déjà vu triggered a second later; only dejavu.frame is timed.
  #[test]
  #[ignore]
  fn cards_dejavu() {
    let Some(sc) = testkit::scene() else { return };
    let (w, h) = (sc.img.w, sc.img.h);
    let out = testkit::out_dir("cards_dejavu");
    let mut tag = NameTag::with_text(w, h, 30.0, Rng::new(5), "Thomas A. Anderson", "Matrix Cam test");
    let mut dv = DejaVu::new(w, h, 30.0, Rng::new(6));
    let mut yuv = vec![0u8; w * h * 3 / 2];
    let mut back = Rgb::new(w, h);
    let (mut replaying, mut keeping) = (Vec::new(), Vec::new());
    for i in 0..150 {
      if i == 5 {
        tag.trigger();
      }
      if i == 35 {
        dv.trigger();
        assert!(dv.active());
      }
      let mut img = sc.img.clone();
      tag.step();
      tag.render(&mut img);
      crate::img::to_i420(&img.px, w, h, &mut yuv);
      let was = dv.active();
      let t = Instant::now();
      dv.frame(&mut yuv);
      let dt = t.elapsed().as_secs_f64() * 1e3;
      if was { replaying.push(dt) } else { keeping.push(dt) }
      i420_to_rgb(&yuv, w, h, &mut back.px);
      testkit::save(&out, i, &back);
    }
    assert!(!dv.active());
    report("cards_dejavu (frame() while replaying)", &replaying);
    report("cards_dejavu (frame() otherwise, a ring copy)", &keeping);
  }

  #[test]
  #[ignore]
  fn cards_brb() {
    let t = Instant::now();
    let mut away = Away::new(1280, 720, 30.0);
    eprintln!("BRB card made in {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    away.on = true;
    run("cards_brb", 300, 3, |i, img| {
      if i == 150 {
        away.on = false;
      }
      away.step();
      away.render(img);
      away.active()
    });
  }

  #[test]
  #[ignore]
  fn cards_nametag() {
    let t = Instant::now();
    let mut tag = NameTag::new(1280, 720, 30.0, Rng::new(1));
    eprintln!("name tag made in {:.1} ms (name {:?})", t.elapsed().as_secs_f64() * 1e3, default_name());
    tag.trigger();
    run("cards_nametag", 300, 3, |_, img| {
      tag.step();
      tag.render(img);
      tag.active()
    });
  }

  #[test]
  #[ignore]
  fn cards_shades() {
    let Some(sc) = testkit::scene() else { return };
    let head = head_of(&sc);
    let mut shades = Shades::new(1280, 720, 30.0);
    shades.trigger();
    run("cards_shades", 300, 3, |_, img| {
      shades.step();
      shades.render(img, head);
      shades.active()
    });
  }

  #[test]
  #[ignore]
  fn cards_caption() {
    let t = Instant::now();
    let mut cap = Caption::new(1280, 720, 30.0);
    eprintln!("caption made in {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    cap.trigger();
    run("cards_caption", 300, 3, |_, img| {
      cap.step();
      cap.render(img);
      cap.active()
    });
  }

  /// i420_to_rgb undoes to_i420 up to rounding, for flat colours (no chroma subsampling
  /// loss) and for any greys.
  #[test]
  fn i420_round_trip() {
    let (w, h) = (8, 4);
    let mut yuv = vec![0u8; w * h * 3 / 2];
    let mut back = vec![0u8; w * h * 3];
    let mut check = |px: &[u8]| {
      crate::img::to_i420(px, w, h, &mut yuv);
      i420_to_rgb(&yuv, w, h, &mut back);
      let worst = back.iter().zip(px).map(|(&a, &b)| (i32::from(a) - i32::from(b)).abs()).max().unwrap();
      assert!(worst <= 3, "{worst}: {px:?} -> {back:?}");
    };
    for c in [[0u8, 0, 0], [255, 255, 255], [20, 185, 70], [230, 25, 40], [40, 255, 90], [90, 60, 200]] {
      check(&c.repeat(w * h));
    }
    check(&(0..w * h).flat_map(|i| [(i * 9 % 256) as u8; 3]).collect::<Vec<_>>());
  }
}
