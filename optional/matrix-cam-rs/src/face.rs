//! Where the face is: the UltraFace RFB-320 detector (ONNX model zoo, MIT, the same model
//! file and post-processing as the Python filter's FaceDetector), and FaceTrack, the face
//! box smoothed over time with a guess from the person mask while no face has been seen.

use std::path::Path;

use anyhow::{Result, anyhow, bail};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::TensorRef;

use crate::canvas::{Filter, Gray, Rgb};

fn oe(e: impl std::fmt::Display) -> anyhow::Error {
  anyhow!("onnxruntime: {e}")
}

pub struct FaceDetector {
  sess: Session,
  input: String,
  x: Vec<f32>,
}

impl FaceDetector {
  pub fn new(env: &Environment, model: &Path, threads: usize, spin: bool) -> Result<FaceDetector> {
    let sess = Session::builder(env)
      .map_err(oe)?
      .with_intra_threads(threads)
      .map_err(oe)?
      .with_inter_threads(1)
      .map_err(oe)?
      .with_intra_op_spinning(spin)
      .map_err(oe)?
      .commit_from_file(model)
      .map_err(oe)?;
    // another model (--face-model) must give an error, not a panic: the caller then
    // runs without face detection
    let input = sess.inputs().first().ok_or_else(|| anyhow!("face model has no inputs"))?.name().to_string();
    if sess.outputs().len() < 2 {
      bail!("face model has {} outputs, not the 2 of UltraFace (scores, boxes)", sess.outputs().len());
    }
    Ok(FaceDetector { sess, input, x: vec![0.0; 3 * 240 * 320] })
  }

  /// (x1, y1, x2, y2) of the most certain face in frame pixels, or None.
  pub fn detect(&mut self, frame: &Rgb) -> Result<Option<[f32; 4]>> {
    let small = frame.resize(320, 240, Filter::Bilinear);
    let plane = 320 * 240;
    for (i, px) in small.px.chunks_exact(3).enumerate() {
      for c in 0..3 {
        self.x[c * plane + i] = (f32::from(px[c]) - 127.0) / 128.0;
      }
    }
    let t = TensorRef::from_array_view(([1usize, 3, 240, 320], &self.x[..])).map_err(oe)?;
    let out = self.sess.run(ort::inputs![self.input.as_str() => t]).map_err(oe)?;
    if out.len() < 2 {
      bail!("face model gave {} outputs, not 2 (scores, boxes)", out.len());
    }
    let (_, scores) = out[0].try_extract_tensor::<f32>().map_err(oe)?;
    let (_, boxes) = out[1].try_extract_tensor::<f32>().map_err(oe)?;
    let n = scores.len() / 2;
    // UltraFace: n x 2 scores (background, face) and n x 4 boxes; anything else would
    // index out of bounds below
    if scores.len() != 2 * n || boxes.len() != 4 * n {
      bail!("face model outputs {} scores and {} box values, not n x 2 and n x 4", scores.len(), boxes.len());
    }
    let p = |i: usize| scores[2 * i + 1];
    let b = |i: usize| [boxes[4 * i], boxes[4 * i + 1], boxes[4 * i + 2], boxes[4 * i + 3]];
    let best = (0..n).max_by(|&i, &j| p(i).total_cmp(&p(j))).ok_or_else(|| anyhow!("no face boxes"))?;
    if p(best) < 0.7 {
      return Ok(None);
    }
    // the confident boxes around the best one, averaged: steadier than the best alone
    let bb = b(best);
    let (mut acc, mut wsum) = ([0f32; 4], 0f32);
    for i in 0..n {
      let (q, bi) = (p(i), b(i));
      let (cx, cy) = ((bi[0] + bi[2]) / 2.0, (bi[1] + bi[3]) / 2.0);
      if q > 0.7 && cx > bb[0] && cx < bb[2] && cy > bb[1] && cy < bb[3] {
        for k in 0..4 {
          acc[k] += bi[k] * q;
        }
        wsum += q;
      }
    }
    if wsum <= 0.0 {
      return Ok(None);
    }
    let (w, h) = (frame.w as f32, frame.h as f32);
    Ok(Some([acc[0] / wsum * w, acc[1] / wsum * h, acc[2] / wsum * w, acc[3] / wsum * h]))
  }
}

/// Where the head is, for the effects around it: centre x, top of the hair, face width
/// and height, in frame pixels (FaceTrack.head in the Python filter).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Head {
  pub cx: f32,
  pub top: f32,
  pub fw: f32,
  pub fh: f32,
}

pub struct FaceTrack {
  w: usize,
  h: usize,
  /// the smoothed face box
  pub face: Option<[f32; 4]>,
  /// frames since the detector last found the face
  missed: u32,
}

impl FaceTrack {
  const FOLLOW: f32 = 0.35;
  /// frames without the face after which its box is forgotten (half a second at 30 fps;
  /// the detector runs on every third frame unless an effect on the face wants each)
  const FORGET: u32 = 15;

  pub fn new(w: usize, h: usize) -> FaceTrack {
    FaceTrack { w, h, face: None, missed: 0 }
  }

  /// This frame's detection (None also when the detector did not run on it).
  pub fn update(&mut self, face: Option<[f32; 4]>) {
    let Some(f) = face else {
      self.missed = self.missed.saturating_add(1);
      if self.missed > Self::FORGET {
        self.face = None; // you moved on without it: the mask knows better now
      }
      return;
    };
    self.missed = 0;
    self.face = Some(match self.face {
      None => f,
      Some(b) => std::array::from_fn(|i| b[i] + Self::FOLLOW * (f[i] - b[i])),
    });
  }

  /// Whether the box comes from a detection a moment ago (with the detector on every
  /// frame): what must not lag behind the face, the secret witness, uses the guess else.
  pub fn fresh(&self) -> bool {
    self.face.is_some() && self.missed <= 2
  }

  /// The head: from the face box, or while there is none a guess from the top of the
  /// person mask (or the middle of the frame).
  pub fn head(&self, person: Option<&Gray>) -> Head {
    if let Some([x1, y1, x2, y2]) = self.face {
      return Head { cx: (x1 + x2) / 2.0, top: y1 - 0.55 * (y2 - y1), fw: x2 - x1, fh: y2 - y1 };
    }
    self.guess(person)
  }

  /// The head guessed from the top of the person mask (or the middle of the frame).
  pub fn guess(&self, person: Option<&Gray>) -> Head {
    let (w, h) = (self.w as f32, self.h as f32);
    if let Some(p) = person {
      let m = p.reduce(8);
      let rows: Vec<usize> = (0..m.h).filter(|&y| m.px[y * m.w..(y + 1) * m.w].iter().any(|&v| v > 128)).collect();
      if let Some(&r0) = rows.first() {
        let r = (r0 + 4).min(m.h - 1);
        let xs: Vec<usize> = (0..m.w).filter(|&x| m.px[r * m.w + x] > 128).collect();
        let cx = if xs.is_empty() { w / 2.0 } else { xs.iter().sum::<usize>() as f32 / xs.len() as f32 * 8.0 };
        return Head { cx, top: r0 as f32 * 8.0, fw: 0.13 * w, fh: 0.3 * h };
      }
    }
    Head { cx: w / 2.0, top: 0.15 * h, fw: 0.13 * w, fh: 0.3 * h }
  }
}
