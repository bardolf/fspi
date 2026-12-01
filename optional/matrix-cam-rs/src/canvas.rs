//! Owned pictures for the effects: `Image<CH>` with CH = 1 (Gray, masks and PIL's "L"),
//! 3 (Rgb) or 4 (Rgba), packed u8, and the PIL operations the Python filter's effects use
//! (point, blend, composite, the ImageChops maths, paste, crop, resize, reduce, blur,
//! MaxFilter, offset, getbbox, perspective and affine transforms). The names follow PIL,
//! so a ported effect reads like its Python original; everything works in place where
//! PIL would return a new picture and the old one is not needed.

use crate::img::{Scratch, gaussian_blur};

#[derive(Clone, Debug, Default)]
pub struct Image<const CH: usize> {
  pub w: usize,
  pub h: usize,
  pub px: Vec<u8>,
}

pub type Gray = Image<1>;
pub type Rgb = Image<3>;
pub type Rgba = Image<4>;

/// A point() table, one 256-entry table per channel.
pub type Lut<const CH: usize> = [[u8; 256]; CH];

/// PIL resampling filters (Nearest, Box, Bilinear, Bicubic, Lanczos), with PIL's
/// antialiasing when scaling down (the filter is stretched by the scale factor).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filter {
  Nearest,
  Box,
  Bilinear,
  Bicubic,
  Lanczos,
}

/// One channel's table: v -> f(v), clamped and rounded.
pub fn lut1(f: impl Fn(f32) -> f32) -> [u8; 256] {
  let mut t = [0u8; 256];
  for (v, o) in t.iter_mut().enumerate() {
    *o = (f(v as f32) + 0.5).clamp(0.0, 255.0) as u8;
  }
  t
}

/// The same table for every channel.
pub fn lut<const CH: usize>(f: impl Fn(f32) -> f32) -> Lut<CH> {
  [lut1(f); CH]
}

/// Each channel times its factor (int(v * k) like the Python scale_lut, clipped).
pub fn scale_lut<const CH: usize>(k: [f32; CH]) -> Lut<CH> {
  let mut t = [[0u8; 256]; CH];
  for c in 0..CH {
    for v in 0..256 {
      t[c][v] = (v as f32 * k[c]).clamp(0.0, 255.0) as u8;
    }
  }
  t
}

/// a * b / 255, rounded: PIL's MULDIV255, the arithmetic of paste, composite and the
/// premultiplied alpha.
#[inline(always)]
pub fn mul255(a: u32, b: u32) -> u32 {
  let t = a * b + 128;
  (t + (t >> 8)) >> 8
}

/// x / 255 truncated (as C's integer division in PIL's ImageChops), for x up to 255 * 255.
#[inline(always)]
fn div255_floor(x: u32) -> u8 {
  ((x + 1 + (x >> 8)) >> 8) as u8
}

/// x / 255, rounded, for x up to 255 * 255 (PIL's MULDIV255 trick; from 65153 on it
/// wraps to 0).
#[inline(always)]
fn div255(x: u32) -> u8 {
  let t = x + 128;
  ((t + (t >> 8)) >> 8) as u8
}

impl<const CH: usize> Image<CH> {
  pub fn new(w: usize, h: usize) -> Self {
    Image { w, h, px: vec![0; w * h * CH] }
  }

  pub fn filled(w: usize, h: usize, c: [u8; CH]) -> Self {
    let mut im = Self::new(w, h);
    im.fill(c);
    im
  }

  pub fn from_vec(w: usize, h: usize, px: Vec<u8>) -> Self {
    assert_eq!(px.len(), w * h * CH, "{w}x{h}x{CH}");
    Image { w, h, px }
  }

  pub fn size(&self) -> (usize, usize) {
    (self.w, self.h)
  }

  #[inline]
  pub fn get(&self, x: usize, y: usize) -> [u8; CH] {
    let i = (y * self.w + x) * CH;
    self.px[i..i + CH].try_into().unwrap()
  }

  #[inline]
  pub fn set(&mut self, x: usize, y: usize, c: [u8; CH]) {
    let i = (y * self.w + x) * CH;
    self.px[i..i + CH].copy_from_slice(&c);
  }

  pub fn fill(&mut self, c: [u8; CH]) {
    if CH == 1 || c.iter().all(|&v| v == c[0]) {
      self.px.fill(c[0]);
    } else {
      for p in self.px.chunks_exact_mut(CH) {
        p.copy_from_slice(&c);
      }
    }
  }

