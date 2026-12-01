//! The few V4L2 ioctls matrix-cam needs, by hand (no bindgen, so no clang to build it):
//! MJPEG capture from the real camera through mmap buffers, frames written to the
//! v4l2loopback device, and v4l2loopback's client usage event. Struct layouts are the
//! kernel's on 64-bit Linux, checked by the size assertions below.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

const fn ioc(dir: u32, nr: u32, size: usize) -> libc::c_ulong {
  ((dir << 30) | ((size as u32) << 16) | ((b'V' as u32) << 8) | nr) as libc::c_ulong
}
const WR: u32 = 1; // _IOC_WRITE: from user space to the kernel
const RD: u32 = 2; // _IOC_READ

pub const fn fourcc(s: &[u8; 4]) -> u32 {
  u32::from_le_bytes(*s)
}
pub const MJPG: u32 = fourcc(b"MJPG");
pub const YU12: u32 = fourcc(b"YU12"); // I420, what ffmpeg's yuv420p is
const BUF_CAPTURE: u32 = 1;
const BUF_OUTPUT: u32 = 2;
const MEMORY_MMAP: u32 = 1;
const FIELD_NONE: u32 = 1;
const BUF_FLAG_ERROR: u32 = 0x40;
// v4l2loopback's own event (V4L2_EVENT_PRIVATE_START + 0x08E00000 + 1): its count is 1
// while an app streams from the device, 0 when none does
const EVENT_CLIENT_USAGE: u32 = 0x0800_0000 + 0x08E0_0000 + 1;
const EVENT_SUB_FL_SEND_INITIAL: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct PixFormat {
  width: u32,
  height: u32,
  pixelformat: u32,
  field: u32,
  bytesperline: u32,
  sizeimage: u32,
  colorspace: u32,
  priv_: u32,
  flags: u32,
  ycbcr_enc: u32,
  quantization: u32,
  xfer_func: u32,
}

#[repr(C)]
struct Format {
  type_: u32,
  _pad: u32, // the union holds pointers (v4l2_window): 8-aligned
  pix: PixFormat,
  _rest: [u8; 152],
}

#[repr(C)]
struct RequestBuffers {
  count: u32,
  type_: u32,
  memory: u32,
  capabilities: u32,
  flags: u8,
  _reserved: [u8; 3],
}

#[repr(C)]
struct Buffer {
  index: u32,
  type_: u32,
  bytesused: u32,
  flags: u32,
  field: u32,
  timestamp: [i64; 2], // struct timeval
  timecode: [u32; 4],
  sequence: u32,
  memory: u32,
  offset: u64, // union m: the mmap offset for MEMORY_MMAP (its low half on little-endian)
  length: u32,
  _reserved2: u32,
  _request_fd: u32,
}

#[repr(C)]
struct StreamParm {
  type_: u32,
  capability: u32,
  capturemode: u32,
  num: u32, // timeperframe
  den: u32,
  extendedmode: u32,
  readbuffers: u32,
  _reserved: [u32; 4],
  _rest: [u8; 160],
}

#[repr(C)]
struct FmtDesc {
  index: u32,
  type_: u32,
  flags: u32,
  description: [u8; 32],
  pixelformat: u32,
  mbus_code: u32,
  _reserved: [u32; 3],
}

#[repr(C)]
struct EventSubscription {
  type_: u32,
  id: u32,
  flags: u32,
  _reserved: [u32; 5],
}

#[repr(C)]
struct Event {
  type_: u32,
  u: [u64; 8], // 8-aligned union of 64 bytes; client usage: count in the first u32
  pending: u32,
  sequence: u32,
  timestamp: [i64; 2],
  id: u32,
  _reserved: [u32; 8],
}

const _: () = assert!(size_of::<Format>() == 208);
const _: () = assert!(size_of::<RequestBuffers>() == 20);
const _: () = assert!(size_of::<Buffer>() == 88);
const _: () = assert!(size_of::<StreamParm>() == 204);
const _: () = assert!(size_of::<FmtDesc>() == 64);
const _: () = assert!(size_of::<EventSubscription>() == 32);
const _: () = assert!(size_of::<Event>() == 136);

