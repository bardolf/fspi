//! matrix-cam-rs: the heavy path of optional/matrix-cam in Rust, as an experiment to
//! compare CPU and memory with the Python filter. Camera (MJPEG, mmap) -> person mask
//! (selfie segmentation, onnxruntime) -> blurred background -> green tint and Matrix rain
//! with glow -> I420 into the v4l2loopback device, all in one process (no ffmpeg).
//!
//! Like the Python filter it runs the camera only while an app reads the loopback device
//! (v4l2loopback's client usage event, plus 5 s); otherwise the device gets black frames
//! twice a second and the real camera is free. No effects menu: the rain is a flag.

mod img;
mod rain;
mod rng;
mod seg;
mod v4l2;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

static QUIT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
  QUIT.store(true, Ordering::SeqCst);
}

fn quitting() -> bool {
  QUIT.load(Ordering::SeqCst)
}

struct Args {
  input: Option<PathBuf>,
  output: Option<PathBuf>,
  label: String,
  w: usize,
  h: usize,
  fps: u32,
  font_size: usize,
  blur: f32,
  rain: bool,
  downpour_every: f32,
  mirror: bool,
  model: PathBuf,
  threads: usize,
  ort_spin: bool,
  ort_lib: Option<PathBuf>,
  stats: bool,
  seed: Option<u64>,
}

const USAGE: &str = "usage: matrix-cam-rs [-i CAMERA] [-o LOOPBACK] [--label L] [--size WxH] [--fps N]
  [--font-size N] [--blur R (0 = off)] [--rain] [--downpour-every S] [--no-mirror]
  [--model ONNX] [--threads N] [--ort-spin] [--ort-lib LIB] [--stats] [--seed N]";

fn parse_args() -> Result<Args> {
  let home = std::env::var("HOME").unwrap_or_default();
  let mut a = Args {
    input: None,
    output: None,
    label: "Matrix Cam".into(),
    w: 1280,
    h: 720,
    fps: 30,
    font_size: 18,
    blur: 12.0,
    rain: false,
    downpour_every: 0.0,
    mirror: true,
    model: PathBuf::from(home).join(".local/share/matrix-cam/selfie_segmentation_landscape.onnx"),
    threads: 2,
    ort_spin: false,
    ort_lib: None,
    stats: false,
    seed: None,
  };
  let mut it = std::env::args().skip(1);
  while let Some(k) = it.next() {
    let mut val = || it.next().ok_or_else(|| anyhow!("{k} needs a value\n{USAGE}"));
    match k.as_str() {
      "-i" | "--input" => a.input = Some(val()?.into()).filter(|p: &PathBuf| p.as_os_str() != "auto"),
      "-o" | "--output" => a.output = Some(val()?.into()).filter(|p: &PathBuf| p.as_os_str() != "auto"),
      "--label" => a.label = val()?,
      "--size" => {
        let v = val()?;
        let (w, h) = v.split_once('x').context("--size WxH")?;
        (a.w, a.h) = (w.parse()?, h.parse()?);
      }
      "--fps" => a.fps = val()?.parse()?,
      "--font-size" => a.font_size = val()?.parse()?,
      "--blur" => a.blur = val()?.parse()?,
      "--rain" => a.rain = true,
      "--downpour-every" => a.downpour_every = val()?.parse()?,
      "--no-mirror" => a.mirror = false,
      "--model" => a.model = val()?.into(),
      "--threads" => a.threads = val()?.parse()?,
      "--ort-spin" => a.ort_spin = true,
      "--ort-lib" => a.ort_lib = Some(val()?.into()),
      "--stats" => a.stats = true,
      "--seed" => a.seed = Some(val()?.parse()?),
      "-h" | "--help" => {
        println!("{USAGE}");
        std::process::exit(0);
      }
      _ => bail!("unknown option {k}\n{USAGE}"),
    }
  }
  if a.w % 4 != 0 || a.h % 4 != 0 {
    bail!("--size must be a multiple of 4 both ways");
  }
  Ok(a)
}

