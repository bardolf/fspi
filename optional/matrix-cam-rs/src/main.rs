//! matrix-cam-rs: the heavy path of optional/matrix-cam in Rust, as an experiment to
//! compare CPU and memory with the Python filter. Camera (MJPEG, mmap) -> person mask
//! (selfie segmentation, onnxruntime) -> blurred background -> green tint and Matrix rain
//! with glow -> I420 into the v4l2loopback device, all in one process (no ffmpeg).
//!
//! Like the Python filter it runs the camera only while an app reads the loopback device
//! (v4l2loopback's client usage event, plus 5 s); otherwise the device gets black frames
//! twice a second and the real camera is free. The effects and the menu are the Python
//! filter's (src/fx, src/pipeline.rs, src/control.rs): `matrix-cam menu|fx|clear` drives
//! either filter.
//!
//! For testing without a camera: `-i scene.ppm` (a still picture as the camera), `-o out.y4m`
//! (a video file instead of the loopback), `--frames N`, `--script 30:hyper,150:holo`
//! (menu commands at frame numbers).

// The effects' toolkit and the effects mirror PIL and the Python classes as a whole (every
// operation, every method), not just what is called right now.
#[allow(dead_code)]
mod canvas;
mod control;
#[allow(dead_code)]
mod draw;
mod face;
#[allow(dead_code)]
mod fx;
mod img;
mod pipeline;
mod rain;
mod rng;
mod seg;
#[cfg(test)]
mod testkit;
#[allow(dead_code)]
mod text;
mod v4l2;

use std::io::Write as _;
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
  rain_behind: bool,
  downpour_every: f32,
  mirror: bool,
  model: PathBuf,
  face_model: PathBuf,
  frames: u64,
  script: Vec<(u64, String)>,
  threads: usize,
  ort_spin: bool,
  ort_lib: Option<PathBuf>,
  stats: bool,
  seed: Option<u64>,
}

const USAGE: &str = "usage: matrix-cam-rs [-i CAMERA|still.ppm] [-o LOOPBACK|out.y4m] [--label L] [--size WxH]
  [--fps N] [--font-size N] [--blur R (0 = start with the blur off)] [--rain] [--rain-behind]
  [--downpour-every S] [--mirror] [--model ONNX] [--face-model ONNX] [--threads N]
  [--ort-spin] [--ort-lib LIB] [--stats] [--seed N] [--frames N] [--script FRAME:CMD,...]";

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
    mirror: false,
    model: PathBuf::from(&home).join(".local/share/matrix-cam/selfie_segmentation_landscape.onnx"),
    face_model: PathBuf::from(&home).join(".local/share/matrix-cam/ultraface-RFB-320.onnx"),
    rain_behind: false,
    frames: 0,
    script: Vec::new(),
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
      "--rain-behind" => a.rain_behind = true,
      "--face-model" => a.face_model = val()?.into(),
      "--frames" => a.frames = val()?.parse()?,
      "--script" => {
        for item in val()?.split(',') {
          let (n, cmd) = item.split_once(':').context("--script FRAME:CMD,...")?;
          a.script.push((n.trim().parse()?, cmd.trim().to_string()));
        }
      }
      "--downpour-every" => a.downpour_every = val()?.parse()?,
      // start mirrored (the menu's 🪞 switches it); --no-mirror: the default, still taken
      "--mirror" => a.mirror = true,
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
  if a.w % 4 != 0 || a.h % 4 != 0 || a.w < 160 || a.h < 120 {
    bail!("--size must be a multiple of 4 both ways, at least 160x120");
  }
  if !(1..=120).contains(&a.fps) {
    bail!("--fps must be 1 to 120");
  }
  if !(6..=a.h.min(a.w) / 8).contains(&a.font_size) {
    bail!("--font-size must be 6 to {} at this size", a.h.min(a.w) / 8);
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
    libs.sort_by_cached_key(|p| version_key(p));
    libs.pop()
  };
  for dir in ["/usr/lib64", "/usr/lib"] {
    if let Some(p) = lib_in(Path::new(dir)) {
      return Some(p);
    }
  }
  let mut pys: Vec<_> = std::fs::read_dir("/usr/lib64").ok()?.flatten().map(|e| e.path()).collect();
  pys.retain(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("python3")));
  pys.sort_by_cached_key(|p| version_key(p));
  pys.iter().rev().find_map(|py| lib_in(&py.join("site-packages/onnxruntime/capi")))
}

