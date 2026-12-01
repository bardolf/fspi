//! The effects of the Python filter (optional/matrix-cam/python/matrix-cam.py), ported one by one:
//! one struct per Python class, with the same names, constants, timing and drawing, on
//! `canvas::Image` (in place where PIL returned a new picture). The main loop calls them in
//! the Python main()'s order. Shared helpers live here. The Python filter is frozen (not
//! installed any more); new effects, like `pulp`, are here only.

pub mod bush;
pub mod cards;
pub mod clock;
pub mod particles;
pub mod people;
pub mod pulp;
pub mod space;
pub mod world;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::canvas::{Gray, Rgb};
use crate::rng::Rng;
use crate::text::{Font, TextMask};

/// Camera shake after an impact: the whole picture jolts a few pixels in random
/// directions, dying out within ~0.3 s.
pub struct Shake {
  rng: Rng,
  amp: f32,
}

impl Shake {
  pub fn new(rng: Rng) -> Shake {
    Shake { rng, amp: 0.0 }
  }

  pub fn kick(&mut self, pixels: f32) {
    self.amp = self.amp.max(pixels);
  }

  pub fn stop(&mut self) {
    self.amp = 0.0;
  }

  pub fn active(&self) -> bool {
    self.amp >= 0.5
  }

  /// The picture shifted; the uncovered edge strip keeps the unshifted picture, which
  /// nobody notices in a jolt this short.
  pub fn apply(&mut self, img: &mut Rgb) {
    if !self.active() {
      return;
    }
    let dx = (self.rng.normal() * self.amp).round() as i32;
    let dy = (self.rng.normal() * self.amp).round() as i32;
    self.amp *= 0.65;
    let src = img.clone();
    img.paste(&src, dx, dy);
  }
}

/// Soft round mask of radius r px (cached): 255 in the middle fading to 0 at the rim.
pub fn soft_disc(r: f32) -> Arc<Gray> {
  static DISCS: OnceLock<Mutex<HashMap<usize, Arc<Gray>>>> = OnceLock::new();
  let r = (r as usize).max(2);
  let mut m = DISCS.get_or_init(Default::default).lock().unwrap();
  m.entry(r)
    .or_insert_with(|| {
      let n = 2 * r + 1;
      let mut g = Gray::new(n, n);
      for y in 0..n {
        for x in 0..n {
          let d = ((x as f32 - r as f32).hypot(y as f32 - r as f32)) / r as f32;
          g.px[y * n + x] = ((1.0 - d).clamp(0.0, 1.0).powf(1.2) * 255.0) as u8;
        }
      }
      Arc::new(g)
    })
    .clone()
}

/// Meme lettering: white (or fill) with a thick black outline, at d.text's origin (x, y).
/// The stroke defaults to max(2, size // 12) like the Python outlined().
pub fn outlined(img: &mut Rgb, x: f32, y: f32, text: &str, font: &Font, fill: [u8; 3], stroke: Option<usize>) {
  let sw = stroke.unwrap_or_else(|| 2.max(font.size as usize / 12));
  font.mask(text, sw).draw(img, x, y, fill, [0, 0, 0]);
}

/// The same, prepared once for text that does not change (paste it every frame).
pub fn outlined_mask(text: &str, font: &Font, stroke: Option<usize>) -> TextMask {
  font.mask(text, stroke.unwrap_or_else(|| 2.max(font.size as usize / 12)))
}

/// The green "matrix" tint (Renderer.tint in the Python filter), in place.
pub fn tint(img: &mut Rgb, t: f32) {
  if t > 0.01 {
    crate::img::tint(&mut img.px, t);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::canvas::Filter;
  use crate::testkit;

  /// A look at the toolkit on the test scene: outlined text, a soft disc of light, the
  /// person over a darkened room.
  #[test]
  #[ignore]
  fn toolkit_look() {
    let Some(sc) = testkit::scene() else { return };
    let out = testkit::out_dir("toolkit");
    let mut bg = sc.img.clone();
    bg.scale(0.3);
    let mut img = bg.clone();
    img.composite(&sc.img, &sc.person);
    let f = Font::load(80.0, &["Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold"]);
    let tw = f.length("TENHLE MEETING");
    outlined(&mut img, (1280.0 - tw) / 2.0, 30.0, "TENHLE MEETING", &f, [255, 255, 255], None);
    let d = soft_disc(60.0);
    img.add_color([255, 180, 60], 100, 400, &d);
    crate::draw::rounded_rectangle(&mut img, [900.0, 500.0, 1200.0, 650.0], 24.0, [20, 60, 30]);
    let small = img.resize(320, 180, Filter::Bilinear);
    img.paste(&small, 940, 20);
    testkit::save(&out, 0, &img);
  }
}