/// libonnxruntime: $ORT_DYLIB_PATH, the system library, or the one in Python's onnxruntime
/// package (what the Python filter uses, python3-onnxruntime).
fn find_ort(given: Option<&Path>) -> Option<PathBuf> {
  if let Some(p) = given {
    return Some(p.into());
  }
  if let Some(p) = std::env::var_os("ORT_DYLIB_PATH") {
    return Some(p.into());
  }
  let lib_in = |dir: &Path| -> Option<PathBuf> {
    let mut libs: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    libs.retain(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("libonnxruntime.so")));
    libs.sort();
    libs.pop()
  };
  for dir in ["/usr/lib64", "/usr/lib"] {
    if let Some(p) = lib_in(Path::new(dir)) {
      return Some(p);
    }
  }
  let mut pys: Vec<_> = std::fs::read_dir("/usr/lib64").ok()?.flatten().map(|e| e.path()).collect();
  pys.retain(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("python3")));
  pys.sort();
  pys.iter().rev().find_map(|py| lib_in(&py.join("site-packages/onnxruntime/capi")))
}

fn sd_notify(msg: &str) {
  use std::os::linux::net::SocketAddrExt;
  use std::os::unix::net::{SocketAddr, UnixDatagram};
  let Some(path) = std::env::var_os("NOTIFY_SOCKET") else { return };
  let path = path.to_string_lossy().into_owned();
  let addr = match path.strip_prefix('@') {
    Some(name) => SocketAddr::from_abstract_name(name.as_bytes()),
    None => SocketAddr::from_pathname(&path),
  };
  if let (Ok(sock), Ok(addr)) = (UnixDatagram::unbound(), addr) {
    let _ = sock.send_to_addr(msg.as_bytes(), &addr);
  }
}

/// One camera frame with the stage 1 work done on it, passed from the reader thread to
/// the main thread and back (the buffers are reused, never reallocated per frame).
struct Frame {
  rgb: Vec<u8>,
  mask: Vec<u8>, // seg::MW x seg::MH
  bg: Vec<u8>,   // w/4 x h/4, blurred
}

enum Msg {
  Frame(Frame),
  Fatal(String),
}

/// Running averages of where the time goes, for --stats (ms per frame).
#[derive(Default)]
struct Times {
  n: u32,
  t: [f64; 4],
}

impl Times {
  fn add(&mut self, parts: [f64; 4]) {
    self.n += 1;
    for (a, b) in self.t.iter_mut().zip(parts) {
      *a += b;
    }
  }
  fn take(&mut self, names: [&str; 4]) -> String {
    let n = f64::from(self.n.max(1));
    let s = names.iter().zip(self.t).map(|(k, v)| format!("{k} {:.2}", v / n)).collect::<Vec<_>>().join(", ");
    *self = Times::default();
    s
  }
}

fn ms(t: Instant) -> f64 {
  t.elapsed().as_secs_f64() * 1000.0
}

/// The camera and the effects run only while this says so.
struct Gate {
  viewers: Option<Arc<v4l2::Viewers>>,
  nread: AtomicU64,
}

impl Gate {
  fn wanted(&self) -> bool {
    self.viewers.as_ref().is_none_or(|v| v.watching()) || self.nread.load(Ordering::Relaxed) == 0
  }
}

