//! Picture operations on packed RGB (and single-channel masks): the PIL calls of the
//! Python filter, done directly on byte buffers that are reused from frame to frame.

use anyhow::{Context, Result, anyhow, bail};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

/// One camera frame (MJPEG, maybe without Huffman tables, as webcams send it) into RGB.
pub fn decode_mjpeg(jpeg: &[u8], out: &mut [u8], w: usize, h: usize) -> Result<()> {
  let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
  let mut d = JpegDecoder::new_with_options(ZCursor::new(jpeg), opts);
  d.decode_headers().map_err(|e| anyhow!("jpeg: {e:?}"))?;
  let (dw, dh) = d.dimensions().context("jpeg: no size")?;
  if (dw, dh) != (w, h) {
    bail!("jpeg: {dw}x{dh}, not {w}x{h}");
  }
  d.decode_into(out).map_err(|e| anyhow!("jpeg: {e:?}"))
}

/// Left/right flip in place, like a mirror.
pub fn mirror(rgb: &mut [u8], w: usize) {
  for row in rgb.chunks_exact_mut(w * 3) {
    row.reverse(); // the pixels in reverse, each with its channels reversed too ...
    for px in row.chunks_exact_mut(3) {
      px.swap(0, 2); // ... which this puts back
    }
  }
}

