//! The Matrix digital rain: its state (falling streams, flickering glyphs, decoding row
//! sweeps, downpours with a green tint) and its rendering with a dark backdrop and a glow,
//! ported from the Python filter (State, Drop, Flicker, RowSweep, advance, Renderer).

use std::path::PathBuf;
use std::process::Command;

use ab_glyph::{Font, FontRef, PxScale, VariableFont, point};

use crate::rng::Rng;

const GREEN: [f32; 3] = [40.0, 255.0, 90.0];
const HEAD: [f32; 3] = [215.0, 255.0, 225.0];

pub struct Params {
  pub rain: f32,   // falling streams per second
  pub glyphs: f32, // lone flickering glyphs per second
  pub rows: f32,   // decoding row sweeps per minute
  pub bursts: f32, // downpours per minute
  pub tint: f32,   // permanent green tint
  pub darken: f32, // backdrop darkening behind streams
  pub glow: f32,   // bloom strength
}

impl Default for Params {
  fn default() -> Params {
    Params { rain: 0.8, glyphs: 1.0, rows: 2.0, bursts: 1.0, tint: 0.0, darken: 0.6, glow: 0.7 }
  }
}

enum Effect {
  Drop { col: usize, speed: f32, length: i32, y: f32, bright: f32 },
  Flicker { r: usize, c: usize, life: f32, t: f32, bright: f32 },
  Sweep { r: usize, x: f32, speed: f32, hold: f32, fade: f32, after: f32 },
}

pub struct State {
  pub rows: usize,
  pub cols: usize,
  ng: usize,
  fps: f32,
  pub glyph: Vec<u16>,
  pub inten: Vec<f32>,
  pub head: Vec<f32>,
  effects: Vec<Effect>,
  burst_left: f32,
  tint_t: Option<f32>,
  rng: Rng,
}

impl State {
  pub fn new(rows: usize, cols: usize, ng: usize, fps: f32, mut rng: Rng) -> State {
    let glyph = (0..rows * cols).map(|_| rng.below(ng) as u16).collect();
    State {
      rows,
      cols,
      ng,
      fps,
      glyph,
      inten: vec![0.0; rows * cols],
      head: vec![0.0; rows * cols],
      effects: Vec::new(),
      burst_left: 0.0,
      tint_t: None,
      rng,
    }
  }

  fn new_glyph(&mut self, r: usize, c: usize) {
    self.glyph[r * self.cols + c] = self.rng.below(self.ng) as u16;
  }

  fn new_drop(&mut self, fast: bool) -> Effect {
    let rng = &mut self.rng;
    Effect::Drop {
      col: rng.below(self.cols),
      speed: rng.uniform(9.0, 26.0) * if fast { 1.4 } else { 1.0 } / self.fps,
      length: rng.range(6, 7.max(self.rows * 3 / 4)) as i32,
      y: -rng.uniform(0.0, 3.0),
      bright: rng.uniform(0.65, 1.0),
    }
  }

  /// A fast stream falling down column col (the clones fall apart into these).
  pub fn add_fast_drop(&mut self, col: usize) {
    let mut d = self.new_drop(true);
    if let Effect::Drop { col: c, .. } = &mut d {
      *c = col.min(self.cols - 1);
    }
    self.effects.push(d);
  }

  pub fn trigger_burst(&mut self) {
    self.burst_left = 3.0;
    self.tint_t = Some(0.0);
  }

  /// Everything falling or glowing gone at once.
  pub fn clear(&mut self) {
    self.effects.clear();
    self.burst_left = 0.0;
    self.tint_t = None;
  }

