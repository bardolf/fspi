//! Text for the effects, as PIL's ImageFont/ImageDraw.text draw it: fonts found through
//! fontconfig by "Family:style" patterns (the first one really installed, like the Python
//! load_font), PIL's metrics (size = the em in pixels, (x, y) = left end of the ascender
//! line, getlength = the advance with kerning, getbbox = the ink box from that origin),
//! glyph coverage blended onto the picture, and stroke_width (the coverage dilated by a
//! disc). Rendering is a few ms for a large line: effects that draw the same text every
//! frame render it once with `Font::mask` and paste the masks.

use std::path::PathBuf;
use std::sync::Arc;
use std::process::Command;

use ab_glyph::{Font as _, FontVec, PxScale, ScaleFont, VariableFont, point};

use crate::canvas::{Gray, Image};

pub struct Font {
  font: Arc<FontVec>,
  /// the em size in pixels, PIL's truetype(size)
  pub size: f32,
  scale: PxScale,
}

/// The font file of the first fontconfig pattern (family:style) that is really installed
/// (fc-match always answers with something; a different family means it is not).
pub fn fc_file(patterns: &[&str]) -> Option<(PathBuf, f32)> {
  for pat in patterns {
    let Ok(out) = Command::new("fc-match").args(["-f", "%{family}|%{file}", pat]).output() else { continue };
    let s = String::from_utf8_lossy(&out.stdout).into_owned();
    let Some((fam, path)) = s.split_once('|') else { continue };
    let want = pat.split(':').next().unwrap_or("");
    if fam.split(',').any(|f| f == want) || fam.contains(want) {
      let p = PathBuf::from(path);
      if p.is_file() {
        return Some((p, weight_of(pat)));
      }
    }
  }
  None
}

/// The weight a pattern's style asks for, for variable fonts (static files ignore it).
fn weight_of(pat: &str) -> f32 {
  match pat.split(':').nth(1).unwrap_or("") {
    "thin" => 100.0,
    "light" => 300.0,
    "medium" => 500.0,
    "semibold" => 600.0,
    "bold" => 700.0,
    "extrabold" => 800.0,
    "black" | "heavy" => 900.0,
    _ => 400.0,
  }
}

impl Font {
  /// load_font(size, *patterns), falling back to DejaVu Sans and then any sans-serif font.
  pub fn load(size: f32, patterns: &[&str]) -> Font {
    let found = fc_file(patterns).or_else(|| fc_file(&["DejaVu Sans"])).or_else(|| {
      let out = Command::new("fc-match").args(["-f", "%{file}", "sans-serif"]).output().ok()?;
      Some((PathBuf::from(String::from_utf8_lossy(&out.stdout).into_owned()), 400.0))
    });
    let (path, weight) = found.expect("no font at all (fontconfig)");
    let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut font = FontVec::try_from_vec(data).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    font.set_variation(b"wght", weight);
    Font::from_font(Arc::new(font), size)
  }

  fn from_font(font: Arc<FontVec>, size: f32) -> Font {
    // ab_glyph scales so that ascent - descent = the px scale; PIL so that the em = size
    let em = size * font.height_unscaled() / font.units_per_em().unwrap_or(1000.0);
    Font { font, size, scale: PxScale::from(em) }
  }

  /// The same face at another size (no new file read).
  pub fn sized(&self, size: f32) -> Font {
    Font::from_font(self.font.clone(), size)
  }

  /// Rounded up to a whole pixel, as FreeType gives it to PIL (the baseline of d.text).
  pub fn ascent(&self) -> f32 {
    self.font.as_scaled(self.scale).ascent().ceil()
  }

  /// Below the baseline, positive.
  pub fn descent(&self) -> f32 {
    -self.font.as_scaled(self.scale).descent()
  }

  /// font.getlength(text): the advance width, with kerning.
  pub fn length(&self, text: &str) -> f32 {
    let f = self.font.as_scaled(self.scale);
    let mut x = 0.0;
    let mut prev = None;
    for ch in text.chars() {
      let g = f.glyph_id(ch);
      if let Some(p) = prev {
        x += f.kern(p, g);
      }
      x += f.h_advance(g);
      prev = Some(g);
    }
    x
  }