/// The reader thread: camera, MJPEG decode, mirror, person mask, blurred background.
fn reader(args: &Args, input: &Path, env: &ort::environment::Environment, gate: &Gate, tx: SyncSender<Msg>, pool: Receiver<Frame>) {
  let (w, h) = (args.w, args.h);
  let (bw, bh) = (w / 4, h / 4);
  let fatal = |e: anyhow::Error| {
    let _ = tx.send(Msg::Fatal(format!("{e:#}")));
  };
  let mut segm = match seg::Segmenter::new(env, &args.model, args.threads, args.ort_spin) {
    Ok(s) => s,
    Err(e) => return fatal(e.context(format!("segmentation model {}", args.model.display()))),
  };
  let (mut sums, mut scratch) = (Vec::new(), img::Scratch::default());
  let mut times = Times::default();
  let mut t_report = Instant::now();
  let mut failing = false;
  loop {
    while !gate.wanted() && !quitting() {
      std::thread::sleep(Duration::from_millis(50));
    }
    if quitting() {
      return;
    }
    let start = gate.nread.load(Ordering::Relaxed);
    // None: nobody watching any more; the camera is closed when it goes out of scope
    let err = match v4l2::Camera::open(input, w as u32, h as u32, args.fps) {
      Err(e) => Some(e),
      Ok(mut cam) => loop {
        if !gate.wanted() || quitting() {
          break None;
        }
        let mut fr = pool.try_recv().unwrap_or_else(|_| Frame { rgb: vec![0; w * h * 3], mask: vec![0; seg::MW * seg::MH], bg: vec![0; bw * bh * 3] });
        let mut t0 = Instant::now(); // after the wait for the frame: decoding, not waiting
        match cam.frame(|jpeg| {
          t0 = Instant::now();
          img::decode_mjpeg(jpeg, &mut fr.rgb, w, h)
        }) {
          Ok(Some(Ok(()))) => {}
          Ok(_) => continue, // a broken frame from the camera: skip it
          Err(e) => break Some(e),
        }
        if args.mirror {
          img::mirror(&mut fr.rgb, w);
        }
        let t1 = Instant::now();
        if let Err(e) = segm.mask(&fr.rgb, w, h, &mut fr.mask) {
          return fatal(e);
        }
        let t2 = Instant::now();
        if args.blur > 0.0 {
          img::area_down::<3>(&fr.rgb, w, h, &mut fr.bg, bw, bh, &mut sums);
          img::gaussian_blur::<3>(&mut fr.bg, bw, bh, args.blur / 4.0, &mut scratch);
        }
        times.add([(t1 - t0).as_secs_f64() * 1e3, (t2 - t1).as_secs_f64() * 1e3, ms(t2), 0.0]);
        gate.nread.fetch_add(1, Ordering::Relaxed);
        if tx.send(Msg::Frame(fr)).is_err() {
          return;
        }
        if args.stats && t_report.elapsed() >= Duration::from_secs(5) {
          eprintln!("matrix-cam-rs: reader ms/frame: {}", times.take(["decode+mirror", "mask", "blur", "-"]));
          t_report = Instant::now();
        }
      },
    }; // the camera is dropped here: streaming stopped, device closed
    if quitting() {
      return;
    }
    let Some(err) = err else { continue };
    let read = gate.nread.load(Ordering::Relaxed);
    if read == 0 {
      return fatal(err.context(format!("no frames from {}", input.display())));
    }
    if read > start {
      failing = false;
    }
    if !failing {
      eprintln!("matrix-cam-rs: lost {} ({err:#}); trying again every 3 s", input.display());
    }
    failing = true;
    for _ in 0..60 {
      if quitting() {
        return;
      }
      std::thread::sleep(Duration::from_millis(50));
    }
  }
}

