//! Person mask from MediaPipe selfie segmentation (landscape 144x256, ONNX), the same
//! model file and post-processing as the Python filter's Segmenter.

use std::path::Path;

use anyhow::{Result, anyhow, bail};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::TensorRef;

use crate::img::{Scratch, area_down, gaussian_blur};

pub const MW: usize = 256;
pub const MH: usize = 144;

fn oe(e: impl std::fmt::Display) -> anyhow::Error {
  anyhow!("onnxruntime: {e}")
}

pub struct Segmenter {
  sess: Session,
  input: String,
  small: Vec<u8>,
  sums: Vec<u32>,
  x: Vec<f32>,
  prev: Option<Vec<f32>>,
  scratch: Scratch,
}

impl Segmenter {
  /// spin: onnxruntime's default, its threads busy-wait a while after each run. Off here:
  /// at 30 runs a second that busy-waiting alone cost ~65 % of a core (measured).
  pub fn new(env: &Environment, model: &Path, threads: usize, spin: bool) -> Result<Segmenter> {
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
    let input = sess.inputs().first().ok_or_else(|| anyhow!("segmentation model has no inputs"))?.name().to_string();
    if sess.outputs().is_empty() {
      bail!("segmentation model has no outputs");
    }
    Ok(Segmenter { sess, input, small: vec![0; MW * MH * 3], sums: Vec::new(), x: vec![0.0; 3 * MW * MH], prev: None, scratch: Scratch::default() })
  }

  /// The mask at model size into out (MW x MH): 255 = person, 0 = background.
  pub fn mask(&mut self, rgb: &[u8], w: usize, h: usize, out: &mut [u8]) -> Result<()> {
    area_down::<3>(rgb, w, h, &mut self.small, MW, MH, &mut self.sums);
    let plane = MW * MH;
    for (i, px) in self.small.chunks_exact(3).enumerate() {
      for c in 0..3 {
        self.x[c * plane + i] = f32::from(px[c]) * (1.0 / 255.0); // NCHW
      }
    }
    let t = TensorRef::from_array_view(([1usize, 3, MH, MW], &self.x[..])).map_err(oe)?;
    let outputs = self.sess.run(ort::inputs![self.input.as_str() => t]).map_err(oe)?;
    if outputs.len() == 0 {
      bail!("segmentation model gave no output");
    }
    let (_, a) = outputs[0].try_extract_tensor::<f32>().map_err(oe)?;
    if a.len() != plane {
      bail!("segmentation output has {} values, not {plane}", a.len());
    }
    // light temporal smoothing against edge flicker, then a contrast curve that trims
    // the soft halo the model leaves around hair and shoulders
    let prev = self.prev.get_or_insert_with(|| a.to_vec());
    for ((p, &v), o) in prev.iter_mut().zip(a).zip(out.iter_mut()) {
      *p = *p * 0.35 + v * 0.65;
      *o = (((*p - 0.25) * 2.0).clamp(0.0, 1.0) * 255.0) as u8;
    }
    gaussian_blur::<1>(out, MW, MH, 1.0, &mut self.scratch);
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// MATRIX_CAM_JPEG=frame.jpg MATRIX_CAM_MASK=out.pgm: the mask of one (mirrored) camera
  /// frame, to compare with the Python filter's.
  #[test]
  fn mask_of_frame() {
    let (Ok(jpeg), Ok(out)) = (std::env::var("MATRIX_CAM_JPEG"), std::env::var("MATRIX_CAM_MASK")) else { return };
    let lib = crate::find_ort(None).expect("libonnxruntime");
    let env = ort::init_from(&lib).unwrap().build().unwrap();
    let home = std::env::var("HOME").unwrap();
    let model = Path::new(&home).join(".local/share/matrix-cam/selfie_segmentation_landscape.onnx");
    let mut s = Segmenter::new(&env, &model, 2, true).unwrap();
    let mut rgb = vec![0u8; 1280 * 720 * 3];
    crate::img::decode_mjpeg(&std::fs::read(jpeg).unwrap(), &mut rgb, 1280, 720).unwrap();
    crate::img::mirror(&mut rgb, 1280);
    let mut m = vec![0u8; MW * MH];
    s.mask(&rgb, 1280, 720, &mut m).unwrap();
    let mut pgm = format!("P5 {MW} {MH} 255\n").into_bytes();
    pgm.extend_from_slice(&m);
    std::fs::write(out, pgm).unwrap();
  }
}