const VIDIOC_ENUM_FMT: libc::c_ulong = ioc(RD | WR, 2, size_of::<FmtDesc>());
const VIDIOC_S_FMT: libc::c_ulong = ioc(RD | WR, 5, size_of::<Format>());
const VIDIOC_REQBUFS: libc::c_ulong = ioc(RD | WR, 8, size_of::<RequestBuffers>());
const VIDIOC_QUERYBUF: libc::c_ulong = ioc(RD | WR, 9, size_of::<Buffer>());
const VIDIOC_QBUF: libc::c_ulong = ioc(RD | WR, 15, size_of::<Buffer>());
const VIDIOC_DQBUF: libc::c_ulong = ioc(RD | WR, 17, size_of::<Buffer>());
const VIDIOC_STREAMON: libc::c_ulong = ioc(WR, 18, size_of::<i32>());
const VIDIOC_STREAMOFF: libc::c_ulong = ioc(WR, 19, size_of::<i32>());
const VIDIOC_S_PARM: libc::c_ulong = ioc(RD | WR, 22, size_of::<StreamParm>());
const VIDIOC_DQEVENT: libc::c_ulong = ioc(RD, 89, size_of::<Event>());
const VIDIOC_SUBSCRIBE_EVENT: libc::c_ulong = ioc(WR, 90, size_of::<EventSubscription>());

fn zero<T>() -> T {
  // SAFETY: only used for the plain-old-data ioctl structs above, all-zero is valid for them
  unsafe { zeroed() }
}