  /// Fills a rectangle [x0, x1) x [y0, y1) (clipped).
  pub fn fill_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; CH]) {
    let (x0, x1) = (x0.clamp(0, self.w as i32) as usize, x1.clamp(0, self.w as i32) as usize);
    let (y0, y1) = (y0.clamp(0, self.h as i32) as usize, y1.clamp(0, self.h as i32) as usize);
    if x0 >= x1 {
      return;
    }
    for y in y0..y1 {
      for p in self.px[(y * self.w + x0) * CH..(y * self.w + x1) * CH].chunks_exact_mut(CH) {
        p.copy_from_slice(&c);
      }
    }
  }

  /// img.point(table), in place.
  pub fn point(&mut self, t: &Lut<CH>) {
    if CH == 1 {
      for v in &mut self.px {
        *v = t[0][*v as usize];
      }
    } else {
      for p in self.px.chunks_exact_mut(CH) {
        for c in 0..CH {
          p[c] = t[c][p[c] as usize];
        }
      }
    }
  }

  /// img.point() with the same table for all channels.
  pub fn point1(&mut self, t: &[u8; 256]) {
    for v in &mut self.px {
      *v = t[*v as usize];
    }
  }

  /// Every value times k (int(v * k), clipped): the usual "dim it" point().
  pub fn scale(&mut self, k: f32) {
    if k == 1.0 {
      return;
    }
    let t = lut1(|v| (v * k).floor());
    self.point1(&t);
  }

  /// Image.blend(self, other, t): self*(1-t) + other*t, in place (t in 0..1).
  pub fn blend(&mut self, other: &Self, t: f32) {
    assert_eq!(self.size(), other.size());
    let k = (t.clamp(0.0, 1.0) * 256.0).round() as u32;
    for (a, &b) in self.px.iter_mut().zip(&other.px) {
      *a = ((u32::from(*a) * (256 - k) + u32::from(b) * k + 128) >> 8) as u8;
    }
  }

  /// Image.blend(self, Image.new(colour), t).
  pub fn blend_color(&mut self, c: [u8; CH], t: f32) {
    for p in self.px.chunks_exact_mut(CH) {
      for k in 0..CH {
        let (fa, fb) = (f32::from(p[k]), f32::from(c[k]));
        p[k] = (fa + (fb - fa) * t + 0.5).clamp(0.0, 255.0) as u8;
      }
    }
  }

  /// self = Image.composite(fg, self, mask): fg where the mask is 255, self where it is 0.
  pub fn composite(&mut self, fg: &Self, mask: &Gray) {
    assert_eq!(self.size(), fg.size());
    assert_eq!(self.size(), mask.size());
    // branch-free, a row at a time, so that it vectorises
    let w = self.w;
    for ((brow, frow), mrow) in self.px.chunks_exact_mut(w * CH).zip(fg.px.chunks_exact(w * CH)).zip(mask.px.chunks_exact(w)) {
      for ((b, f), &m) in brow.chunks_exact_mut(CH).zip(frow.chunks_exact(CH)).zip(mrow) {
        let (m, im) = (u32::from(m), 255 - u32::from(m));
        for c in 0..CH {
          b[c] = div255(u32::from(f[c]) * m + u32::from(b[c]) * im);
        }
      }
    }
  }

  fn zip_with(&mut self, o: &Self, f: impl Fn(u8, u8) -> u8) {
    assert_eq!(self.size(), o.size(), "sizes differ");
    for (a, &b) in self.px.iter_mut().zip(&o.px) {
      *a = f(*a, b);
    }
  }

  /// ImageChops.add (saturating, scale 1).
  pub fn add(&mut self, o: &Self) {
    self.zip_with(o, |a, b| a.saturating_add(b));
  }

  /// ImageChops.subtract (saturating at 0).
  pub fn subtract(&mut self, o: &Self) {
    self.zip_with(o, |a, b| a.saturating_sub(b));
  }

  /// ImageChops.multiply: a*b/255, truncated like PIL's.
  pub fn multiply(&mut self, o: &Self) {
    self.zip_with(o, |a, b| div255_floor(u32::from(a) * u32::from(b)));
  }

  /// ImageChops.screen: 255 - (255-a)(255-b)/255, truncated like PIL's.
  pub fn screen(&mut self, o: &Self) {
    self.zip_with(o, |a, b| 255 - div255_floor(u32::from(255 - a) * u32::from(255 - b)));
  }

  /// ImageChops.lighter: the per-channel maximum.
  pub fn lighter(&mut self, o: &Self) {
    self.zip_with(o, |a, b| a.max(b));
  }

  /// ImageChops.darker: the per-channel minimum.
  pub fn darker(&mut self, o: &Self) {
    self.zip_with(o, |a, b| a.min(b));
  }

  /// The overlapping region of src placed at (x, y) on self: (dst x, dst y, src x, src y, w, h).
  fn clip(&self, sw: usize, sh: usize, x: i32, y: i32) -> Option<(usize, usize, usize, usize, usize, usize)> {
    let (dx0, dy0) = (x.max(0), y.max(0));
    let (dx1, dy1) = ((x + sw as i32).min(self.w as i32), (y + sh as i32).min(self.h as i32));
    if dx0 >= dx1 || dy0 >= dy1 {
      return None;
    }
    Some((dx0 as usize, dy0 as usize, (dx0 - x) as usize, (dy0 - y) as usize, (dx1 - dx0) as usize, (dy1 - dy0) as usize))
  }

  /// img.paste(src, (x, y)), clipped to self.
  pub fn paste(&mut self, src: &Self, x: i32, y: i32) {
    let Some((dx, dy, sx, sy, w, h)) = self.clip(src.w, src.h, x, y) else { return };
    for r in 0..h {
      let d = ((dy + r) * self.w + dx) * CH;
      let s = ((sy + r) * src.w + sx) * CH;
      self.px[d..d + w * CH].copy_from_slice(&src.px[s..s + w * CH]);
    }
  }

  /// img.paste(src, (x, y), mask): mask is src's size.
  pub fn paste_masked(&mut self, src: &Self, x: i32, y: i32, mask: &Gray) {
    assert_eq!(src.size(), mask.size());
    let Some((dx, dy, sx, sy, w, h)) = self.clip(src.w, src.h, x, y) else { return };
    for r in 0..h {
      for c in 0..w {
        let m = mask.px[(sy + r) * mask.w + sx + c];
        if m == 0 {
          continue;
        }
        let d = ((dy + r) * self.w + dx + c) * CH;
        let s = ((sy + r) * src.w + sx + c) * CH;
        if m == 255 {
          self.px[d..d + CH].copy_from_slice(&src.px[s..s + CH]);
        } else {
          let m = u32::from(m);
          for k in 0..CH {
            self.px[d + k] = (mul255(u32::from(src.px[s + k]), m) + mul255(u32::from(self.px[d + k]), 255 - m)).min(255) as u8;
          }
        }
      }
    }
  }

  /// img.paste(colour, box, mask): the colour through a mask whose top left is at (x, y).
  pub fn paste_color(&mut self, col: [u8; CH], x: i32, y: i32, mask: &Gray) {
    let Some((dx, dy, sx, sy, w, h)) = self.clip(mask.w, mask.h, x, y) else { return };
    for r in 0..h {
      let mrow = &mask.px[(sy + r) * mask.w + sx..(sy + r) * mask.w + sx + w];
      let drow = &mut self.px[((dy + r) * self.w + dx) * CH..((dy + r) * self.w + dx + w) * CH];
      for (p, &m) in drow.chunks_exact_mut(CH).zip(mrow) {
        match m {
          0 => {}
          255 => p.copy_from_slice(&col),
          _ => {
            let m = u32::from(m);
            for k in 0..CH {
              p[k] = (mul255(u32::from(col[k]), m) + mul255(u32::from(p[k]), 255 - m)).min(255) as u8;
            }
          }
        }
      }
    }
  }

  /// Adds src placed at (x, y) (ImageChops.add on that region, clipped).
  pub fn add_at(&mut self, src: &Self, x: i32, y: i32) {
    let Some((dx, dy, sx, sy, w, h)) = self.clip(src.w, src.h, x, y) else { return };
    for r in 0..h {
      let d = ((dy + r) * self.w + dx) * CH;
      let s = ((sy + r) * src.w + sx) * CH;
      for (a, &b) in self.px[d..d + w * CH].iter_mut().zip(&src.px[s..s + w * CH]) {
        *a = a.saturating_add(b);
      }
    }
  }

  /// Adds a colour scaled by a mask placed at (x, y): light, the additive paste_color.
  pub fn add_color(&mut self, col: [u8; CH], x: i32, y: i32, mask: &Gray) {
    let Some((dx, dy, sx, sy, w, h)) = self.clip(mask.w, mask.h, x, y) else { return };
    for r in 0..h {
      let mrow = &mask.px[(sy + r) * mask.w + sx..(sy + r) * mask.w + sx + w];
      let drow = &mut self.px[((dy + r) * self.w + dx) * CH..((dy + r) * self.w + dx + w) * CH];
      for (p, &m) in drow.chunks_exact_mut(CH).zip(mrow) {
        if m != 0 {
          for k in 0..CH {
            p[k] = p[k].saturating_add(mul255(u32::from(col[k]), u32::from(m)) as u8);
          }
        }
      }
    }
  }

  /// img.crop((x0, y0, x1, y1)): what lies outside self is black.
  pub fn crop(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
    let (w, h) = ((x1 - x0).max(0) as usize, (y1 - y0).max(0) as usize);
    let mut out = Self::new(w, h);
    out.paste(self, -x0, -y0);
    out
  }

  /// img.reduce(k): block averages, the last blocks partial.
  pub fn reduce(&self, k: usize) -> Self {
    let (w, h) = (self.w.div_ceil(k), self.h.div_ceil(k));
    let mut out = Self::new(w, h);
    crate::img::reduce::<CH>(&self.px, self.w, self.h, k, &mut out.px, &mut Vec::new());
    out
  }

  /// img.filter(GaussianBlur(radius)), in place (PIL's radius is the sigma).
  pub fn blur(&mut self, radius: f32) {
    if radius <= 0.0 || self.w == 0 || self.h == 0 {
      return;
    }
    thread_local! {
      // the blur's buffers, kept between calls (effects blur every frame)
      static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::new(Scratch::default());
    }
    SCRATCH.with_borrow_mut(|sc| gaussian_blur::<CH>(&mut self.px, self.w, self.h, radius, sc));
  }

  /// img.filter(MaxFilter(size)): the maximum over a size x size square (size odd),
  /// separable, rows then columns.
  pub fn max_filter(&mut self, size: usize) {
    let r = size / 2;
    if r == 0 {
      return;
    }
    let (w, h) = (self.w, self.h);
    let mut tmp = self.px.clone();
    for y in 0..h {
      for x in 0..w {
        let (a, b) = (x.saturating_sub(r), (x + r).min(w - 1));
        for c in 0..CH {
          let mut m = 0u8;
          for xx in a..=b {
            m = m.max(self.px[(y * w + xx) * CH + c]);
          }
          tmp[(y * w + x) * CH + c] = m;
        }
      }
    }
    for y in 0..h {
      let (a, b) = (y.saturating_sub(r), (y + r).min(h - 1));
      for x in 0..w {
        for c in 0..CH {
          let mut m = 0u8;
          for yy in a..=b {
            m = m.max(tmp[(yy * w + x) * CH + c]);
          }
          self.px[(y * w + x) * CH + c] = m;
        }
      }
    }
  }

  /// ImageChops.offset(img, dx, dy): shifted with wrap-around.
  pub fn offset(&self, dx: i32, dy: i32) -> Self {
    let (w, h) = (self.w as i32, self.h as i32);
    let mut out = Self::new(self.w, self.h);
    for y in 0..h {
      let sy = (y - dy).rem_euclid(h) as usize;
      for x in 0..w {
        let sx = (x - dx).rem_euclid(w) as usize;
        let (d, s) = ((y as usize * self.w + x as usize) * CH, (sy * self.w + sx) * CH);
        out.px[d..d + CH].copy_from_slice(&self.px[s..s + CH]);
      }
    }
    out
  }

  /// Left/right flip (transpose(FLIP_LEFT_RIGHT)).
  pub fn flip_lr(&mut self) {
    for row in self.px.chunks_exact_mut(self.w * CH) {
      for x in 0..self.w / 2 {
        for c in 0..CH {
          row.swap(x * CH + c, (self.w - 1 - x) * CH + c);
        }
      }
    }
  }

  /// Top/bottom flip (transpose(FLIP_TOP_BOTTOM)).
  pub fn flip_tb(&mut self) {
    let n = self.w * CH;
    for y in 0..self.h / 2 {
      let (a, b) = self.px.split_at_mut((self.h - 1 - y) * n);
      a[y * n..(y + 1) * n].swap_with_slice(&mut b[..n]);
    }
  }

  /// img.getbbox(): (x0, y0, x1, y1) of what is not zero (any channel), or None.
  pub fn bbox(&self) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..self.h {
      let row = &self.px[y * self.w * CH..(y + 1) * self.w * CH];
      let Some(first) = row.iter().position(|&v| v != 0) else { continue };
      let last = row.iter().rposition(|&v| v != 0).unwrap();
      x0 = x0.min(first / CH);
      x1 = x1.max(last / CH + 1);
      y0 = y0.min(y);
      y1 = y + 1;
    }
    (x0 != usize::MAX).then_some((x0, y0, x1, y1))
  }

  /// img.resize((w, h), filter).
  pub fn resize(&self, w: usize, h: usize, f: Filter) -> Self {
    self.resize_box(w, h, f, [0.0, 0.0, self.w as f32, self.h as f32])
  }

  /// img.resize((w, h), filter, box=(x0, y0, x1, y1)): only that region of self (sub-pixel,
  /// may not reach past the edges). RGBA is resized premultiplied, as Pillow does ("RGBa"):
  /// the transparent black around a shape does not darken its edges.
  pub fn resize_box(&self, w: usize, h: usize, f: Filter, b: [f32; 4]) -> Self {
    if (w, h) == self.size() && b == [0.0, 0.0, self.w as f32, self.h as f32] {
      return self.clone(); // as PIL: the same size is a copy (no premultiplied round trip)
    }
    if CH == 4 && f != Filter::Nearest {
      let mut r = self.premultiplied().resize_plain(w, h, f, b);
      r.unpremultiply();
      return r;
    }
    self.resize_plain(w, h, f, b)
  }

  fn resize_plain(&self, w: usize, h: usize, f: Filter, b: [f32; 4]) -> Self {
    let mut out = Self::new(w, h);
    if w == 0 || h == 0 || self.w == 0 || self.h == 0 {
      return out;
    }
    if f == Filter::Nearest {
      let (sx, sy) = ((b[2] - b[0]) / w as f32, (b[3] - b[1]) / h as f32);
      for y in 0..h {
        let yy = ((b[1] + (y as f32 + 0.5) * sy) as usize).min(self.h - 1);
        for x in 0..w {
          let xx = ((b[0] + (x as f32 + 0.5) * sx) as usize).min(self.w - 1);
          let (d, s) = ((y * w + x) * CH, (yy * self.w + xx) * CH);
          out.px[d..d + CH].copy_from_slice(&self.px[s..s + CH]);
        }
      }
      return out;
    }
    let id_x = w == self.w && b[0] == 0.0 && b[2] == self.w as f32;
    let id_y = h == self.h && b[1] == 0.0 && b[3] == self.h as f32;
    if id_x && id_y {
      return self.clone();
    }
    if f == Filter::Bilinear && w as f32 >= b[2] - b[0] && h as f32 >= b[3] - b[1] {
      // an enlargement: PIL's bilinear filter is then a plain two-tap lerp
      self.enlarge(b, &mut out);
      return out;
    }
    let kx = Kernel::new(self.w, w, b[0], b[2], f);
    let ky = Kernel::new(self.h, h, b[1], b[3], f);
    // Both passes, in the cheaper order (a pass that keeps its axis as it is is left
    // out): e.g. 1280x720 down to 1280x2 is mostly vertical, so that goes first.
    let (rows, cols) = ((ky.last + 1 - ky.first) as f32, (kx.last + 1 - kx.first) as f32);
    let (tx, ty) = (kx.avg_taps(), ky.avg_taps());
    let (wf, hf) = (w as f32, h as f32);
    // (the first pass writes its whole intermediate, one tap each when it only converts)
    let cost_h_first = rows * wf * if id_x { 1.0 } else { tx } + if id_y { 0.0 } else { hf * wf * ty };
    let cost_v_first = hf * cols * if id_y { 1.0 } else { ty } + if id_x { 0.0 } else { hf * wf * tx };
    let put = |o: &mut [u8], a: &[f32]| {
      for (o, &a) in o.iter_mut().zip(a) {
        *o = (a + 0.5).clamp(0.0, 255.0) as u8;
      }
    };
    if cost_h_first < cost_v_first {
      // horizontal pass over the source rows the vertical pass needs, then vertical
      let (r0, r1) = (ky.first, ky.last + 1);
      let n = w * CH;
      let mut tmp = vec![0f32; (r1 - r0) * n];
      for y in r0..r1 {
        let src = &self.px[y * self.w * CH..(y + 1) * self.w * CH];
        let dst = &mut tmp[(y - r0) * n..(y - r0 + 1) * n];
        if id_x {
          for (d, &v) in dst.iter_mut().zip(src) {
            *d = f32::from(v);
          }
        } else {
          kx.apply_row::<u8, CH>(src, 0, dst);
        }
      }
      if id_y {
        put(&mut out.px, &tmp);
        return out;
      }
      let mut acc = vec![0f32; n];
      for y in 0..h {
        let (start, ws) = ky.taps(y);
        acc.fill(0.0);
        for (i, &wt) in ws.iter().enumerate() {
          let row = &tmp[(start + i - r0) * n..(start + i - r0 + 1) * n];
          for (a, &v) in acc.iter_mut().zip(row) {
            *a += v * wt;
          }
        }
        put(&mut out.px[y * n..(y + 1) * n], &acc);
      }
    } else {
      // vertical pass over the source columns the horizontal pass needs, then horizontal
      let (c0, c1) = (kx.first, kx.last + 1);
      let m = (c1 - c0) * CH;
      let mut tmp = vec![0f32; h * m];
      for y in 0..h {
        let acc = &mut tmp[y * m..(y + 1) * m];
        if id_y {
          let src = &self.px[(y * self.w + c0) * CH..(y * self.w + c1) * CH];
          for (a, &v) in acc.iter_mut().zip(src) {
            *a = f32::from(v);
          }
          continue;
        }
        let (start, ws) = ky.taps(y);
        for (i, &wt) in ws.iter().enumerate() {
          let r = start + i;
          let src = &self.px[(r * self.w + c0) * CH..(r * self.w + c1) * CH];
          for (a, &v) in acc.iter_mut().zip(src) {
            *a += f32::from(v) * wt;
          }
        }
      }
      if id_x {
        put(&mut out.px, &tmp);
        return out;
      }
      let n = w * CH;
      let mut row = vec![0f32; n];
      for y in 0..h {
        kx.apply_row::<f32, CH>(&tmp[y * m..(y + 1) * m], c0, &mut row);
        put(&mut out.px[y * n..(y + 1) * n], &row);
      }
    }
    out
  }

  /// A bilinear enlargement of the box b into out (each axis no smaller than the box):
  /// two taps per axis with weights in 1/256, the source rows it needs scaled across once,
  /// then each output row a blend of two of them, all in integers.
  fn enlarge(&self, b: [f32; 4], out: &mut Self) {
    let (w, h) = (out.w, out.h);
    let taps = |n_in: usize, b0: f32, b1: f32, n_out: usize| -> Vec<(usize, usize, u32)> {
      let scale = (b1 - b0) / n_out as f32;
      (0..n_out)
        .map(|i| {
          let s = b0 + (i as f32 + 0.5) * scale - 0.5;
          let f = s - s.floor();
          let clamp = |v: isize| v.clamp(0, n_in as isize - 1) as usize;
          (clamp(s.floor() as isize), clamp(s.floor() as isize + 1), (f * 256.0).round() as u32)
        })
        .collect()
    };
    let (tx, ty) = (taps(self.w, b[0], b[2], w), taps(self.h, b[1], b[3], h));
    let (r0, r1) = (ty[0].0, ty[h - 1].1 + 1);
    let n = w * CH;
    let mut rows = vec![0u16; (r1 - r0) * n];
    for (y, row) in (r0..r1).zip(rows.chunks_exact_mut(n)) {
      let s = &self.px[y * self.w * CH..(y + 1) * self.w * CH];
      for (o, &(i0, i1, f)) in row.chunks_exact_mut(CH).zip(&tx) {
        for c in 0..CH {
          o[c] = (u32::from(s[i0 * CH + c]) * (256 - f) + u32::from(s[i1 * CH + c]) * f) as u16;
        }
      }
    }
    for (orow, &(i0, i1, f)) in out.px.chunks_exact_mut(n).zip(&ty) {
      let (a, b) = (&rows[(i0 - r0) * n..(i0 - r0 + 1) * n], &rows[(i1 - r0) * n..(i1 - r0 + 1) * n]);
      for ((o, &p), &q) in orow.iter_mut().zip(a).zip(b) {
        *o = ((u32::from(p) * (256 - f) + u32::from(q) * f + 32768) >> 16) as u8;
      }
    }
  }

  /// RGBA with the colour multiplied by the alpha (Pillow's "RGBa", rounded as Pillow).
  pub fn premultiplied(&self) -> Self {
    let mut p = self.clone();
    if CH == 4 {
      for px in p.px.chunks_exact_mut(4) {
        let a = u32::from(px[3]);
        for v in &mut px[..3] {
          *v = mul255(u32::from(*v), a) as u8;
        }
      }
    }
    p
  }

  /// Back from premultiplied RGBA (Pillow's "RGBa" -> "RGBA", truncating as Pillow).
  pub fn unpremultiply(&mut self) {
    if CH == 4 {
      for px in self.px.chunks_exact_mut(4) {
        let a = u32::from(px[3]);
        if a != 0 && a != 255 {
          for v in &mut px[..3] {
            *v = (255 * u32::from(*v) / a).min(255) as u8;
          }
        }
      }
    }
  }

  /// img.transform(size, PERSPECTIVE, coeffs, BILINEAR): output (x, y) samples self at
  /// ((a x + b y + c) / (g x + h y + 1), (d x + e y + f) / (g x + h y + 1)); black outside.
  pub fn perspective(&self, w: usize, h: usize, k: [f64; 8]) -> Self {
    let mut out = Self::new(w, h);
    let [a, b, c, d, e, f, g, hh] = k;
    for y in 0..h {
      let yc = y as f64 + 0.5;
      for x in 0..w {
        let xc = x as f64 + 0.5;
        let den = g * xc + hh * yc + 1.0;
        let u = (a * xc + b * yc + c) / den;
        let v = (d * xc + e * yc + f) / den;
        if let Some(p) = self.sample_bilinear(u as f32, v as f32) {
          out.px[(y * w + x) * CH..(y * w + x) * CH + CH].copy_from_slice(&p);
        }
      }
    }
    out
  }

  /// img.transform(size, AFFINE, (a, b, c, d, e, f), BILINEAR): output (x, y) samples self
  /// at (a x + b y + c, d x + e y + f) (pixel centres); black outside.
  pub fn affine(&self, w: usize, h: usize, k: [f32; 6]) -> Self {
    let mut out = Self::new(w, h);
    let [a, b, c, d, e, f] = k;
    for y in 0..h {
      let yc = y as f32 + 0.5;
      for x in 0..w {
        let xc = x as f32 + 0.5;
        if let Some(p) = self.sample_bilinear(a * xc + b * yc + c, d * xc + e * yc + f) {
          out.px[(y * w + x) * CH..(y * w + x) * CH + CH].copy_from_slice(&p);
        }
      }
    }
    out
  }

  /// img.rotate(deg, BILINEAR, expand=True): counter-clockwise by deg degrees, the canvas
  /// grown to hold all of it, black (transparent) around. The size as PIL works it out:
  /// the corners turned about the centre, ceil(max) - floor(min) each way, with sin and
  /// cos rounded to 15 places (so that 90° gives exactly w and h swapped).
  pub fn rotate_expand(&self, deg: f32) -> Self {
    let r15 = |v: f64| (v * 1e15).round() / 1e15;
    let a = f64::from(deg).to_radians();
    let (s64, c64) = (r15(a.sin()), r15(a.cos()));
    let (w, h) = (self.w as f64, self.h as f64);
    let (mut xs, mut ys) = ([0f64; 4], [0f64; 4]);
    for (i, (x, y)) in [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].into_iter().enumerate() {
      let (dx, dy) = (x - w / 2.0, y - h / 2.0);
      (xs[i], ys[i]) = (c64 * dx + s64 * dy + w / 2.0, -s64 * dx + c64 * dy + h / 2.0);
    }
    let extent = |v: &[f64; 4]| {
      let (lo, hi) = v.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &x| (lo.min(x), hi.max(x)));
      (hi.ceil() - lo.floor()).max(1.0) as usize
    };
    let (nw, nh) = (extent(&xs), extent(&ys));
    let (s, c) = (s64 as f32, c64 as f32);
    let (w, h) = (w as f32, h as f32);
    let (cx, cy, ncx, ncy) = (w / 2.0, h / 2.0, nw as f32 / 2.0, nh as f32 / 2.0);
    // output -> input: rotate back by +deg (y points down, so counter-clockwise on screen)
    self.affine(nw, nh, [c, -s, cx - c * ncx + s * ncy, s, c, cy - s * ncx - c * ncy])
  }

  /// Bilinear sample at a continuous position (pixel centres at +0.5), None outside.
  #[inline]
  pub fn sample_bilinear(&self, u: f32, v: f32) -> Option<[u8; CH]> {
    let (x, y) = (u - 0.5, v - 0.5);
    if x < -0.5 || y < -0.5 || x > self.w as f32 - 0.5 || y > self.h as f32 - 0.5 {
      return None;
    }
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let xi0 = (x0 as i32).clamp(0, self.w as i32 - 1) as usize;
    let yi0 = (y0 as i32).clamp(0, self.h as i32 - 1) as usize;
    let xi1 = (x0 as i32 + 1).clamp(0, self.w as i32 - 1) as usize;
    let yi1 = (y0 as i32 + 1).clamp(0, self.h as i32 - 1) as usize;
    let p = |xx: usize, yy: usize, c: usize| f32::from(self.px[(yy * self.w + xx) * CH + c]);
    let mut o = [0u8; CH];
    for c in 0..CH {
      let top = p(xi0, yi0, c) + (p(xi1, yi0, c) - p(xi0, yi0, c)) * fx;
      let bot = p(xi0, yi1, c) + (p(xi1, yi1, c) - p(xi0, yi1, c)) * fx;
      o[c] = (top + (bot - top) * fy + 0.5).clamp(0.0, 255.0) as u8;
    }
    Some(o)
  }

  /// The raw PPM/PGM bytes (P6 for 3 channels, P5 for 1), for tests and debugging.
  pub fn to_pnm(&self) -> Vec<u8> {
    assert!(CH == 1 || CH == 3, "PNM only for Gray and Rgb");
    let mut v = format!("{} {} {} 255\n", if CH == 3 { "P6" } else { "P5" }, self.w, self.h).into_bytes();
    v.extend_from_slice(&self.px);
    v
  }

  pub fn save_pnm(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
    std::fs::write(path, self.to_pnm())
  }

  /// Reads a binary PPM (P6) / PGM (P5) with this many channels.
  pub fn load_pnm(path: impl AsRef<std::path::Path>) -> anyhow::Result<Self> {
    let data = std::fs::read(path.as_ref())?;
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 {
      while i < data.len() && data[i].is_ascii_whitespace() {
        i += 1;
      }
      if i < data.len() && data[i] == b'#' {
        while i < data.len() && data[i] != b'\n' {
          i += 1;
        }
        continue;
      }
      let s = i;
      while i < data.len() && !data[i].is_ascii_whitespace() {
        i += 1;
      }
      fields.push(String::from_utf8_lossy(&data[s..i]).into_owned());
    }
    i += 1;
    let want = if CH == 3 { "P6" } else { "P5" };
    let name = path.as_ref().display();
    anyhow::ensure!(fields[0] == want, "{name}: {} is not {want}", fields[0]);
    let (w, h): (usize, usize) = (fields[1].parse()?, fields[2].parse()?);
    anyhow::ensure!(fields[3] == "255", "{name}: maxval {} (only 8-bit, 255, is read)", fields[3]);
    let n = w.checked_mul(h).and_then(|v| v.checked_mul(CH)).filter(|&n| n > 0 && data.len() >= i + n);
    let Some(n) = n else { anyhow::bail!("{name}: size {w}x{h} does not match the data") };
    Ok(Self::from_vec(w, h, data[i..i + n].to_vec()))
  }
}