/// The numbers in a file name, for sorting by version: libonnxruntime.so.1.20.1 ->
/// [1, 20, 1], python3.13 -> [3, 13]; so .so.1.20 comes after .so.1.9, not before as
/// a plain string sort has it. The name itself breaks ties.
fn version_key(p: &Path) -> (Vec<u64>, String) {
  let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
  let nums = name.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap_or(u64::MAX)).collect();
  (nums, name)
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
  rgb: canvas::Rgb,
  mask: Vec<u8>, // seg::MW x seg::MH
  bg: Vec<u8>,   // w/4 x h/4, blurred (when has_bg)
  has_bg: bool,
  face: Option<[f32; 4]>,
}

/// What the main thread tells the reader, per frame.
#[derive(Default)]
struct Wants {
  blur: AtomicBool,
  face_every_frame: AtomicBool,
  /// the camera picture flipped left to right first (everything else is drawn on it, so
  /// the effects read the right way round either way)
  mirror: AtomicBool,
}

/// What the reader needs to know of the effects, from the main thread's fx.
fn publish_wants(wants: &Wants, fx: &pipeline::Effects) {
  wants.blur.store(fx.modes["blur"], Ordering::Relaxed);
  wants.mirror.store(fx.modes["mirror"], Ordering::Relaxed);
  wants.face_every_frame.store(fx.face_every_frame(), Ordering::Relaxed);
}

/// Where the frames come from: the camera, or a still picture (testing).
enum Source {
  Camera(v4l2::Camera),
  Still(canvas::Rgb, Instant, u64),
}

impl Source {
  fn open(input: &Path, w: usize, h: usize, fps: u32) -> Result<Source> {
    if input.extension().is_some_and(|e| e == "ppm") {
      let img = canvas::Rgb::load_pnm(input)?;
      return Ok(Source::Still(img.resize(w, h, canvas::Filter::Bilinear), Instant::now(), 0));
    }
    Ok(Source::Camera(v4l2::Camera::open(input, w as u32, h as u32, fps)?))
  }

  /// The next frame into rgb (or, with decode false, the next frame taken and dropped,
  /// so that the camera's queue does not age); Ok(Some(why)) for a broken frame (skip it).
  fn next(&mut self, rgb: &mut canvas::Rgb, fps: u32, t0: &mut Instant, decode: bool) -> Result<Option<String>> {
    match self {
      Source::Camera(cam) => match cam.frame(|jpeg| {
        *t0 = Instant::now(); // after the wait for the frame: decoding, not waiting
        if decode { img::decode_mjpeg(jpeg, &mut rgb.px, rgb.w, rgb.h) } else { Ok(()) }
      })? {
        Some(Ok(())) => Ok(None),
        Some(Err(e)) => Ok(Some(format!("{e:#}"))),
        None => Ok(Some("the driver marked it broken".into())),
      },
      Source::Still(img, start, n) => {
        // paced like a camera, so that time-based things (live backgrounds) behave
        *n += 1;
        let due = *start + Duration::from_secs_f64(*n as f64 / f64::from(fps));
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
          std::thread::sleep(wait);
        }
        *t0 = Instant::now();
        if decode {
          rgb.px.copy_from_slice(&img.px);
        }
        Ok(None)
      }
    }
  }
}

/// Where the frames go: the loopback device, or a Y4M video file (testing).
enum Out {
  Dev(v4l2::Sink),
  Y4m(std::io::BufWriter<std::fs::File>),
}

impl Out {
  fn open(path: &Path, w: usize, h: usize, fps: u32) -> Result<Out> {
    if path.extension().is_some_and(|e| e == "y4m") {
      let mut f = std::io::BufWriter::new(std::fs::File::create(path).with_context(|| path.display().to_string())?);
      write!(f, "YUV4MPEG2 W{w} H{h} F{fps}:1 Ip A1:1 C420jpeg\n")?;
      return Ok(Out::Y4m(f));
    }
    Ok(Out::Dev(v4l2::Sink::open(path, w as u32, h as u32)?))
  }

  fn write(&mut self, frame: &[u8]) -> std::io::Result<()> {
    match self {
      Out::Dev(s) => s.write(frame),
      Out::Y4m(f) => {
        f.write_all(b"FRAME\n")?;
        f.write_all(frame)
      }
    }
  }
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
  /// frames the reader has handed over that the main thread has not taken yet
  queued: AtomicU64,
}

impl Gate {
  fn wanted(&self) -> bool {
    self.viewers.as_ref().is_none_or(|v| v.watching()) || self.nread.load(Ordering::Relaxed) == 0
  }
}