  /// font.getbbox(text), as PIL gives it: from the origin d.text takes (left end of the
  /// ascender line), top and bottom of the ink, left min(0, ink), right max(advance, ink).
  pub fn bbox(&self, text: &str) -> [f32; 4] {
    let ink = self.ink_bbox(text);
    let adv = self.length(text);
    if ink == [0.0; 4] {
      return [0.0, 0.0, adv, 0.0];
    }
    [ink[0].min(0.0), ink[1], ink[2].max(adv), ink[3]]
  }

  /// The box of the ink alone (left, top, right, bottom) from the d.text origin; an empty
  /// text gives (0, 0, 0, 0).
  pub fn ink_bbox(&self, text: &str) -> [f32; 4] {
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    self.glyphs(text, |g| {
      let r = g.px_bounds();
      b = [b[0].min(r.min.x), b[1].min(r.min.y), b[2].max(r.max.x), b[3].max(r.max.y)];
    });
    if b[0] == f32::MAX { [0.0; 4] } else { b }
  }

  /// Each outlined glyph of the line laid out from the origin (ascender line at y = 0).
  fn glyphs(&self, text: &str, mut f: impl FnMut(&ab_glyph::OutlinedGlyph)) {
    let sf = self.font.as_scaled(self.scale);
    let (mut x, mut prev) = (0.0, None);
    let base = sf.ascent().ceil(); // FreeType's, which PIL uses: a whole pixel
    for ch in text.chars() {
      let id = sf.glyph_id(ch);
      if let Some(p) = prev {
        x += sf.kern(p, id);
      }
      if let Some(o) = self.font.outline_glyph(id.with_scale_and_position(self.scale, point(x, base))) {
        f(&o);
      }
      x += sf.h_advance(id);
      prev = Some(id);
    }
  }

  /// PIL's line spacing for multiline text: the bottom of "A" plus 4 px (and the stroke).
  pub fn line_spacing(&self, stroke: usize) -> f32 {
    self.ink_bbox("A")[3] + stroke as f32 + 4.0
  }

  /// The text's coverage (and with stroke > 0 the stroke's) as masks, with where their top
  /// left lies from the d.text origin. Lines split at '\n' as PIL's multiline_text, left
  /// aligned.
  pub fn mask(&self, text: &str, stroke: usize) -> TextMask {
    let lines: Vec<&str> = text.split('\n').collect();
    let dy = self.line_spacing(stroke);
    let mut bb = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for (i, l) in lines.iter().enumerate() {
      let b = self.ink_bbox(l);
      if b != [0.0; 4] {
        let y = i as f32 * dy;
        bb = [bb[0].min(b[0]), bb[1].min(b[1] + y), bb[2].max(b[2]), bb[3].max(b[3] + y)];
      }
    }
    if bb[0] == f32::MAX {
      return TextMask { fill: Gray::new(0, 0), stroke: None, x0: 0, y0: 0 };
    }
    let pad = stroke as i32 + 1;
    let (x0, y0) = (bb[0].floor() as i32 - pad, bb[1].floor() as i32 - pad);
    let (w, h) = ((bb[2].ceil() as i32 + pad - x0) as usize, (bb[3].ceil() as i32 + pad - y0) as usize);
    let mut fill = Gray::new(w, h);
    for (i, l) in lines.iter().enumerate() {
      let y = i as f32 * dy;
      self.glyphs(l, |g| {
        let r = g.px_bounds();
        let (gx, gy) = (r.min.x as i32 - x0, (r.min.y + y) as i32 - y0);
        g.draw(|x, yy, v| {
          let (px, py) = (gx + x as i32, gy + yy as i32);
          if px >= 0 && py >= 0 && (px as usize) < w && (py as usize) < h {
            let i = py as usize * w + px as usize;
            let v = (v * 255.0 + 0.5).min(255.0) as u8;
            fill.px[i] = fill.px[i].max(v);
          }
        });
      });
    }
    let stroke = (stroke > 0).then(|| dilate_disc(&fill, stroke));
    TextMask { fill, stroke, x0, y0 }
  }
}