fn xioctl<T>(fd: RawFd, req: libc::c_ulong, arg: &mut T) -> io::Result<()> {
  loop {
    // SAFETY: arg is a live, exclusively borrowed struct of the size encoded in req
    if unsafe { libc::ioctl(fd, req, arg as *mut T) } != -1 {
      return Ok(());
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() != Some(libc::EINTR) {
      return Err(e);
    }
  }
}

fn open_dev(path: &Path, nonblock: bool) -> io::Result<File> {
  OpenOptions::new()
    .read(true)
    .write(true)
    .custom_flags(if nonblock { libc::O_NONBLOCK } else { 0 })
    .open(path)
}

/// Whether the device offers MJPEG capture (asking does not take the camera).
pub fn does_mjpeg(path: &Path) -> bool {
  let Ok(f) = open_dev(path, true) else { return false };
  (0..64).any(|i| {
    let mut d: FmtDesc = zero();
    d.index = i;
    d.type_ = BUF_CAPTURE;
    xioctl(f.as_raw_fd(), VIDIOC_ENUM_FMT, &mut d).is_ok() && d.pixelformat == MJPG
  })
}

/// The first real camera that does MJPEG, as its /dev/v4l/by-path link: an RGB and an IR
/// interface of a built-in camera share a serial, so their by-id links collide, and the
/// /dev/videoN number can change on a replug or a resume while the USB path does not.
pub fn find_camera() -> PathBuf {
  let mut links: Vec<PathBuf> = std::fs::read_dir("/dev/v4l/by-path")
    .map(|d| d.flatten().map(|e| e.path()).collect())
    .unwrap_or_default();
  links.retain(|p| p.to_string_lossy().ends_with("-video-index0"));
  links.sort();
  let mut seen = Vec::new();
  links.retain(|p| {
    let node = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
    let new = !seen.contains(&node);
    seen.push(node);
    new // usb- and usbv2- links to the same node: one
  });
  links
    .iter()
    .find(|p| does_mjpeg(p))
    .or(links.first())
    .cloned()
    .unwrap_or_else(|| PathBuf::from("/dev/video0"))
}

/// The v4l2loopback device with this card_label.
pub fn find_loopback(label: &str) -> Option<PathBuf> {
  let mut devs: Vec<_> = std::fs::read_dir("/sys/class/video4linux").ok()?.flatten().collect();
  devs.sort_by_key(|e| e.file_name());
  devs.into_iter().find_map(|e| {
    let name = std::fs::read_to_string(e.path().join("name")).ok()?;
    (name.trim() == label).then(|| PathBuf::from("/dev").join(e.file_name()))
  })
}

/// The real camera, streaming MJPEG into mmap'ed buffers; stops and releases it on drop.
pub struct Camera {
  file: File,
  maps: Vec<(*mut libc::c_void, usize)>,
}

// SAFETY: the mappings belong to this Camera alone and are only touched through &mut self
unsafe impl Send for Camera {}

impl Camera {
  pub fn open(path: &Path, w: u32, h: u32, fps: u32) -> Result<Camera> {
    let file = open_dev(path, true).with_context(|| format!("cannot open {}", path.display()))?;
    let fd = file.as_raw_fd();
    let mut f: Format = zero();
    f.type_ = BUF_CAPTURE;
    f.pix.width = w;
    f.pix.height = h;
    f.pix.pixelformat = MJPG;
    xioctl(fd, VIDIOC_S_FMT, &mut f).context("VIDIOC_S_FMT")?;
    if f.pix.pixelformat != MJPG || f.pix.width != w || f.pix.height != h {
      bail!("{} gives {}x{}, not {w}x{h} MJPEG", path.display(), f.pix.width, f.pix.height);
    }
    let mut p: StreamParm = zero();
    p.type_ = BUF_CAPTURE;
    p.num = 1;
    p.den = fps;
    let _ = xioctl(fd, VIDIOC_S_PARM, &mut p); // best effort, as ffmpeg's -framerate
    let mut rb: RequestBuffers = zero();
    rb.count = 4;
    rb.type_ = BUF_CAPTURE;
    rb.memory = MEMORY_MMAP;
    xioctl(fd, VIDIOC_REQBUFS, &mut rb).context("VIDIOC_REQBUFS")?;
    let mut cam = Camera { file, maps: Vec::new() };
    for i in 0..rb.count {
      let mut b: Buffer = zero();
      b.index = i;
      b.type_ = BUF_CAPTURE;
      b.memory = MEMORY_MMAP;
      xioctl(fd, VIDIOC_QUERYBUF, &mut b).context("VIDIOC_QUERYBUF")?;
      // SAFETY: a fresh shared mapping of the driver buffer the kernel just described
      let ptr = unsafe {
        libc::mmap(
          std::ptr::null_mut(),
          b.length as usize,
          libc::PROT_READ | libc::PROT_WRITE,
          libc::MAP_SHARED,
          fd,
          b.offset as libc::off_t,
        )
      };
      if ptr == libc::MAP_FAILED {
        bail!("mmap: {}", io::Error::last_os_error());
      }
      cam.maps.push((ptr, b.length as usize));
      xioctl(fd, VIDIOC_QBUF, &mut b).context("VIDIOC_QBUF")?;
    }
    let mut t = BUF_CAPTURE as i32;
    xioctl(fd, VIDIOC_STREAMON, &mut t).context("VIDIOC_STREAMON")?;
    Ok(cam)
  }

  /// Waits for the next frame and hands its JPEG to f; None for a frame the driver marks
  /// broken. A camera that stops without an error is lost after 2 s, not waited for forever.
  /// A wake-up without a frame (poll interrupted by a signal, DQBUF finding no buffer done
  /// on the non-blocking device) just waits on.
  pub fn frame<R>(&mut self, f: impl FnOnce(&[u8]) -> R) -> Result<Option<R>> {
    let fd = self.file.as_raw_fd();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut b: Buffer;
    loop {
      let left = deadline.saturating_duration_since(Instant::now());
      let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
      // SAFETY: one valid pollfd
      match unsafe { libc::poll(&mut pfd, 1, left.as_millis() as libc::c_int) } {
        0 => bail!("no frame for 2 s"),
        n if n < 0 => {
          let e = io::Error::last_os_error();
          if e.kind() == io::ErrorKind::Interrupted {
            continue;
          }
          return Err(e.into());
        }
        _ => {}
      }
      b = zero();
      b.type_ = BUF_CAPTURE;
      b.memory = MEMORY_MMAP;
      match xioctl(fd, VIDIOC_DQBUF, &mut b) {
        Ok(_) => break,
        Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => continue,
        Err(e) => return Err(anyhow::Error::from(e).context("VIDIOC_DQBUF")),
      }
    }
    let (ptr, len) = self.maps[b.index as usize];
    let r = (b.flags & BUF_FLAG_ERROR == 0).then(|| {
      // SAFETY: the buffer is dequeued, so the driver does not write it until the QBUF below
      f(unsafe { std::slice::from_raw_parts(ptr as *const u8, (b.bytesused as usize).min(len)) })
    });
    xioctl(fd, VIDIOC_QBUF, &mut b).context("VIDIOC_QBUF")?;
    Ok(r)
  }
}

impl Drop for Camera {
  fn drop(&mut self) {
    let mut t = BUF_CAPTURE as i32;
    let _ = xioctl(self.file.as_raw_fd(), VIDIOC_STREAMOFF, &mut t);
    for &(ptr, len) in &self.maps {
      // SAFETY: mapped in open() and not used after this
      unsafe { libc::munmap(ptr, len) };
    }
  }
}

/// The v4l2loopback device, fed I420 frames with write(), like ffmpeg's v4l2 output.
pub struct Sink {
  file: File,
}

impl Sink {
  pub fn open(path: &Path, w: u32, h: u32) -> Result<Sink> {
    let file = open_dev(path, false).with_context(|| format!("cannot open {}", path.display()))?;
    let mut f: Format = zero();
    f.type_ = BUF_OUTPUT;
    f.pix.width = w;
    f.pix.height = h;
    f.pix.pixelformat = YU12;
    f.pix.field = FIELD_NONE;
    f.pix.bytesperline = w;
    f.pix.sizeimage = w * h * 3 / 2;
    xioctl(file.as_raw_fd(), VIDIOC_S_FMT, &mut f).context("VIDIOC_S_FMT on the loopback")?;
    if f.pix.pixelformat != YU12 || f.pix.width != w || f.pix.height != h {
      bail!("{} refuses {w}x{h} I420", path.display());
    }
    Ok(Sink { file })
  }

  pub fn write(&mut self, frame: &[u8]) -> io::Result<()> {
    self.file.write_all(frame)
  }
}

/// Whether an app is reading the loopback device, from v4l2loopback's client usage event.
pub struct Viewers {
  count: AtomicU32,
  left_ms: AtomicU64, // when the last app stopped (0: the start, so the first LINGER counts too)
  t0: Instant,
}

impl Viewers {
  pub const LINGER_MS: u64 = 5000; // keep going after the last app stops (a call switching resolution)

  pub fn watch(path: &Path) -> Result<Arc<Viewers>> {
    let file = open_dev(path, true)?; // neither a reader nor a writer of frames
    let mut s: EventSubscription = zero();
    s.type_ = EVENT_CLIENT_USAGE;
    s.flags = EVENT_SUB_FL_SEND_INITIAL;
    xioctl(file.as_raw_fd(), VIDIOC_SUBSCRIBE_EVENT, &mut s).context("VIDIOC_SUBSCRIBE_EVENT")?;
    let v = Arc::new(Viewers { count: AtomicU32::new(0), left_ms: AtomicU64::new(0), t0: Instant::now() });
    let v2 = v.clone();
    std::thread::Builder::new().name("viewers".into()).spawn(move || v2.run(file))?;
    Ok(v)
  }

  fn now_ms(&self) -> u64 {
    self.t0.elapsed().as_millis() as u64
  }

  pub fn watching(&self) -> bool {
    self.count.load(Ordering::Relaxed) > 0 || self.now_ms() < self.left_ms.load(Ordering::Relaxed) + Self::LINGER_MS
  }

  fn run(&self, file: File) {
    let fd = file.as_raw_fd();
    loop {
      let mut pfd = libc::pollfd { fd, events: libc::POLLPRI, revents: 0 };
      // SAFETY: one valid pollfd
      if unsafe { libc::poll(&mut pfd, 1, -1) } < 0 {
        if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
          continue;
        }
        pfd.revents = libc::POLLERR;
      }
      if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
        eprintln!("matrix-cam-rs: lost the loopback client events; the camera stays on");
        self.count.store(1, Ordering::Relaxed);
        return;
      }
      loop {
        let mut ev: Event = zero();
        if xioctl(fd, VIDIOC_DQEVENT, &mut ev).is_err() {
          break; // ENOENT: no more queued
        }
        if ev.type_ == EVENT_CLIENT_USAGE {
          let count = ev.u[0] as u32;
          if count == 0 && self.count.load(Ordering::Relaxed) > 0 {
            self.left_ms.store(self.now_ms(), Ordering::Relaxed);
          }
          self.count.store(count, Ordering::Relaxed);
        }
      }
    }
  }
}