  /// One frame of rain; returns the tint. With ambient off nothing new starts by itself,
  /// what is falling finishes, and a downpour asked for still comes.
  pub fn advance(&mut self, p: &Params, ambient: bool) -> f32 {
    let dt = 1.0 / self.fps;
    self.inten.fill(0.0);
    self.head.fill(0.0);
    if ambient && self.rng.f32() < p.bursts / 60.0 * dt {
      self.trigger_burst();
    }
    let mut rain_rate = if ambient { p.rain } else { 0.0 };
    if self.burst_left > 0.0 {
      rain_rate += self.cols as f32 * 0.3;
      self.burst_left -= dt;
    }
    for _ in 0..self.rng.poisson(rain_rate * dt) {
      let d = self.new_drop(self.burst_left > 0.0);
      self.effects.push(d);
    }
    if ambient {
      for _ in 0..self.rng.poisson(p.glyphs * dt) {
        let rng = &mut self.rng;
        let f = Effect::Flicker {
          r: rng.below(self.rows),
          c: rng.below(self.cols),
          life: rng.uniform(0.4, 1.3) * self.fps,
          t: 0.0,
          bright: rng.uniform(0.6, 1.0),
        };
        self.effects.push(f);
      }
      if self.rng.f32() < p.rows / 60.0 * dt {
        let rng = &mut self.rng;
        let s = Effect::Sweep {
          r: rng.range(1, 2.max(self.rows - 1)),
          x: 0.0,
          speed: rng.uniform(45.0, 90.0) / self.fps,
          hold: 0.4 * self.fps,
          fade: 0.7 * self.fps,
          after: 0.0,
        };
        self.effects.push(s);
      }
    }
    let mut effects = std::mem::take(&mut self.effects);
    effects.retain_mut(|e| self.step(e));
    self.effects = effects;

    // trailing glyphs occasionally change, like in the film
    for _ in 0..(self.rows as f32 * self.cols as f32 * 0.004) as usize + 1 {
      let (r, c) = (self.rng.below(self.rows), self.rng.below(self.cols));
      self.new_glyph(r, c);
    }

    let mut tint = if ambient { p.tint } else { 0.0 };
    if let Some(t) = self.tint_t {
      let (t, dur) = (t + dt, 4.5);
      if t >= dur {
        self.tint_t = None;
      } else {
        tint = tint.max(0.55 * (std::f32::consts::PI * t / dur).sin());
        self.tint_t = Some(t);
      }
    }
    tint
  }

  fn lift(v: &mut f32, to: f32) {
    if to > *v {
      *v = to;
    }
  }

  fn step(&mut self, e: &mut Effect) -> bool {
    let (rows, cols) = (self.rows as i32, self.cols);
    match e {
      Effect::Drop { col, speed, length, y, bright } => {
        *y += *speed;
        let hy = y.trunc() as i32; // Python's int(): towards zero
        if hy - *length >= rows {
          return false;
        }
        for k in 0..*length {
          let r = hy - k;
          if (0..rows).contains(&r) {
            let v = *bright * (1.0 - k as f32 / *length as f32).powf(1.6);
            Self::lift(&mut self.inten[r as usize * cols + *col], v);
          }
        }
        if (0..rows).contains(&hy) {
          Self::lift(&mut self.head[hy as usize * cols + *col], *bright);
          self.new_glyph(hy as usize, *col);
        }
        true
      }
      Effect::Flicker { r, c, life, t, bright } => {
        *t += 1.0;
        if *t >= *life {
          return false;
        }
        let v = *bright * (1.0 - *t / *life);
        let i = *r * cols + *c;
        Self::lift(&mut self.inten[i], v);
        if *t <= 2.0 {
          Self::lift(&mut self.head[i], v);
        }
        if self.rng.f32() < 0.25 {
          self.new_glyph(*r, *c);
        }
        true
      }
      Effect::Sweep { r, x, speed, hold, fade, after } => {
        let level = if *x < cols as f32 {
          *x += *speed;
          1.0
        } else {
          *after += 1.0;
          if *after > *hold + *fade {
            return false;
          }
          1.0 - (*after - *hold).max(0.0) / *fade
        };
        let hx = x.trunc() as usize;
        for c in 0..cols.min(hx + 1) {
          let v = (0.45 + 0.55 * (-((hx - c) as f32) / 4.0).exp()) * level;
          Self::lift(&mut self.inten[*r * cols + c], v);
        }
        if hx < cols {
          self.head[*r * cols + hx] = 1.0;
          for c in hx.saturating_sub(6)..=hx {
            self.new_glyph(*r, c); // decoding shimmer
          }
        }
        true
      }
    }
  }
}

fn find_font() -> Option<(PathBuf, u32)> {
  for family in ["Noto Sans Mono CJK JP", "Noto Sans CJK JP", "Droid Sans Japanese"] {
    let out = Command::new("fc-match").args(["-f", "%{family}|%{file}|%{index}", family]).output().ok()?;
    let out = String::from_utf8_lossy(&out.stdout);
    let mut it = out.split('|');
    let (fam, file, index) = (it.next()?, it.next()?, it.next()?.parse().unwrap_or(0));
    if fam.contains(family.split(' ').next()?) && std::path::Path::new(file).is_file() {
      return Some((file.into(), index));
    }
  }
  None
}

/// Half-width katakana (mirrored, like in the film), then digits and symbols.
fn glyph_chars() -> Vec<(char, bool)> {
  let kana = (0xFF66..0xFF9E).filter_map(char::from_u32).map(|c| (c, true));
  kana.chain("0123456789Z:.\"=*+-<>|".chars().map(|c| (c, false))).collect()
}