fn run(args: Args) -> Result<()> {
  let (w, h) = (args.w, args.h);
  let input = args.input.clone().unwrap_or_else(v4l2::find_camera);
  let output = match &args.output {
    Some(o) => o.clone(),
    None => v4l2::find_loopback(&args.label)
      .with_context(|| format!("no v4l2loopback device labelled '{}' (modprobe v4l2loopback card_label=...?)", args.label))?,
  };
  let lib = find_ort(args.ort_lib.as_deref()).context("no libonnxruntime (python3-onnxruntime, or --ort-lib)")?;
  let env = ort::init_from(&lib)
    .map_err(|e| anyhow!("loading {}: {e}", lib.display()))?
    .with_name("matrix-cam-rs")
    .build()
    .map_err(|e| anyhow!("onnxruntime: {e}"))?;

  let params = rain::Params::default();
  let mut ren = rain::Renderer::new(w, h, args.font_size, &params)?;
  let rng = args.seed.map(rng::Rng::new).unwrap_or_else(rng::Rng::from_time);
  let mut st = rain::State::new(ren.rows, ren.cols, ren.n_glyphs, args.fps as f32, rng);
  let mut composer = img::Composer::new(w, h, w / 4, h / 4, seg::MW, seg::MH);

  let mut sink = v4l2::Sink::open(&output, w as u32, h as u32)?;
  let viewers = match v4l2::Viewers::watch(&output) {
    Ok(v) => Some(v),
    Err(e) => {
      eprintln!("matrix-cam-rs: cannot tell when an app reads {} ({e:#}); the camera stays on", output.display());
      None
    }
  };
  eprintln!(
    "matrix-cam-rs: {} -> {} ({w}x{h}@{}, grid {}x{}, onnxruntime {}){}",
    input.display(),
    output.display(),
    args.fps,
    ren.cols,
    ren.rows,
    lib.display(),
    if viewers.is_some() { ", camera only while an app reads it" } else { "" }
  );
  let gate = Arc::new(Gate { viewers, nread: AtomicU64::new(0) });

  // SAFETY: the handler only stores to an atomic
  unsafe {
    libc::signal(libc::SIGTERM, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
    libc::signal(libc::SIGINT, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
  }

  let (tx, rx) = mpsc::sync_channel::<Msg>(2);
  let (pool_tx, pool_rx): (Sender<Frame>, Receiver<Frame>) = mpsc::channel();
  let result = std::thread::scope(|s| -> Result<()> {
    let reading = std::thread::Builder::new()
      .name("reader".into())
      .spawn_scoped(s, || reader(&args, &input, &env, &gate, tx, pool_rx))?;

    let (mut yuv, black) = (vec![0u8; w * h * 3 / 2], img::black_i420(w, h));
    let (mut n, mut idle, mut last_out) = (0u64, false, Instant::now());
    let mut last_burst = Instant::now();
    let mut times = Times::default();
    let mut t_report = Instant::now();
    let out = loop {
      if quitting() {
        break Ok(());
      }
      let watched = gate.wanted();
      let wait = if watched { Duration::from_secs(1) / args.fps } else { Duration::from_millis(500) };
      match rx.recv_timeout(wait) {
        Ok(Msg::Frame(mut fr)) => {
          idle = false;
          n += 1;
          let t0 = Instant::now();
          if args.downpour_every > 0.0 && last_burst.elapsed().as_secs_f32() >= args.downpour_every {
            st.trigger_burst();
            last_burst = Instant::now();
          }
          let tint = st.advance(&params, args.rain);
          if args.blur > 0.0 {
            composer.compose(&mut fr.rgb, &fr.mask, &fr.bg);
          }
          if tint > 0.01 {
            img::tint(&mut fr.rgb, tint);
          }
          let t1 = Instant::now();
          ren.overlay(&mut fr.rgb, &st);
          let t2 = Instant::now();
          img::to_i420(&fr.rgb, w, h, &mut yuv);
          let t3 = Instant::now();
          let _ = pool_tx.send(fr);
          if let Err(e) = sink.write(&yuv) {
            break Err(anyhow!("writing {}: {e}", output.display()));
          }
          last_out = Instant::now();
          times.add([(t1 - t0).as_secs_f64() * 1e3, (t2 - t1).as_secs_f64() * 1e3, (t3 - t2).as_secs_f64() * 1e3, ms(t3)]);
          if n == 1 {
            sd_notify("READY=1");
          }
          if args.stats && t_report.elapsed() >= Duration::from_secs(5) {
            eprintln!("matrix-cam-rs: main ms/frame: {}", times.take(["compose+tint", "rain", "i420", "write"]));
            t_report = Instant::now();
          }
        }
        Ok(Msg::Fatal(e)) => break Err(anyhow!(e)),
        // it also returns when a signal stops us, maybe before this loop sees QUIT
        Err(RecvTimeoutError::Disconnected) if quitting() => break Ok(()),
        Err(RecvTimeoutError::Disconnected) => break Err(anyhow!("the camera reader stopped")),
        Err(RecvTimeoutError::Timeout) => {
          // no camera frame: off (nobody watching), (re)starting, or lost
          if !watched && !idle {
            st.clear(); // nothing frozen now carries over into the next call
            idle = true;
          }
          // black frames meanwhile: twice a second while nobody watches, at the full rate
          // while an app waits for the camera, so a reader's first frame is never an old
          // picture and the timestamps run on without a gap
          if idle || (n > 0 && last_out.elapsed() >= Duration::from_millis(500)) {
            if let Err(e) = sink.write(&black) {
              break Err(anyhow!("writing {}: {e}", output.display()));
            }
            last_out = Instant::now();
          }
        }
      }
    };
    QUIT.store(true, Ordering::SeqCst); // the reader stops the camera and returns
    drop(rx); // ... also when it waits to hand over a frame
    let deadline = Instant::now() + Duration::from_secs(3);
    while !reading.is_finished() && Instant::now() < deadline {
      std::thread::sleep(Duration::from_millis(20));
    }
    if !reading.is_finished() {
      eprintln!("matrix-cam-rs: the camera reader did not stop");
      std::process::exit(1);
    }
    out
  });
  result
}

fn main() {
  let args = match parse_args() {
    Ok(a) => a,
    Err(e) => {
      eprintln!("matrix-cam-rs: {e:#}");
      std::process::exit(2);
    }
  };
  if let Err(e) = run(args) {
    eprintln!("matrix-cam-rs: {e:#}");
    std::process::exit(1);
  }
}

#[cfg(test)]
mod bench {
  use super::*;

  fn time(n: u32, mut f: impl FnMut()) -> f64 {
    f();
    let t = Instant::now();
    for _ in 0..n {
      f();
    }
    t.elapsed().as_secs_f64() * 1e3 / f64::from(n)
  }

  /// cargo test --release bench -- --ignored --nocapture: ms per step on a synthetic frame.
  #[test]
  #[ignore]
  fn steps() {
    let (w, h) = (1280, 720);
    let mut r = rng::Rng::new(1);
    let rgb: Vec<u8> = (0..w * h * 3).map(|_| r.below(256) as u8).collect();
    let (mut small, mut sums, mut sc) = (vec![0u8; 320 * 180 * 3], Vec::new(), img::Scratch::default());
    let mut seg_in = vec![0u8; seg::MW * seg::MH * 3];
    eprintln!("area_down -> 256x144   {:.2} ms", time(50, || img::area_down::<3>(&rgb, w, h, &mut seg_in, seg::MW, seg::MH, &mut sums)));
    eprintln!("area_down -> 320x180   {:.2} ms", time(50, || img::area_down::<3>(&rgb, w, h, &mut small, 320, 180, &mut sums)));
    eprintln!("gauss 320x180x3 s3     {:.2} ms", time(50, || img::gaussian_blur::<3>(&mut small, 320, 180, 3.0, &mut sc)));
    let mut mask = vec![0u8; seg::MW * seg::MH];
    for (i, m) in mask.iter_mut().enumerate() {
      *m = if (i % seg::MW) > 80 && (i % seg::MW) < 180 { 255 } else { 0 };
    }
    eprintln!("gauss 256x144 s1       {:.2} ms", time(50, || img::gaussian_blur::<1>(&mut mask, seg::MW, seg::MH, 1.0, &mut sc)));
    let mut comp = img::Composer::new(w, h, 320, 180, seg::MW, seg::MH);
    let mut frame = rgb.clone();
    eprintln!("compose                {:.2} ms", time(50, || comp.compose(&mut frame, &mask, &small)));
    eprintln!("tint                   {:.2} ms", time(50, || img::tint(&mut frame, 0.3)));
    let p = rain::Params::default();
    let mut ren = rain::Renderer::new(w, h, 18, &p).unwrap();
    let mut st = rain::State::new(ren.rows, ren.cols, ren.n_glyphs, 30.0, rng::Rng::new(2));
    for _ in 0..60 {
      st.advance(&p, true); // sparse ambient rain
    }
    eprintln!("rain sparse            {:.2} ms", time(50, || ren.overlay(&mut frame, &st)));
    st.trigger_burst();
    for _ in 0..45 {
      st.advance(&p, true);
    }
    eprintln!("rain downpour          {:.2} ms", time(50, || ren.overlay(&mut frame, &st)));
    eprintln!("rain advance           {:.3} ms", time(50, || {
      st.advance(&p, true);
    }));
    let mut yuv = vec![0u8; w * h * 3 / 2];
    eprintln!("to_i420                {:.2} ms", time(50, || img::to_i420(&frame, w, h, &mut yuv)));
  }
}