/// PIL's resampling weights for one axis (ImagingResampleHorizontal's precompute_coeffs).
struct Kernel {
  start: Vec<usize>,
  len: Vec<usize>,
  wts: Vec<f32>,
  stride: usize,
  first: usize,
  last: usize,
}

impl Kernel {
  fn new(in_size: usize, out_size: usize, in0: f32, in1: f32, f: Filter) -> Kernel {
    let (support, filt): (f32, fn(f32) -> f32) = match f {
      Filter::Box => (0.5, |x| if x > -0.5 && x <= 0.5 { 1.0 } else { 0.0 }), // PIL's (-0.5, 0.5]
      Filter::Bilinear => (1.0, |x| (1.0 - x.abs()).max(0.0)),
      Filter::Bicubic => (2.0, |x| {
        let (a, x) = (-0.5f32, x.abs());
        if x < 1.0 {
          ((a + 2.0) * x - (a + 3.0)) * x * x + 1.0
        } else if x < 2.0 {
          (((x - 5.0) * x + 8.0) * x - 4.0) * a
        } else {
          0.0
        }
      }),
      Filter::Lanczos => (3.0, |x| {
        let s = |x: f32| if x == 0.0 { 1.0 } else { (std::f32::consts::PI * x).sin() / (std::f32::consts::PI * x) };
        if x.abs() < 3.0 { s(x) * s(x / 3.0) } else { 0.0 }
      }),
      Filter::Nearest => unreachable!(),
    };
    let scale = (in1 - in0) / out_size as f32;
    let fscale = scale.max(1.0);
    let sup = support * fscale;
    let stride = (sup.ceil() as usize) * 2 + 1;
    let mut k = Kernel { start: Vec::with_capacity(out_size), len: Vec::with_capacity(out_size), wts: vec![0.0; out_size * stride], stride, first: usize::MAX, last: 0 };
    for i in 0..out_size {
      let center = in0 + (i as f32 + 0.5) * scale;
      let xmin = ((center - sup + 0.5).floor().max(0.0)) as usize;
      let xmax = ((center + sup + 0.5).floor() as usize).min(in_size).max(xmin + 1).min(in_size);
      let xmin = xmin.min(in_size - 1);
      let n = xmax - xmin;
      let ws = &mut k.wts[i * stride..i * stride + n.min(stride)];
      let mut total = 0.0;
      for (j, wv) in ws.iter_mut().enumerate() {
        *wv = filt((j as f32 + xmin as f32 - center + 0.5) / fscale);
        total += *wv;
      }
      if total != 0.0 {
        for wv in ws.iter_mut() {
          *wv /= total;
        }
      }
      k.start.push(xmin);
      k.len.push(n.min(stride));
      k.first = k.first.min(xmin);
      k.last = k.last.max(xmin + n.min(stride) - 1);
    }
    k
  }