/// Block average by an integer factor k, the last blocks partial (PIL's reduce(k)):
/// a sw x sh image becomes ceil(sw/k) x ceil(sh/k). The k rows of a block row are summed
/// column by column first (whole rows: it vectorises), then each block's columns; the
/// rounded division by the block size is a multiply by its reciprocal.
pub fn reduce<const CH: usize>(src: &[u8], sw: usize, sh: usize, k: usize, dst: &mut [u8], sums: &mut Vec<u32>) {
  if k <= 16 {
    // the column sums of up to 16 rows fit u16: twice the lanes of u32
    thread_local! {
      static COLS: std::cell::RefCell<Vec<u16>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    return COLS.with_borrow_mut(|cols| reduce_in::<CH, u16>(src, sw, sh, k, dst, cols));
  }
  reduce_in::<CH, u32>(src, sw, sh, k, dst, sums)
}

fn reduce_in<const CH: usize, S>(src: &[u8], sw: usize, sh: usize, k: usize, dst: &mut [u8], sums: &mut Vec<S>)
where
  S: Copy + Default + From<u8> + Into<u32> + std::ops::AddAssign,
{
  let (dw, dh) = (sw.div_ceil(k), sh.div_ceil(k));
  let n = sw * CH;
  sums.clear();
  sums.resize(n, S::default());
  for y in 0..dh {
    let (y0, y1) = (y * k, ((y + 1) * k).min(sh));
    sums.fill(S::default());
    for row in src[y0 * n..y1 * n].chunks_exact(n) {
      for (a, &v) in sums.iter_mut().zip(row) {
        *a += S::from(v);
      }
    }
    let out = &mut dst[y * dw * CH..(y + 1) * dw * CH];
    let rows = y1 - y0;
    let full = sw / k;
    let div = Div::new((rows * k) as u32);
    for (o, blk) in out.chunks_exact_mut(CH).zip(sums.chunks_exact(k * CH)).take(full) {
      for c in 0..CH {
        let mut t = 0u32;
        for i in 0..k {
          t += blk[i * CH + c].into();
        }
        o[c] = div.round(t);
      }
    }
    if full < dw {
      // the partial block at the right edge
      let cols = sw - full * k;
      let div = Div::new((rows * cols) as u32);
      for c in 0..CH {
        let t: u32 = (0..cols).map(|i| sums[(full * k + i) * CH + c].into()).sum();
        out[full * CH + c] = div.round(t);
      }
    }
  }
}

/// Rounded division by a fixed n (1..=65536) of sums up to 255 * n: (t + n/2) / n as a
/// multiply and a shift, exact there (the error of the reciprocal stays below 1/n).
#[derive(Clone, Copy)]
struct Div {
  n: u32,
  m: u64,
}

impl Div {
  fn new(n: u32) -> Div {
    Div { n, m: (1u64 << 40).div_ceil(u64::from(n)) }
  }

  #[inline(always)]
  fn round(self, t: u32) -> u8 {
    ((u64::from(t + self.n / 2) * self.m) >> 40) as u8
  }
}

/// Area-average downscale to any size (a reduce() when the factor is a whole number).
pub fn area_down<const CH: usize>(src: &[u8], sw: usize, sh: usize, dst: &mut [u8], dw: usize, dh: usize, sums: &mut Vec<u32>) {
  if sw % dw == 0 && sh % dh == 0 && sw / dw == sh / dh {
    return reduce::<CH>(src, sw, sh, sw / dw, dst, sums);
  }
  let span = |i: usize, s: usize, d: usize| (i * s / d, ((i + 1) * s).div_ceil(d).min(s));
  let xs: Vec<(usize, usize)> = (0..dw).map(|x| span(x, sw, dw)).collect();
  sums.clear();
  sums.resize(dw * CH, 0);
  for y in 0..dh {
    let (y0, y1) = span(y, sh, dh);
    sums.fill(0);
    for row in src[y0 * sw * CH..y1 * sw * CH].chunks_exact(sw * CH) {
      for (acc, &(x0, x1)) in sums.chunks_exact_mut(CH).zip(&xs) {
        for px in row[x0 * CH..x1 * CH].chunks_exact(CH) {
          for c in 0..CH {
            acc[c] += u32::from(px[c]);
          }
        }
      }
    }
    for (x, &(x0, x1)) in xs.iter().enumerate() {
      let n = ((y1 - y0) * (x1 - x0)) as u32;
      for c in 0..CH {
        dst[(y * dw + x) * CH + c] = ((sums[x * CH + c] + n / 2) / n) as u8;
      }
    }
  }
}

/// PIL's GaussianBlur: three box blurs of a fractional radius that together match the
/// Gaussian's sigma (Gwosdek et al., "Theoretical foundations of Gaussian convolution by
/// extended box filtering"), edges extended. Constant time per pixel whatever the radius.
pub fn gaussian_blur<const CH: usize>(buf: &mut [u8], w: usize, h: usize, sigma: f32, scratch: &mut Scratch) {
  const PASSES: f32 = 3.0;
  let s2 = sigma * sigma / PASSES;
  let big_l = (12.0 * s2 + 1.0).sqrt();
  let l = ((big_l - 1.0) / 2.0).floor();
  let a = (2.0 * l + 1.0) * (l * (l + 1.0) - 3.0 * s2) / (6.0 * (s2 - (l + 1.0) * (l + 1.0)));
  let (l, inv) = (l as usize, 1.0 / (2.0 * (l + a) + 1.0));
  // The box filters along the two axes commute, so: the three vertical passes, then the
  // three horizontal ones as vertical passes over the transposed picture. A vertical pass
  // works on whole rows and vectorises; a horizontal running sum does not.
  let Scratch { acc, out, t } = scratch;
  for _ in 0..3 {
    box_v::<CH>(buf, w, h, l, a, inv, acc, out);
  }
  transpose::<CH>(buf, w, h, t);
  for _ in 0..3 {
    box_v::<CH>(t, h, w, l, a, inv, acc, out);
  }
  transpose::<CH>(t, h, w, out);
  buf.copy_from_slice(&out[..w * h * CH]);
}

/// Reusable buffers of gaussian_blur.
#[derive(Default)]
pub struct Scratch {
  acc: Vec<u32>,
  out: Vec<u8>,
  t: Vec<u8>,
}

/// src (w x h pixels of CH bytes) transposed into dst (h x w), in tiles that stay in cache.
fn transpose<const CH: usize>(src: &[u8], w: usize, h: usize, dst: &mut Vec<u8>) {
  const T: usize = 32;
  dst.resize(w * h * CH, 0);
  for by in (0..h).step_by(T) {
    for bx in (0..w).step_by(T) {
      for y in by..(by + T).min(h) {
        for x in bx..(bx + T).min(w) {
          let (s, d) = ((y * w + x) * CH, (x * h + y) * CH);
          for c in 0..CH {
            dst[d + c] = src[s + c];
          }
        }
      }
    }
  }
}

/// One extended box pass down the columns: out = (sum of the 2l+1 pixels + a * the two
/// next ones) / (2(l + a) + 1), edges extended. All columns at once, row by row, in 16-bit
/// fixed point on u32 lanes, so that it vectorises (within ±1 of the float version).
#[allow(clippy::too_many_arguments)]
fn box_v<const CH: usize>(buf: &mut [u8], w: usize, h: usize, l: usize, a: f32, inv: f32, acc: &mut Vec<u32>, out: &mut Vec<u8>) {
  let n = w * CH;
  let (l, hi) = (l as isize, h as isize);
  // weights of the sum and of the two fractional neighbours, in 1/65536
  let (ka, kb) = ((inv * 65536.0).round() as u32, (a * inv * 65536.0).round() as u32);
  acc.clear();
  acc.resize(n, 0);
  out.resize(n * h, 0);
  let row = |y: isize| (y.clamp(0, hi - 1) as usize) * n;
  for i in -l..=l {
    let r = row(i);
    for (s, &v) in acc.iter_mut().zip(&buf[r..r + n]) {
      *s += u32::from(v);
    }
  }
  for y in 0..hi {
    let (rm, rp, rs) = (row(y - l - 1), row(y + l + 1), row(y - l));
    let o = &mut out[y as usize * n..(y as usize + 1) * n];
    let (bm, bp, bs) = (&buf[rm..rm + n], &buf[rp..rp + n], &buf[rs..rs + n]);
    for ((((o, s), &vm), &vp), &vs) in o.iter_mut().zip(acc.iter_mut()).zip(bm).zip(bp).zip(bs) {
      let (vm, vp, vs) = (u32::from(vm), u32::from(vp), u32::from(vs));
      // a weighted mean of bytes: at most 255 (plus rounding), the min only for the compiler
      *o = ((*s * ka + (vm + vp) * kb + 32768) >> 16).min(255) as u8;
      *s = *s + vp - vs;
    }
  }
  buf.copy_from_slice(&out[..n * h]);
}

/// Bilinear sampling positions for an upscale from n to m (PIL's: pixel centres aligned,
/// edges clamped).
pub struct Lerp {
  pub i0: Vec<usize>,
  pub i1: Vec<usize>,
  pub f: Vec<f32>,
}

impl Lerp {
  pub fn new(n: usize, m: usize) -> Lerp {
    let mut l = Lerp { i0: Vec::with_capacity(m), i1: Vec::with_capacity(m), f: Vec::with_capacity(m) };
    for d in 0..m {
      let s = ((d as f32 + 0.5) * n as f32 / m as f32 - 0.5).clamp(0.0, (n - 1) as f32);
      let i = s.floor() as usize;
      l.i0.push(i);
      l.i1.push((i + 1).min(n - 1));
      l.f.push(s - i as f32);
    }
    l
  }

  /// One row upscaled: src (n values of CH channels) into dst (m of them).
  pub fn row<const CH: usize>(&self, src: &[u8], dst: &mut [f32]) {
    for (x, o) in dst.chunks_exact_mut(CH).enumerate() {
      let (a, b, f) = (self.i0[x] * CH, self.i1[x] * CH, self.f[x]);
      for c in 0..CH {
        let (p, q) = (f32::from(src[a + c]), f32::from(src[b + c]));
        o[c] = p + (q - p) * f;
      }
    }
  }
}

/// The person over a blurred background: the background (quarter size) and the person
/// mask (model size) are upscaled bilinearly, one horizontal pass per small row (the mask
/// spread to three channels), then a vertical blend per output row on contiguous floats.
pub struct Composer {
  w: usize,
  h: usize,
  bw: usize,
  mw: usize,
  bx: Lerp,
  by: Lerp,
  mx: Lerp,
  my: Lerp,
  bg_rows: Vec<f32>,
  m_rows: Vec<f32>,
  m1: Vec<f32>,
}

impl Composer {
  pub fn new(w: usize, h: usize, bw: usize, bh: usize, mw: usize, mh: usize) -> Composer {
    Composer {
      w,
      h,
      bw,
      mw,
      bx: Lerp::new(bw, w),
      by: Lerp::new(bh, h),
      mx: Lerp::new(mw, w),
      my: Lerp::new(mh, h),
      bg_rows: vec![0.0; bh * w * 3],
      m_rows: vec![0.0; mh * w * 3],
      m1: vec![0.0; w],
    }
  }

  pub fn compose(&mut self, rgb: &mut [u8], mask: &[u8], bg: &[u8]) {
    let (w, bw, mw) = (self.w, self.bw, self.mw);
    for (y, out) in self.bg_rows.chunks_exact_mut(w * 3).enumerate() {
      self.bx.row::<3>(&bg[y * bw * 3..(y + 1) * bw * 3], out);
    }
    for (y, out) in self.m_rows.chunks_exact_mut(w * 3).enumerate() {
      self.mx.row::<1>(&mask[y * mw..(y + 1) * mw], &mut self.m1);
      for (o, &m) in out.chunks_exact_mut(3).zip(&self.m1) {
        o.fill(m * (1.0 / 255.0));
      }
    }
    let n = w * 3;
    for y in 0..self.h {
      let (b0, b1, bf) = (self.by.i0[y] * n, self.by.i1[y] * n, self.by.f[y]);
      let (m0, m1, mf) = (self.my.i0[y] * n, self.my.i1[y] * n, self.my.f[y]);
      let (rb0, rb1) = (&self.bg_rows[b0..b0 + n], &self.bg_rows[b1..b1 + n]);
      let (rm0, rm1) = (&self.m_rows[m0..m0 + n], &self.m_rows[m1..m1 + n]);
      let row = &mut rgb[y * n..(y + 1) * n];
      for i in 0..n {
        let m = rm0[i] + (rm1[i] - rm0[i]) * mf;
        let b = rb0[i] + (rb1[i] - rb0[i]) * bf;
        row[i] = (b + (f32::from(row[i]) - b) * m + 0.5) as u8;
      }
    }
  }
}

const TINT: [f32; 3] = [0.22, 1.0, 0.40];

/// Green "matrix" tint: (1-t)*rgb + t*TINT*luma, as the Python filter's colour matrix.
pub fn tint(rgb: &mut [u8], t: f32) {
  let t = t.min(1.0);
  for px in rgb.chunks_exact_mut(3) {
    let l = 0.299 * f32::from(px[0]) + 0.587 * f32::from(px[1]) + 0.114 * f32::from(px[2]);
    for c in 0..3 {
      px[c] = ((1.0 - t) * f32::from(px[c]) + t * TINT[c] * l + 0.5).min(255.0) as u8;
    }
  }
}

/// RGB to I420 (BT.601, limited range: what ffmpeg's rgb24 -> yuv420p gives).
pub fn to_i420(rgb: &[u8], w: usize, h: usize, out: &mut [u8]) {
  let (yp, uv) = out.split_at_mut(w * h);
  let (up, vp) = uv.split_at_mut(w * h / 4);
  for (row, yrow) in rgb.chunks_exact(w * 3).zip(yp.chunks_exact_mut(w)) {
    for (px, y) in row.chunks_exact(3).zip(yrow.iter_mut()) {
      let (r, g, b) = (i32::from(px[0]), i32::from(px[1]), i32::from(px[2]));
      *y = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
    }
  }
  let cw = w / 2;
  for cy in 0..h / 2 {
    let r0 = &rgb[2 * cy * w * 3..(2 * cy + 1) * w * 3];
    let r1 = &rgb[(2 * cy + 1) * w * 3..(2 * cy + 2) * w * 3];
    for cx in 0..cw {
      let mut s = [0i32; 3];
      for c in 0..3 {
        let i = cx * 6 + c;
        s[c] = (i32::from(r0[i]) + i32::from(r0[i + 3]) + i32::from(r1[i]) + i32::from(r1[i + 3]) + 2) >> 2;
      }
      let [r, g, b] = s;
      up[cy * cw + cx] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
      vp[cy * cw + cx] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
    }
  }
}

/// A black I420 frame.
pub fn black_i420(w: usize, h: usize) -> Vec<u8> {
  let mut v = vec![16u8; w * h];
  v.resize(w * h * 3 / 2, 128);
  v
}

#[cfg(test)]
mod tests {
  use super::*;

  /// MATRIX_CAM_JPEG=frame.jpg (a 1280x720 camera frame): ms per decode and per mirror.
  #[test]
  fn bench_decode() {
    let Ok(path) = std::env::var("MATRIX_CAM_JPEG") else { return };
    let jpeg = std::fs::read(path).unwrap();
    let mut rgb = vec![0u8; 1280 * 720 * 3];
    let n = 50;
    let t = std::time::Instant::now();
    for _ in 0..n {
      decode_mjpeg(&jpeg, &mut rgb, 1280, 720).unwrap();
    }
    let dec = t.elapsed().as_secs_f64() * 1e3 / f64::from(n);
    let t = std::time::Instant::now();
    for _ in 0..n {
      mirror(&mut rgb, 1280);
    }
    eprintln!("zune-jpeg decode {dec:.2} ms, mirror {:.2} ms", t.elapsed().as_secs_f64() * 1e3 / f64::from(n));
  }

  /// The fast reduce gives what the plain block average gives, edges and all.
  #[test]
  fn reduce_exact() {
    let mut r = crate::rng::Rng::new(3);
    for &(w, h, k) in &[(1280usize, 720usize, 5usize), (1280, 720, 4), (301, 133, 2), (37, 21, 8), (17, 9, 16)] {
      let src: Vec<u8> = (0..w * h * 3).map(|_| r.below(256) as u8).collect();
      let (dw, dh) = (w.div_ceil(k), h.div_ceil(k));
      let mut got = vec![0u8; dw * dh * 3];
      reduce::<3>(&src, w, h, k, &mut got, &mut Vec::new());
      for y in 0..dh {
        for x in 0..dw {
          for c in 0..3 {
            let (mut t, mut n) = (0u32, 0u32);
            for yy in y * k..((y + 1) * k).min(h) {
              for xx in x * k..((x + 1) * k).min(w) {
                t += u32::from(src[(yy * w + xx) * 3 + c]);
                n += 1;
              }
            }
            assert_eq!(got[(y * dw + x) * 3 + c], ((t + n / 2) / n) as u8, "{w}x{h} k{k} at {x},{y}");
          }
        }
      }
    }
  }

  /// The box approximation keeps a flat image flat, and spreads an impulse symmetrically
  /// and about as wide as the Gaussian it stands for.
  #[test]
  fn blur() {
    let mut flat = vec![77u8; 41 * 41];
    gaussian_blur::<1>(&mut flat, 41, 41, 3.0, &mut Scratch::default());
    assert!(flat.iter().all(|&v| v == 77));
    let w = 81; // one row: only the horizontal passes count, and there is precision to spare
    let mut row = vec![0u8; w];
    row[40] = 255;
    gaussian_blur::<1>(&mut row, w, 1, 3.0, &mut Scratch::default());
    let total: f32 = row.iter().map(|&v| f32::from(v)).sum();
    let var: f32 = row.iter().enumerate().map(|(i, &v)| (i as f32 - 40.0).powi(2) * f32::from(v)).sum::<f32>() / total;
    assert!((var.sqrt() - 3.0).abs() < 0.3, "sigma {}", var.sqrt());
    assert!((0..40).all(|i| row[40 - i] == row[40 + i]));
  }
}

#[cfg(test)]
mod blur_parts {
  use super::*;

  #[test]
  #[ignore]
  fn blur_parts() {
    let (w, h) = (320, 180);
    let mut r = crate::rng::Rng::new(1);
    let mut buf: Vec<u8> = (0..w * h * 3).map(|_| r.below(256) as u8).collect();
    let (mut acc, mut out, mut t) = (Vec::new(), Vec::new(), Vec::new());
    let n = 200;
    let t0 = std::time::Instant::now();
    for _ in 0..n {
      box_v::<3>(&mut buf, w, h, 2, 0.3, 0.2, &mut acc, &mut out);
    }
    eprintln!("box_v 320x180x3   {:.3} ms", t0.elapsed().as_secs_f64() * 1e3 / n as f64);
    let t0 = std::time::Instant::now();
    for _ in 0..n {
      transpose::<3>(&buf, w, h, &mut t);
    }
    eprintln!("transpose         {:.3} ms", t0.elapsed().as_secs_f64() * 1e3 / n as f64);
  }
}
