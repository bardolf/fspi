//! ImageDraw for `canvas::Image`: filled polygons, ellipses, rectangles, rounded
//! rectangles, lines with a width, outlines. Like PIL they are not antialiased and they
//! replace the pixels they cover with the colour (draw on a mask or a layer and composite
//! it when you need blending). Coordinates are PIL's: a pixel is covered when its centre
//! is inside; boxes are (x0, y0, x1, y1) with x1/y1 inclusive, as ImageDraw takes them.

use crate::canvas::Image;

/// Fills the polygon (even-odd, pixel centres) with c.
pub fn polygon<const CH: usize>(img: &mut Image<CH>, pts: &[(f32, f32)], c: [u8; CH]) {
  if pts.len() < 3 {
    return;
  }
  let (ymin, ymax) = pts.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
  let y0 = (ymin.floor() as i32).max(0);
  let y1 = (ymax.ceil() as i32).min(img.h as i32 - 1);
  let mut xs = Vec::with_capacity(8);
  for y in y0..=y1 {
    let yc = y as f32 + 0.5;
    xs.clear();
    for i in 0..pts.len() {
      let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
      if (a.1 <= yc && b.1 > yc) || (b.1 <= yc && a.1 > yc) {
        xs.push(a.0 + (yc - a.1) / (b.1 - a.1) * (b.0 - a.0));
      }
    }
    xs.sort_by(|a, b| a.total_cmp(b));
    for pair in xs.chunks_exact(2) {
      // pixels whose centre lies in [pair[0], pair[1]]
      let xa = (pair[0] - 0.5).ceil() as i32;
      let xb = (pair[1] - 0.5).floor() as i32;
      img.fill_rect(xa, y, xb + 1, y + 1, c);
    }
  }
}

/// PIL's draw functions take the box as C ints: the coordinates truncated.
fn trunc(b: [f32; 4]) -> [f32; 4] {
  b.map(f32::trunc)
}

/// ImageDraw.ellipse(box, fill=c): box (x0, y0, x1, y1), x1/y1 inclusive, truncated to
/// whole pixels like PIL's.
pub fn ellipse<const CH: usize>(img: &mut Image<CH>, b: [f32; 4], c: [u8; CH]) {
  let b = trunc(b);
  let (cx, cy) = ((b[0] + b[2] + 1.0) / 2.0, (b[1] + b[3] + 1.0) / 2.0);
  let (rx, ry) = ((b[2] - b[0] + 1.0) / 2.0, (b[3] - b[1] + 1.0) / 2.0);
  if rx <= 0.0 || ry <= 0.0 {
    return;
  }
  let y0 = ((cy - ry).floor() as i32).max(0);
  let y1 = ((cy + ry).ceil() as i32).min(img.h as i32 - 1);
  for y in y0..=y1 {
    let dy = (y as f32 + 0.5 - cy) / ry;
    if dy.abs() > 1.0 {
      continue;
    }
    let half = rx * (1.0 - dy * dy).sqrt();
    let xa = (cx - half - 0.5).ceil() as i32;
    let xb = (cx + half - 0.5).floor() as i32;
    img.fill_rect(xa, y, xb + 1, y + 1, c);
  }
}

/// A filled circle of radius r around (cx, cy) (the usual ellipse((cx-r, cy-r, cx+r, cy+r))).
pub fn disc<const CH: usize>(img: &mut Image<CH>, cx: f32, cy: f32, r: f32, c: [u8; CH]) {
  ellipse(img, [cx - r, cy - r, cx + r, cy + r], c);
}

/// ImageDraw.ellipse(box, outline=c, width=w): a ring of width w inside the box.
pub fn ellipse_outline<const CH: usize>(img: &mut Image<CH>, b: [f32; 4], c: [u8; CH], width: f32) {
  let b = trunc(b);
  let (cx, cy) = ((b[0] + b[2] + 1.0) / 2.0, (b[1] + b[3] + 1.0) / 2.0);
  let (rx, ry) = ((b[2] - b[0] + 1.0) / 2.0, (b[3] - b[1] + 1.0) / 2.0);
  let (ix, iy) = (rx - width, ry - width);
  let y0 = ((cy - ry).floor() as i32).max(0);
  let y1 = ((cy + ry).ceil() as i32).min(img.h as i32 - 1);
  let x0 = ((cx - rx).floor() as i32).max(0);
  let x1 = ((cx + rx).ceil() as i32).min(img.w as i32 - 1);
  for y in y0..=y1 {
    let dy = y as f32 + 0.5 - cy;
    for x in x0..=x1 {
      let dx = x as f32 + 0.5 - cx;
      let outer = (dx / rx).powi(2) + (dy / ry).powi(2) <= 1.0;
      let inner = ix > 0.0 && iy > 0.0 && (dx / ix).powi(2) + (dy / iy).powi(2) < 1.0;
      if outer && !inner {
        img.set(x as usize, y as usize, c);
      }
    }
  }
}

/// ImageDraw.rectangle(box, fill=c): x1/y1 inclusive, the box truncated like PIL's.
pub fn rectangle<const CH: usize>(img: &mut Image<CH>, b: [f32; 4], c: [u8; CH]) {
  let [x0, y0, x1, y1] = trunc(b).map(|v| v as i32);
  img.fill_rect(x0, y0, x1 + 1, y1 + 1, c);
}