  #[inline]
  fn taps(&self, i: usize) -> (usize, &[f32]) {
    (self.start[i], &self.wts[i * self.stride..i * self.stride + self.len[i]])
  }

  /// The mean number of taps per output position.
  fn avg_taps(&self) -> f32 {
    self.len.iter().sum::<usize>() as f32 / self.len.len().max(1) as f32
  }

  /// One row through this kernel: src holds the input from index `first` on.
  fn apply_row<S: Copy + Into<f32>, const CH: usize>(&self, src: &[S], first: usize, dst: &mut [f32]) {
    for (x, o) in dst.chunks_exact_mut(CH).enumerate() {
      let (start, ws) = self.taps(x);
      let mut acc = [0f32; CH];
      for (i, &wt) in ws.iter().enumerate() {
        let s = (start - first + i) * CH;
        for c in 0..CH {
          acc[c] += src[s + c].into() * wt;
        }
      }
      o.copy_from_slice(&acc);
    }
  }
}

impl Rgb {
  /// convert("L"): ITU-R 601-2 luma, as PIL (R*299 + G*587 + B*114) / 1000.
  pub fn to_gray(&self) -> Gray {
    let mut g = Gray::new(self.w, self.h);
    for (o, p) in g.px.iter_mut().zip(self.px.chunks_exact(3)) {
      *o = ((u32::from(p[0]) * 19595 + u32::from(p[1]) * 38470 + u32::from(p[2]) * 7471 + 0x8000) >> 16) as u8;
    }
    g
  }