/// The reader thread: camera, MJPEG decode, mirror, person mask, blurred background.
fn reader(
  args: &Args,
  input: &Path,
  env: &ort::environment::Environment,
  gate: &Gate,
  wants: &Wants,
  mut facedet: Option<face::FaceDetector>,
  tx: SyncSender<Msg>,
  pool: Receiver<Frame>,
) {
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
  // a frame taken from the pool and not handed over (a broken or dropped camera frame)
  let mut spare: Option<Frame> = None;
  let mut broken = 0u64;
  loop {
    while !gate.wanted() && !quitting() {
      std::thread::sleep(Duration::from_millis(50));
    }
    if quitting() {
      return;
    }
    let start = gate.nread.load(Ordering::Relaxed);
    // None: nobody watching any more; the camera is closed when it goes out of scope
    let blur_r = if args.blur > 0.0 { args.blur } else { 12.0 };
    let err = match Source::open(input, w, h, args.fps) {
      Err(e) => Some(e),
      Ok(mut src) => loop {
        if !gate.wanted() || quitting() {
          break None;
        }
        let mut fr = spare.take().or_else(|| pool.try_recv().ok()).unwrap_or_else(|| Frame {
          rgb: canvas::Rgb::new(w, h),
          mask: vec![0; seg::MW * seg::MH],
          bg: vec![0; bw * bh * 3],
          has_bg: false,
          face: None,
        });
        let mut t0 = Instant::now();
        // The main thread is behind (both slots of the channel full): this frame is taken
        // from the camera and dropped, without the work on it, so that what gets through is
        // always a fresh frame rather than one from the camera's queue of old ones.
        let behind = gate.queued.load(Ordering::Relaxed) >= 2;
        match src.next(&mut fr.rgb, args.fps, &mut t0, !behind) {
          Ok(None) if behind => {
            spare = Some(fr);
            continue;
          }
          Ok(None) => {}
          Ok(Some(why)) => {
            // a broken frame from the camera: skipped, and said (a camera that sends only
            // such frames would otherwise fail without a word)
            broken += 1;
            if broken == 1 || broken % 300 == 0 {
              eprintln!("matrix-cam-rs: broken frame from {} ({why}); {broken} so far", input.display());
            }
            spare = Some(fr);
            continue;
          }
          Err(e) => break Some(e),
        }
        if wants.mirror.load(Ordering::Relaxed) && matches!(src, Source::Camera(_)) {
          img::mirror(&mut fr.rgb.px, w);
        }
        let t1 = Instant::now();
        if let Err(e) = segm.mask(&fr.rgb.px, w, h, &mut fr.mask) {
          return fatal(e);
        }
        let t2 = Instant::now();
        // switched by the main thread; a frame late at worst
        fr.has_bg = wants.blur.load(Ordering::Relaxed);
        if fr.has_bg {
          img::area_down::<3>(&fr.rgb.px, w, h, &mut fr.bg, bw, bh, &mut sums);
          img::gaussian_blur::<3>(&mut fr.bg, bw, bh, blur_r / 4.0, &mut scratch);
        }
        let t3 = Instant::now();
        // every frame for the ship computer and the effects on the face, every third else
        let n = gate.nread.load(Ordering::Relaxed);
        fr.face = None;
        if let Some(fd) = facedet.as_mut().filter(|_| wants.face_every_frame.load(Ordering::Relaxed) || n % 3 == 0) {
          match fd.detect(&fr.rgb) {
            Ok(f) => fr.face = f,
            Err(e) => {
              eprintln!("matrix-cam-rs: face detection off ({e:#})");
              facedet = None;
            }
          }
        }
        times.add([(t1 - t0).as_secs_f64() * 1e3, (t2 - t1).as_secs_f64() * 1e3, (t3 - t2).as_secs_f64() * 1e3, ms(t3)]);
        gate.nread.fetch_add(1, Ordering::Relaxed);
        gate.queued.fetch_add(1, Ordering::Relaxed);
        if tx.send(Msg::Frame(fr)).is_err() {
          return;
        }
        if args.stats && t_report.elapsed() >= Duration::from_secs(5) {
          eprintln!("matrix-cam-rs: reader ms/frame: {}", times.take(["decode+mirror", "mask", "blur", "face"]));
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
  let pidf = control::runtime_path("matrix-cam.pid");
  if let Some(pid) = control::running_pid(&pidf) {
    // a second filter would take over the PID file and the command FIFO, and remove them
    // on its way out — the first one would be left without a menu
    bail!("already running (pid {pid}); stop it first: matrix-cam off");
  }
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
  let facedet = match face::FaceDetector::new(&env, &args.face_model, args.threads, args.ort_spin) {
    Ok(f) => Some(f),
    Err(e) => {
      // the rest works, the ship computer is not offered
      eprintln!("matrix-cam-rs: face detection off ({}: {e:#})", args.face_model.display());
      None
    }
  };

  let mut rng = args.seed.map(rng::Rng::new).unwrap_or_else(rng::Rng::from_time);
  let mut fx = pipeline::Effects::new(w, h, args.fps as f32, args.font_size, rng.fork(), args.blur > 0.0, args.rain, args.rain_behind, facedet.is_some())?;
  fx.modes.insert("mirror", args.mirror);
  let wants = Wants::default();
  // before the reader thread starts: it must not take a first frame with blur off
  // while the options say on
  publish_wants(&wants, &fx);

  let mut sink = Out::open(&output, w, h, args.fps)?;
  let viewers = if output.starts_with("/dev/") {
    match v4l2::Viewers::watch(&output) {
      Ok(v) => Some(v),
      Err(e) => {
        eprintln!("matrix-cam-rs: cannot tell when an app reads {} ({e:#}); the camera stays on", output.display());
        None
      }
    }
  } else {
    None
  };
  eprintln!(
    "matrix-cam-rs: {} -> {} ({w}x{h}@{}, onnxruntime {}){}",
    input.display(),
    output.display(),
    args.fps,
    lib.display(),
    if viewers.is_some() { ", camera only while an app reads it" } else { "" }
  );
  let gate = Arc::new(Gate { viewers, nread: AtomicU64::new(0), queued: AtomicU64::new(0) });

  // SAFETY: the handler only stores to an atomic
  unsafe {
    libc::signal(libc::SIGTERM, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
    libc::signal(libc::SIGINT, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
  }

  // Runtime control: the PID file, the command FIFO, the menu file (as the Python filter).
  // Commands are applied at the start of a frame, so effects never change halfway through one.
  let (fifo, menu) = (control::runtime_path("matrix-cam.cmd"), control::runtime_path("matrix-cam.menu"));
  let (cmd_tx, cmd_rx) = mpsc::channel::<String>();
  let control_ok = std::fs::write(&pidf, format!("{}\n", std::process::id()))
    .and_then(|()| control::read_commands(&fifo, cmd_tx))
    .and_then(|()| control::write_menu(&menu, &fx.modes, &fx.hidden));
  if let Err(e) = control_ok {
    eprintln!("matrix-cam-rs: no runtime control ({e}); the menu will not reach this instance");
  }
  // A panic aborts the process (Cargo.toml): a thread that died must not leave the other
  // one running without a picture or a menu. The control files go with it.
  {
    let (pidf, fifo, menu) = (pidf.clone(), fifo.clone(), menu.clone());
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
      default(info);
      remove_control_files(&pidf, &fifo, &menu);
      // Out now, with a plain exit status, before panic = "abort" raises SIGABRT: a core
      // dump would keep recent camera frames on disk (systemd-coredump). _exit, not
      // exit: no atexit handlers (onnxruntime's) while the other thread still runs.
      // SAFETY: _exit only ends the process
      unsafe { libc::_exit(101) }
    }));
  }
  let apply_commands = |fx: &mut pipeline::Effects, script: Option<u64>| -> bool {
    let (mut ran, mut changed) = (false, false);
    let scripted = script.into_iter().flat_map(|n| args.script.iter().filter(move |(k, _)| *k == n).map(|(_, c)| c.clone()));
    for cmd in cmd_rx.try_iter().chain(scripted) {
      changed |= fx.run(&cmd);
      ran = true;
    }
    if changed {
      if let Err(e) = control::write_menu(&menu, &fx.modes, &fx.hidden) {
        eprintln!("matrix-cam-rs: cannot update {} ({e})", menu.display());
      }
    }
    ran
  };

  let (tx, rx) = mpsc::sync_channel::<Msg>(2);
  let (pool_tx, pool_rx): (Sender<Frame>, Receiver<Frame>) = mpsc::channel();
  let result = std::thread::scope(|s| -> Result<()> {
    let reading = std::thread::Builder::new()
      .name("reader".into())
      .spawn_scoped(s, || reader(&args, &input, &env, &gate, &wants, facedet, tx, pool_rx))?;

    let (mut yuv, black) = (vec![0u8; w * h * 3 / 2], img::black_i420(w, h));
    let (mut n, mut idle, mut last_out) = (0u64, false, Instant::now());
    let mut last_burst = Instant::now();
    let mut times = Times::default();
    let mut t_report = Instant::now();
    let out = loop {
      if quitting() {
        break Ok(());
      }
      publish_wants(&wants, &fx);
      let watched = gate.wanted();
      let wait = if watched { Duration::from_secs(1) / args.fps } else { Duration::from_millis(500) };
      match rx.recv_timeout(wait) {
        Ok(Msg::Frame(mut fr)) => {
          gate.queued.fetch_sub(1, Ordering::Relaxed);
          idle = false;
          n += 1;
          let t0 = Instant::now();
          apply_commands(&mut fx, Some(n));
          if args.downpour_every > 0.0 && last_burst.elapsed().as_secs_f32() >= args.downpour_every {
            fx.st.trigger_burst();
            last_burst = Instant::now();
          }
          fx.frame(pipeline::Input { img: &mut fr.rgb, mask: &fr.mask, bg: fr.has_bg.then_some(&fr.bg[..]), face: fr.face });
          let t1 = Instant::now();
          img::to_i420(&fr.rgb.px, w, h, &mut yuv);
          fx.output(&mut yuv); // déjà vu: last, it replays what was sent
          let t2 = Instant::now();
          let _ = pool_tx.send(fr);
          if let Err(e) = sink.write(&yuv) {
            break Err(anyhow!("writing {}: {e}", output.display()));
          }
          last_out = Instant::now();
          times.add([(t1 - t0).as_secs_f64() * 1e3, (t2 - t1).as_secs_f64() * 1e3, ms(t2), 0.0]);
          if n == 1 {
            sd_notify("READY=1");
          }
          if args.stats && t_report.elapsed() >= Duration::from_secs(5) {
            eprintln!("matrix-cam-rs: main ms/frame: {}", times.take(["effects", "i420+dejavu", "write", "-"]));
            t_report = Instant::now();
          }
          if args.frames > 0 && n >= args.frames {
            break Ok(());
          }
        }
        Ok(Msg::Fatal(e)) => break Err(anyhow!(e)),
        // it also returns when a signal stops us, maybe before this loop sees QUIT
        Err(RecvTimeoutError::Disconnected) if quitting() => break Ok(()),
        Err(RecvTimeoutError::Disconnected) => break Err(anyhow!("the camera reader stopped")),
        Err(RecvTimeoutError::Timeout) => {
          // no camera frame: off (nobody watching), (re)starting, or lost
          let ran = apply_commands(&mut fx, None); // the menu works meanwhile too
          // Nothing carries over into the next call, maybe hours later: neither what was
          // still running when the last app left (frozen since; déjà vu's frames included),
          // nor a stamp or fireworks picked from the menu meanwhile, which nobody saw.
          // Modes stay on.
          if !watched && !idle {
            fx.idle(); // no webcam stream for nobody; the next frame brings it back
            fx.stop_effects();
            idle = true;
          } else if idle && ran {
            fx.stop_effects();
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
      remove_control_files(&pidf, &fifo, &menu);
      std::process::exit(1);
    }
    out
  });
  fx.idle(); // stops the live background's processes
  if let Out::Y4m(f) = &mut sink {
    let _ = f.flush();
  }
  remove_control_files(&pidf, &fifo, &menu);
  result
}

/// The PID file, the command FIFO and the menu file gone, if the PID file is ours.
fn remove_control_files(pidf: &Path, fifo: &Path, menu: &Path) {
  if std::fs::read_to_string(pidf).is_ok_and(|p| p.trim() == std::process::id().to_string()) {
    for f in [fifo, menu, pidf] {
      let _ = std::fs::remove_file(f);
    }
  }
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
mod tests {
  use super::*;

  #[test]
  fn ort_versions_sort_numerically() {
    let mut libs: Vec<PathBuf> = ["libonnxruntime.so.1.20.1", "libonnxruntime.so", "libonnxruntime.so.1.9.0", "libonnxruntime.so.1"]
      .iter()
      .map(|n| Path::new("/usr/lib64").join(n))
      .collect();
    libs.sort_by_cached_key(|p| version_key(p));
    assert_eq!(libs.last().unwrap().file_name().unwrap(), "libonnxruntime.so.1.20.1");
    let mut pys = vec![PathBuf::from("python3.13"), PathBuf::from("python3.9"), PathBuf::from("python3")];
    pys.sort_by_cached_key(|p| version_key(p));
    assert_eq!(pys, [PathBuf::from("python3"), PathBuf::from("python3.9"), PathBuf::from("python3.13")]);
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