/// A rendered text: the glyph coverage, maybe the stroke around it, and the offset of the
/// masks' top left from the d.text origin.
pub struct TextMask {
  pub fill: Gray,
  pub stroke: Option<Gray>,
  pub x0: i32,
  pub y0: i32,
}

impl TextMask {
  /// Draws it with its origin at (x, y): the stroke colour first, then the fill colour.
  pub fn draw<const CH: usize>(&self, img: &mut Image<CH>, x: f32, y: f32, fill: [u8; CH], stroke: [u8; CH]) {
    let (ox, oy) = (x.round() as i32 + self.x0, y.round() as i32 + self.y0);
    if let Some(s) = &self.stroke {
      img.paste_color(stroke, ox, oy, s);
    }
    img.paste_color(fill, ox, oy, &self.fill);
  }

  /// Width and height of the masks.
  pub fn size(&self) -> (usize, usize) {
    (self.fill.w, self.fill.h)
  }
}

/// d.text((x, y), text, font=font, fill=c).
pub fn text<const CH: usize>(img: &mut Image<CH>, x: f32, y: f32, s: &str, font: &Font, c: [u8; CH]) {
  font.mask(s, 0).draw(img, x, y, c, c);
}

/// d.text((x, y), text, font=font, fill=c, stroke_width=sw, stroke_fill=sc).
pub fn text_stroked<const CH: usize>(img: &mut Image<CH>, x: f32, y: f32, s: &str, font: &Font, c: [u8; CH], sw: usize, sc: [u8; CH]) {
  font.mask(s, sw).draw(img, x, y, c, sc);
}

/// The coverage spread by a disc of radius r (max over the disc): FreeType's stroker as
/// PIL uses it, close enough. Rows with the same half-width share a horizontal running max.
pub fn dilate_disc(m: &Gray, r: usize) -> Gray {
  let (w, h) = (m.w, m.h);
  let ri = r as i32;
  let half: Vec<usize> = (-ri..=ri).map(|dy| (((r * r) as f32 - (dy * dy) as f32).max(0.0).sqrt()) as usize).collect();
  let mut widths: Vec<usize> = half.clone();
  widths.sort_unstable();
  widths.dedup();
  // per width: each row's horizontal max over [x - hw, x + hw]
  let mut hmax: Vec<Vec<u8>> = Vec::with_capacity(widths.len());
  for &hw in &widths {
    let mut o = vec![0u8; w * h];
    for y in 0..h {
      let row = &m.px[y * w..(y + 1) * w];
      for x in 0..w {
        let (a, b) = (x.saturating_sub(hw), (x + hw).min(w - 1));
        o[y * w + x] = row[a..=b].iter().copied().max().unwrap_or(0);
      }
    }
    hmax.push(o);
  }
  let mut out = Gray::new(w, h);
  for y in 0..h as i32 {
    for (k, dy) in (-ri..=ri).enumerate() {
      let yy = y + dy;
      if yy < 0 || yy >= h as i32 {
        continue;
      }
      let src = &hmax[widths.binary_search(&half[k]).unwrap()][yy as usize * w..(yy as usize + 1) * w];
      for (o, &v) in out.px[y as usize * w..(y as usize + 1) * w].iter_mut().zip(src) {
        *o = (*o).max(v);
      }
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::canvas::Rgb;

  #[test]
  fn metrics_like_pil() {
    let f = Font::load(40.0, &["DejaVu Sans:bold"]);
    let l = f.length("Hello");
    assert!(l > 80.0 && l < 160.0, "{l}");
    let b = f.bbox("Hello");
    assert!(b[1] > 0.0 && b[3] > b[1], "{b:?}");
    let mut img = Rgb::new(200, 60);
    text_stroked(&mut img, 5.0, 5.0, "Ahoj", &f, [255, 255, 255], 3, [0, 0, 255]);
    assert!(img.px.chunks(3).any(|p| p == [255, 255, 255]));
    assert!(img.px.chunks(3).any(|p| p == [0, 0, 255]));
  }
}