  /// Image.merge("RGB", (r, g, b)).
  pub fn merge(r: &Gray, g: &Gray, b: &Gray) -> Rgb {
    let mut o = Rgb::new(r.w, r.h);
    for (i, p) in o.px.chunks_exact_mut(3).enumerate() {
      p[0] = r.px[i];
      p[1] = g.px[i];
      p[2] = b.px[i];
    }
    o
  }

  /// One channel as a Gray (split()[c]).
  pub fn channel(&self, c: usize) -> Gray {
    Gray::from_vec(self.w, self.h, self.px.chunks_exact(3).map(|p| p[c]).collect())
  }

  /// img.convert("RGB", matrix): out_c = m[4c] r + m[4c+1] g + m[4c+2] b + m[4c+3].
  pub fn convert_matrix(&mut self, m: [f32; 12]) {
    for p in self.px.chunks_exact_mut(3) {
      let (r, g, b) = (f32::from(p[0]), f32::from(p[1]), f32::from(p[2]));
      for c in 0..3 {
        p[c] = (m[4 * c] * r + m[4 * c + 1] * g + m[4 * c + 2] * b + m[4 * c + 3] + 0.5).clamp(0.0, 255.0) as u8;
      }
    }
  }

  /// With an alpha channel (putalpha).
  pub fn with_alpha(&self, a: &Gray) -> Rgba {
    let mut o = Rgba::new(self.w, self.h);
    for ((d, s), &m) in o.px.chunks_exact_mut(4).zip(self.px.chunks_exact(3)).zip(&a.px) {
      d[..3].copy_from_slice(s);
      d[3] = m;
    }
    o
  }