/// Draws the rain onto a frame: only the strips of grid columns with something lit.
pub struct Renderer {
  pub cw: usize,
  pub ch: usize,
  pub cols: usize,
  pub rows: usize,
  w: usize,
  gw: usize,
  gh: usize,
  pub ox: usize,
  pub oy: usize,
  pub n_glyphs: usize,
  atlas: Vec<u8>, // n_glyphs x ch x cw coverage
  darken: f32,
  glow: f32,
  a: Vec<u8>, // glyph alpha over the grid
  qw: usize,
  qh: usize,
  q: Vec<u8>, // a at quarter size, blurred: the glow
  sums: Vec<u32>,
  scratch: crate::img::Scratch,
  cellv: Vec<f32>, // one grid row's cell intensities, interpolated between two cell rows
  qv: Vec<f32>,    // the same for the glow
  // per grid x / y: the cells and the quarter-size pixels to interpolate between
  cx: crate::img::Lerp,
  cy: crate::img::Lerp,
  qx: crate::img::Lerp,
  qy: crate::img::Lerp,
}

impl Renderer {
  pub fn new(w: usize, h: usize, font_size: usize, p: &Params) -> anyhow::Result<Renderer> {
    let cw = 6.max((font_size as f32 * 0.72).round() as usize);
    let ch = 8.max((font_size as f32 * 1.12).round() as usize);
    let (cols, rows) = (w / cw, h / ch);
    let (gw, gh) = (cols * cw, rows * ch);
    let mut atlas = Vec::new();
    let mut n = 0;
    match find_font() {
      Some((path, index)) => {
        let data = std::fs::read(&path)?;
        let mut font = FontRef::try_from_slice_and_index(&data, index)?;
        font.set_variation(b"wght", 500.0); // Medium, as the Python filter asks for
        let em = font_size as f32 * font.height_unscaled() / font.units_per_em().unwrap_or(1000.0);
        for (c, mirror) in glyph_chars() {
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
          n += 1;
        }
      }
      None => anyhow::bail!("no CJK font for the rain (fc-match 'Noto Sans Mono CJK JP')"),
    }
    let (qw, qh) = (gw.div_ceil(4), gh.div_ceil(4));
    Ok(Renderer {
      cw,
      ch,
      cols,
      rows,
      w,
      gw,
      gh,
      ox: (w - gw) / 2,
      oy: (h - gh) / 2,
      n_glyphs: n,
      atlas,
      darken: p.darken,
      glow: p.glow,
      a: vec![0; gw * gh],
      qw,
      qh,
      q: vec![0; qw * qh],
      sums: Vec::new(),
      scratch: crate::img::Scratch::default(),
      cellv: vec![0.0; cols],
      qv: vec![0.0; qw],
      cx: crate::img::Lerp::new(cols, gw),
      cy: crate::img::Lerp::new(rows, gh),
      qx: crate::img::Lerp::new(qw, gw),
      qy: crate::img::Lerp::new(qh, gh),
    })
  }

