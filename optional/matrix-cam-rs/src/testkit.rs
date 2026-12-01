//! For the effects' tests: a test scene with its person mask and face box, and a place to
//! save the frames they render.
//!
//!   MATRIX_CAM_TEST=dir      holds scene.ppm (1280x720), person.pgm (its full-size person
//!                            mask) and face.txt ("x1 y1 x2 y2", or empty: no face)
//!   MATRIX_CAM_TEST_OUT=dir  frames go to dir/<name>/NNNN.ppm
//!
//! A test without MATRIX_CAM_TEST set returns at once (nothing to check against).

use std::path::PathBuf;

use crate::canvas::{Gray, Rgb};

pub struct Scene {
  pub img: Rgb,
  pub person: Gray,
  pub face: Option<[f32; 4]>,
}

pub fn scene() -> Option<Scene> {
  let dir = PathBuf::from(std::env::var_os("MATRIX_CAM_TEST")?);
  let img = Rgb::load_pnm(dir.join("scene.ppm")).expect("scene.ppm");
  let person = Gray::load_pnm(dir.join("person.pgm")).expect("person.pgm");
  let face = std::fs::read_to_string(dir.join("face.txt")).ok().and_then(|s| {
    let v: Vec<f32> = s.split_whitespace().filter_map(|t| t.parse().ok()).collect();
    (v.len() == 4).then(|| [v[0], v[1], v[2], v[3]])
  });
  Some(Scene { img, person, face })
}

/// Where a test's frames go (created; emptied of old frames first).
pub fn out_dir(name: &str) -> PathBuf {
  let base = std::env::var_os("MATRIX_CAM_TEST_OUT").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
  let d = base.join(name);
  let _ = std::fs::remove_dir_all(&d);
  std::fs::create_dir_all(&d).expect("test output dir");
  d
}

/// Saves frame i as dir/NNNN.ppm.
pub fn save(dir: &std::path::Path, i: usize, img: &Rgb) {
  img.save_pnm(dir.join(format!("{i:04}.ppm"))).expect("saving a frame");
}