  /// Image.alpha_composite onto self (opaque) of src placed at (x, y).
  pub fn alpha_composite(&mut self, src: &Rgba, x: i32, y: i32) {
    let Some((dx, dy, sx, sy, w, h)) = self.clip(src.w, src.h, x, y) else { return };
    for r in 0..h {
      for c in 0..w {
        let s = ((sy + r) * src.w + sx + c) * 4;
        let a = u32::from(src.px[s + 3]);
        if a == 0 {
          continue;
        }
        let d = ((dy + r) * self.w + dx + c) * 3;
        for k in 0..3 {
          self.px[d + k] = (mul255(u32::from(src.px[s + k]), a) + mul255(u32::from(self.px[d + k]), 255 - a)).min(255) as u8;
        }
      }
    }
  }
}

impl Gray {
  /// convert("RGB"): the same value in all three channels.
  pub fn to_rgb(&self) -> Rgb {
    let mut o = Rgb::new(self.w, self.h);
    for (p, &v) in o.px.chunks_exact_mut(3).zip(&self.px) {
      p.fill(v);
    }
    o
  }
}

impl Rgba {
  pub fn alpha(&self) -> Gray {
    Gray::from_vec(self.w, self.h, self.px.chunks_exact(4).map(|p| p[3]).collect())
  }