/// ImageDraw.rectangle(box, outline=c, width=w).
pub fn rectangle_outline<const CH: usize>(img: &mut Image<CH>, b: [f32; 4], c: [u8; CH], width: f32) {
  let w = width.max(1.0) - 1.0;
  rectangle(img, [b[0], b[1], b[2], b[1] + w], c);
  rectangle(img, [b[0], b[3] - w, b[2], b[3]], c);
  rectangle(img, [b[0], b[1], b[0] + w, b[3]], c);
  rectangle(img, [b[2] - w, b[1], b[2], b[3]], c);
}

/// ImageDraw.rounded_rectangle(box, radius, fill=c).
pub fn rounded_rectangle<const CH: usize>(img: &mut Image<CH>, b: [f32; 4], radius: f32, c: [u8; CH]) {
  let r = radius.min((b[2] - b[0] + 1.0) / 2.0).min((b[3] - b[1] + 1.0) / 2.0).max(0.0);
  let y0 = (b[1].floor() as i32).max(0);
  let y1 = (b[3].ceil() as i32).min(img.h as i32 - 1);
  let (top, bottom) = (b[1] + r, b[3] + 1.0 - r);
  for y in y0..=y1 {
    let yc = y as f32 + 0.5;
    if yc < b[1] || yc > b[3] + 1.0 {
      continue;
    }
    let dy = if yc < top { top - yc } else if yc > bottom { yc - bottom } else { 0.0 };
    let inset = if dy > 0.0 { r - (r * r - dy * dy).max(0.0).sqrt() } else { 0.0 };
    let xa = (b[0] + inset - 0.5).ceil() as i32;
    let xb = (b[2] + 1.0 - inset - 0.5).floor() as i32;
    img.fill_rect(xa, y, xb + 1, y + 1, c);
  }
}

/// ImageDraw.rounded_rectangle(box, radius, outline=c, width=w).
pub fn rounded_rectangle_outline<const CH: usize>(img: &mut Image<CH>, b: [f32; 4], radius: f32, c: [u8; CH], width: f32) {
  let mut ring = crate::canvas::Gray::new(img.w, img.h);
  rounded_rectangle(&mut ring, b, radius, [255]);
  rounded_rectangle(&mut ring, [b[0] + width, b[1] + width, b[2] - width, b[3] - width], (radius - width).max(0.0), [0]);
  img.paste_color(c, 0, 0, &ring);
}

/// ImageDraw.line((x0, y0, x1, y1), fill=c, width=w): a quad for width > 1 (like PIL,
/// flat ends), single pixels stepped along the line for width 1.
pub fn line<const CH: usize>(img: &mut Image<CH>, a: (f32, f32), b: (f32, f32), c: [u8; CH], width: f32) {
  let (dx, dy) = (b.0 - a.0, b.1 - a.1);
  let len = (dx * dx + dy * dy).sqrt();
  if width <= 1.0 || len < 1e-3 {
    let n = dx.abs().max(dy.abs()).ceil().max(1.0) as i32;
    for i in 0..=n {
      let t = i as f32 / n as f32;
      let (x, y) = ((a.0 + dx * t).round() as i32, (a.1 + dy * t).round() as i32);
      if x >= 0 && y >= 0 && (x as usize) < img.w && (y as usize) < img.h {
        img.set(x as usize, y as usize, c);
      }
    }
    return;
  }
  let (nx, ny) = (-dy / len * width / 2.0, dx / len * width / 2.0);
  // pixel coordinates -> centres: PIL's line goes through pixel centres
  let (ax, ay, bx, by) = (a.0 + 0.5, a.1 + 0.5, b.0 + 0.5, b.1 + 0.5);
  polygon(img, &[(ax + nx, ay + ny), (bx + nx, by + ny), (bx - nx, by - ny), (ax - nx, ay - ny)], c);
}

/// A line with round ends (a polyline of these joins smoothly): line plus a disc at both ends.
pub fn line_round<const CH: usize>(img: &mut Image<CH>, a: (f32, f32), b: (f32, f32), c: [u8; CH], width: f32) {
  line(img, a, b, c, width);
  if width > 2.0 {
    // (disc takes pixel coordinates, the box of ellipse, not pixel centres like line)
    disc(img, a.0, a.1, width / 2.0, c);
    disc(img, b.0, b.1, width / 2.0, c);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::canvas::Gray;

  #[test]
  fn shapes_cover_what_they_should() {
    let mut g = Gray::new(20, 20);
    rectangle(&mut g, [2.0, 3.0, 5.0, 6.0], [255]);
    assert_eq!(g.bbox(), Some((2, 3, 6, 7)));
    let mut e = Gray::new(21, 21);
    ellipse(&mut e, [0.0, 0.0, 20.0, 20.0], [255]);
    assert_eq!(e.get(10, 10), [255]);
    assert_eq!(e.get(0, 0), [0]);
    assert_eq!(e.bbox(), Some((0, 0, 21, 21)));
    let mut p = Gray::new(10, 10);
    polygon(&mut p, &[(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)], [255]);
    assert_eq!(p.get(1, 1), [255]);
    assert_eq!(p.get(8, 8), [0]);
  }
}