  /// Paints the rain onto rgb (the whole frame) in place.
  pub fn overlay(&mut self, rgb: &mut [u8], st: &State) {
    let (rows, cols, cw, ch, gw) = (st.rows, st.cols, self.cw, self.ch, self.gw);
    let act: Vec<bool> = (0..cols).map(|c| (0..rows).any(|r| st.inten[r * cols + c] >= 0.004)).collect();
    if !act.contains(&true) {
      return;
    }
    // runs of active columns, widened by one column for the backdrop and the glow spill
    let wide: Vec<bool> = (0..cols).map(|c| act[c] || (c + 1 < cols && act[c + 1]) || (c > 0 && act[c - 1])).collect();
    let mut runs = Vec::new();
    let mut c = 0;
    while c < cols {
      if wide[c] {
        let c0 = c;
        while c < cols && wide[c] {
          c += 1;
        }
        runs.push((c0, c));
      } else {
        c += 1;
      }
    }

    // the glyphs, each at its cell's intensity
    self.a.fill(0);
    for r in 0..rows {
      for &(c0, c1) in &runs {
        for c in c0..c1 {
          let lv = st.inten[r * cols + c].min(1.0);
          if lv < 0.5 / 31.0 {
            continue;
          }
          let q = (lv * 256.0) as u32;
          let g = st.glyph[r * cols + c];
          for py in 0..ch {
            let src = &self.atlas[(g as usize * ch + py) * cw..][..cw];
            let dst = &mut self.a[(r * ch + py) * gw + c * cw..][..cw];
            for (d, &s) in dst.iter_mut().zip(src) {
              *d = ((u32::from(s) * q) >> 8) as u8;
            }
          }
        }
      }
    }
    // cheap bloom: quarter size, blurred, upscaled on the fly below
    let glow_on = self.glow > 0.0;
    if glow_on {
      crate::img::reduce::<1>(&self.a, gw, self.gh, 4, &mut self.q, &mut self.sums);
      crate::img::gaussian_blur::<1>(&mut self.q, self.qw, self.qh, 2.0, &mut self.scratch);
    }

    let (w, ox, oy, qw) = (self.w, self.ox, self.oy, self.qw);
    for gy in 0..self.gh {
      // this grid row's cell intensities and glow, interpolated vertically once ...
      let (r0, r1, fy) = (self.cy.i0[gy] * cols, self.cy.i1[gy] * cols, self.cy.f[gy]);
      for (c, v) in self.cellv.iter_mut().enumerate() {
        let (p, q) = (st.inten[r0 + c], st.inten[r1 + c]);
        *v = p + (q - p) * fy;
      }
      if glow_on {
        let (q0, q1, fy) = (self.qy.i0[gy] * qw, self.qy.i1[gy] * qw, self.qy.f[gy]);
        for (x, v) in self.qv.iter_mut().enumerate() {
          let (p, q) = (f32::from(self.q[q0 + x]), f32::from(self.q[q1 + x]));
          *v = (p + (q - p) * fy) * self.glow;
        }
      }
      // ... then horizontally per pixel of the active strips
      let row = &mut rgb[((oy + gy) * w + ox) * 3..((oy + gy) * w + ox + gw) * 3];
      let arow = &self.a[gy * gw..(gy + 1) * gw];
      for &(c0, c1) in &runs {
        for gx in c0 * cw..c1 * cw {
          // soft dark backdrop behind the streams
          let (p, q) = (self.cellv[self.cx.i0[gx]], self.cellv[self.cx.i1[gx]]);
          let d = (1.0 - (p + (q - p) * self.cx.f[gx]) * self.darken).max(0.0);
          let mut a = f32::from(arow[gx]);
          if glow_on {
            let (p, q) = (self.qv[self.qx.i0[gx]], self.qv[self.qx.i1[gx]]);
            let g = (p + (q - p) * self.qx.f[gx]).min(255.0);
            a = 255.0 - (255.0 - a) * (255.0 - g) * (1.0 / 255.0); // screen
          }
          let a = a * (1.0 / 255.0);
          let px = &mut row[gx * 3..gx * 3 + 3];
          for k in 0..3 {
            let v = f32::from(px[k]) * d;
            px[k] = (v + (GREEN[k] - v) * a + 0.5) as u8;
          }
        }
      }
    }

    // the bright heads of the streams, at full glyph strength
    for r in 0..rows {
      for c in 0..cols {
        if st.head[r * cols + c] <= 0.0 {
          continue;
        }
        let g = &self.atlas[st.glyph[r * cols + c] as usize * cw * ch..][..cw * ch];
        for py in 0..ch {
          let row = &mut rgb[((oy + r * ch + py) * w + ox + c * cw) * 3..];
          for px in 0..cw {
            let a = f32::from(g[py * cw + px]) / 255.0;
            if a > 0.0 {
              for k in 0..3 {
                let v = f32::from(row[px * 3 + k]);
                row[px * 3 + k] = (v + (HEAD[k] - v) * a + 0.5) as u8;
              }
            }
          }
        }
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Every glyph has ink, inside its cell; MATRIX_CAM_ATLAS=file.pgm also writes the atlas
  /// out as one row of cells, to look at.
  #[test]
  fn atlas() {
    let r = Renderer::new(1280, 720, 18, &Params::default()).expect("renderer");
    assert_eq!((r.cw, r.ch, r.cols, r.rows), (13, 20, 98, 36));
    let n = r.cw * r.ch;
    for g in 0..r.n_glyphs {
      let ink = r.atlas[g * n..(g + 1) * n].iter().filter(|&&v| v > 128).count();
      assert!(ink >= 3, "glyph {g} has no ink ({ink} px)"); // the full stop has ~7
    }
    if let Ok(path) = std::env::var("MATRIX_CAM_ATLAS") {
      let (w, h) = (r.cw * r.n_glyphs, r.ch);
      let mut out = format!("P5 {w} {h} 255\n").into_bytes();
      for y in 0..h {
        for g in 0..r.n_glyphs {
          out.extend_from_slice(&r.atlas[g * n + y * r.cw..g * n + (y + 1) * r.cw]);
        }
      }
      std::fs::write(path, out).unwrap();
    }
  }
}