  pub fn rgb(&self) -> Rgb {
    let mut o = Rgb::new(self.w, self.h);
    for (d, s) in o.px.chunks_exact_mut(3).zip(self.px.chunks_exact(4)) {
      d.copy_from_slice(&s[..3]);
    }
    o
  }

  /// Image.alpha_composite(self, src at (x, y)) for two RGBA pictures (Porter-Duff over).
  pub fn alpha_composite(&mut self, src: &Rgba, x: i32, y: i32) {
    let Some((dx, dy, sx, sy, w, h)) = self.clip(src.w, src.h, x, y) else { return };
    for r in 0..h {
      for c in 0..w {
        let s = ((sy + r) * src.w + sx + c) * 4;
        let sa = f32::from(src.px[s + 3]) / 255.0;
        if sa == 0.0 {
          continue;
        }
        let d = ((dy + r) * self.w + dx + c) * 4;
        let da = f32::from(self.px[d + 3]) / 255.0;
        let oa = sa + da * (1.0 - sa);
        for k in 0..3 {
          let v = (f32::from(src.px[s + k]) * sa + f32::from(self.px[d + k]) * da * (1.0 - sa)) / oa;
          self.px[d + k] = (v + 0.5).clamp(0.0, 255.0) as u8;
        }
        self.px[d + 3] = (oa * 255.0 + 0.5) as u8;
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Against Pillow 12: BOX's (-0.5, 0.5] interval (an enlargement keeps every pixel) and
  /// rotate(expand=True)'s size.
  #[test]
  fn box_and_rotate_like_pil() {
    let g = Gray::from_vec(2, 1, vec![200, 200]);
    assert_eq!(g.resize(3, 1, Filter::Box).px, vec![200, 200, 200]);
    for (deg, size) in [(12.0, (109, 81)), (-33.0, (115, 105)), (90.0, (61, 97)), (45.0, (113, 113))] {
      assert_eq!(Rgba::new(97, 61).rotate_expand(deg).size(), size, "{deg}");
    }
  }

  #[test]
  fn resize_keeps_flat_and_size() {
    let g = Gray::filled(37, 21, [100]);
    for f in [Filter::Nearest, Filter::Box, Filter::Bilinear, Filter::Bicubic, Filter::Lanczos] {
      let up = g.resize(80, 50, f);
      assert_eq!(up.size(), (80, 50));
      assert!(up.px.iter().all(|&v| v == 100), "{f:?} up");
      let down = g.resize(9, 5, f);
      assert!(down.px.iter().all(|&v| v == 100), "{f:?} down");
    }
  }

  #[test]
  fn composite_and_paste() {
    let mut bg = Rgb::filled(4, 4, [0, 0, 0]);
    let fg = Rgb::filled(4, 4, [200, 100, 50]);
    let mut m = Gray::new(4, 4);
    m.px[5] = 255;
    m.px[6] = 128;
    bg.composite(&fg, &m);
    assert_eq!(bg.get(1, 1), [200, 100, 50]);
    assert_eq!(bg.get(2, 1), [100, 50, 25]);
    assert_eq!(bg.get(0, 0), [0, 0, 0]);
    let mut c = Rgb::new(3, 3);
    c.paste(&Rgb::filled(2, 2, [9, 9, 9]), 2, -1);
    assert_eq!(c.get(2, 0), [9, 9, 9]);
    assert_eq!(c.get(2, 1), [0, 0, 0]);
    assert_eq!(c.bbox(), Some((2, 0, 3, 1)));
  }

  /// PIL's truncating ImageChops arithmetic, and MULDIV255.
  #[test]
  fn chops_like_pil() {
    for a in 0..=255u32 {
      for b in 0..=255u32 {
        assert_eq!(u32::from(div255_floor(a * b)), a * b / 255);
        assert_eq!(mul255(a, b), (a * b + 127) / 255, "{a} {b}");
      }
    }
  }

  #[test]
  fn rotate_quarter() {
    let mut g = Gray::new(4, 2);
    g.set(0, 0, [255]);
    let r = g.rotate_expand(90.0);
    assert_eq!(r.size(), (2, 4));
    // the top-left corner goes to the bottom-left when turned counter-clockwise
    assert!(r.get(0, 3)[0] > 100, "{:?}", r.px);
  }
}

#[cfg(test)]
mod bench {
  use super::*;

  fn time(n: u32, mut f: impl FnMut()) -> f64 {
    f();
    let t = std::time::Instant::now();
    for _ in 0..n {
      f();
    }
    t.elapsed().as_secs_f64() * 1e3 / f64::from(n)
  }

  /// cargo test --release canvas_ops -- --ignored --nocapture: ms per common operation.
  #[test]
  #[ignore]
  fn canvas_ops() {
    let mask = Gray::filled(256, 144, [128]);
    let small = Rgb::filled(320, 180, [100, 120, 140]);
    let mut full = Rgb::filled(1280, 720, [90, 80, 70]);
    let fg = Rgb::filled(1280, 720, [200, 10, 10]);
    let pm = Gray::filled(1280, 720, [200]);
    eprintln!("mask 256x144 -> full bilinear   {:.2} ms", time(30, || drop(mask.resize(1280, 720, Filter::Bilinear))));
    eprintln!("rgb 320x180 -> full bilinear    {:.2} ms", time(30, || drop(small.resize(1280, 720, Filter::Bilinear))));
    eprintln!("rgb full -> 320x180 bilinear    {:.2} ms", time(30, || drop(full.resize(320, 180, Filter::Bilinear))));
    eprintln!("rgb full reduce 4               {:.2} ms", time(30, || drop(full.reduce(4))));
    eprintln!("composite full                  {:.2} ms", time(30, || full.composite(&fg, &pm)));
    eprintln!("add full                        {:.2} ms", time(30, || full.add(&fg)));
    eprintln!("point full                      {:.2} ms", time(30, || full.point(&scale_lut([0.9; 3]))));
    eprintln!("blend full                      {:.2} ms", time(30, || full.blend(&fg, 0.3)));
    eprintln!("clone full                      {:.2} ms", time(30, || drop(std::hint::black_box(full.clone()))));
    eprintln!("to_gray full                    {:.2} ms", time(30, || drop(std::hint::black_box(full.to_gray()))));
    let mut g = Gray::filled(320, 180, [50]);
    eprintln!("blur gray 320x180 r4            {:.2} ms", time(30, || g.blur(4.0)));
    eprintln!("blur rgb full r12               {:.2} ms", time(10, || full.blur(12.0)));
  }

  /// What the reader thread and the effects lean on, on noisy pictures (cargo test
  /// --release hot_ops -- --ignored --nocapture).
  #[test]
  #[ignore]
  fn hot_ops() {
    let mut r = crate::rng::Rng::new(1);
    let mut noise = |w: usize, h: usize, ch: usize| -> Vec<u8> { (0..w * h * ch).map(|_| r.below(256) as u8).collect() };
    let full = Rgb::from_vec(1280, 720, noise(1280, 720, 3));
    let (mut sums, mut sc) = (Vec::new(), crate::img::Scratch::default());
    let mut seg = vec![0u8; 256 * 144 * 3];
    let mut q = vec![0u8; 320 * 180 * 3];
    eprintln!("area_down full -> 256x144 (k5)  {:.2} ms", time(30, || crate::img::area_down::<3>(&full.px, 1280, 720, &mut seg, 256, 144, &mut sums)));
    eprintln!("area_down full -> 320x180 (k4)  {:.2} ms", time(30, || crate::img::area_down::<3>(&full.px, 1280, 720, &mut q, 320, 180, &mut sums)));
    eprintln!("canvas reduce(8) full           {:.2} ms", time(30, || drop(std::hint::black_box(full.reduce(8)))));
    eprintln!("gauss 320x180x3 s3 (reader)     {:.2} ms", time(30, || crate::img::gaussian_blur::<3>(&mut q, 320, 180, 3.0, &mut sc)));
    let mut m = noise(256, 144, 1);
    eprintln!("gauss 256x144x1 s1 (mask)       {:.2} ms", time(30, || crate::img::gaussian_blur::<1>(&mut m, 256, 144, 1.0, &mut sc)));
    let mut pq = Rgb::from_vec(320, 180, noise(320, 180, 3));
    eprintln!("blur 320x180x3 s17.5 (privacy)  {:.2} ms", time(30, || pq.blur(17.5)));
    let mut crop = Rgb::from_vec(300, 130, noise(300, 130, 3));
    eprintln!("blur 300x130x3 s3 (fireworks)   {:.2} ms", time(30, || crop.blur(3.0)));
    eprintln!("reduce(2) 300x130x3             {:.2} ms", time(30, || drop(std::hint::black_box(crop.reduce(2)))));
    eprintln!("resize full -> 1280x2 (squeeze) {:.2} ms", time(10, || drop(std::hint::black_box(full.resize(1280, 2, Filter::Bilinear)))));
    let small = Rgb::from_vec(320, 180, noise(320, 180, 3));
    eprintln!("upscale 320x180 -> full rgb     {:.2} ms", time(30, || drop(std::hint::black_box(small.resize(1280, 720, Filter::Bilinear)))));
    let gm = Gray::from_vec(256, 144, noise(256, 144, 1));
    eprintln!("upscale 256x144 -> full gray    {:.2} ms", time(30, || drop(std::hint::black_box(gm.resize(1280, 720, Filter::Bilinear)))));
    eprintln!("resize_box enlarge -> 400x630   {:.2} ms", time(30, || drop(std::hint::black_box(full.resize_box(400, 630, Filter::Bilinear, [500.5, 100.25, 800.5, 600.75])))));
    let mut a = full.clone();
    eprintln!("multiply full                   {:.2} ms", time(30, || a.multiply(&full)));
    eprintln!("screen full                     {:.2} ms", time(30, || a.screen(&full)));
  }
}
