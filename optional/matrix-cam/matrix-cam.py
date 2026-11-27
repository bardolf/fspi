#!/usr/bin/env python3
"""matrix-cam: webcam with an occasional Matrix "digital rain" overlay, as a virtual camera.

  ffmpeg (camera, MJPEG decode) --rgb24--> numpy/PIL effect --rgb24--> ffmpeg --> v4l2loopback

Deployed by optional/matrix-cam/setup.sh, which loads v4l2loopback as a "Matrix Cam"
device. Normally started with `matrix-cam on` (the on-demand user unit matrix-cam.service,
Type=notify, READY after the first frame reaches the loopback), but running this script
directly in a terminal works too. Either way it writes its PID to
$XDG_RUNTIME_DIR/matrix-cam.pid, which is how `matrix-cam burst|effect` (sway keys) find it.

Try it without the loopback device:  matrix-cam.py -o preview --demo
Background blur needs onnxruntime and the selfie segmentation model that setup.sh
downloads to ~/.local/share/matrix-cam/ (without them the camera runs unblurred).

Runtime control (what `matrix-cam burst|effect|code` send):
  kill -USR1 <pid>   trigger a downpour (burst of rain + green tint)
  kill -USR2 <pid>   toggle the effect on/off (camera keeps streaming)
  kill -RTMIN <pid>  code vision: the whole picture as flowing code for a few seconds
"""
import argparse
import os
import queue
import signal
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

import numpy as np
from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

GREEN = np.array([40, 255, 90], np.float32)
HEAD = np.array([215, 255, 225], np.float32)
TINT = (0.22, 1.0, 0.40)
BG_CODE = 0.2  # code vision: background brightness relative to the person

DEFAULT_MODEL = Path.home() / ".local/share/matrix-cam/selfie_segmentation_landscape.onnx"

KATAKANA = [chr(c) for c in range(0xFF66, 0xFF9E)]  # half-width katakana, mirrored like in the film
EXTRA = list('0123456789Z:."=*+-<>|')


# ---------------------------------------------------------------- glyph atlas
def find_font():
  for family in ("Noto Sans Mono CJK JP", "Noto Sans CJK JP", "Droid Sans Japanese"):
    try:
      out = subprocess.run(["fc-match", "-f", "%{family}|%{file}", family],
                           capture_output=True, text=True, check=True).stdout
    except (OSError, subprocess.CalledProcessError):
      continue
    fam, _, path = out.partition("|")
    if family.split()[0] in fam and Path(path).is_file():
      return path
  return None


def build_atlas(size, cw, ch):
  path = find_font()
  if path:
    font = ImageFont.truetype(path, size)
    try:
      font.set_variation_by_name("Medium")
    except Exception:
      pass
    sets = ((KATAKANA, True), (EXTRA, False))
  else:
    print("matrix-cam: no CJK font found, using digits only", file=sys.stderr)
    font = ImageFont.load_default(size)
    sets = ((EXTRA, False),)
  glyphs = []
  for chars, mirror in sets:
    for c in chars:
      img = Image.new("L", (cw, ch), 0)
      d = ImageDraw.Draw(img)
      l, t, r, b = d.textbbox((0, 0), c, font=font)
      d.text(((cw - (r - l)) / 2 - l, (ch - (b - t)) / 2 - t), c, font=font, fill=255)
      a = np.asarray(img, np.float32) / 255.0
      glyphs.append(a[:, ::-1] if mirror else a)
  return np.stack(glyphs)


# ---------------------------------------------------------------- effects
class State:
  def __init__(self, rows, cols, nglyphs, fps, rng):
    self.rows, self.cols, self.ng, self.fps, self.rng = rows, cols, nglyphs, fps, rng
    self.glyph = rng.integers(nglyphs, size=(rows, cols))
    self.inten = np.zeros((rows, cols), np.float32)
    self.head = np.zeros((rows, cols), np.float32)
    self.effects = []
    self.burst_left = 0.0   # seconds of burst spawning left
    self.tint_t = None      # seconds since burst start (drives the tint envelope)

  def new_glyph(self, r, c):
    self.glyph[r, c] = self.rng.integers(self.ng)


class Drop:
  """Falling stream: bright head, fading trail; lights up the glyphs it passes."""

  def __init__(self, st, fast=False):
    rng = st.rng
    self.col = int(rng.integers(st.cols))
    self.speed = rng.uniform(9, 26) * (1.4 if fast else 1.0) / st.fps  # rows per frame
    self.length = int(rng.integers(6, max(7, st.rows * 3 // 4)))
    self.y = -rng.uniform(0, 3)
    self.bright = rng.uniform(0.65, 1.0)

  def step(self, st):
    self.y += self.speed
    hy = int(self.y)
    if hy - self.length >= st.rows:
      return False
    k = np.arange(self.length)
    r = hy - k
    ok = (r >= 0) & (r < st.rows)
    if ok.any():
      rr = r[ok]
      vals = self.bright * (1.0 - k[ok] / self.length) ** 1.6
      st.inten[rr, self.col] = np.maximum(st.inten[rr, self.col], vals)
    if 0 <= hy < st.rows:
      st.head[hy, self.col] = max(st.head[hy, self.col], self.bright)
      st.new_glyph(hy, self.col)
    return True


class Flicker:
  """A single glyph that lights up, mutates for a moment and fades."""

  def __init__(self, st):
    rng = st.rng
    self.r, self.c = int(rng.integers(st.rows)), int(rng.integers(st.cols))
    self.life = rng.uniform(0.4, 1.3) * st.fps
    self.t = 0
    self.bright = rng.uniform(0.6, 1.0)

  def step(self, st):
    self.t += 1
    if self.t >= self.life:
      return False
    v = self.bright * (1.0 - self.t / self.life)
    st.inten[self.r, self.c] = max(st.inten[self.r, self.c], v)
    if self.t <= 2:
      st.head[self.r, self.c] = max(st.head[self.r, self.c], v)
    if st.rng.random() < 0.25:
      st.new_glyph(self.r, self.c)
    return True


class RowSweep:
  """A whole row "decodes" left to right, holds, then fades out."""

  def __init__(self, st):
    rng = st.rng
    self.r = int(rng.integers(1, max(2, st.rows - 1)))
    self.x = 0.0
    self.speed = rng.uniform(45, 90) / st.fps  # columns per frame
    self.hold = 0.4 * st.fps
    self.fade = 0.7 * st.fps
    self.after = 0  # frames since the sweep reached the end

  def step(self, st):
    c = np.arange(st.cols)
    if self.x < st.cols:
      self.x += self.speed
      level = 1.0
    else:
      self.after += 1
      if self.after > self.hold + self.fade:
        return False
      level = 1.0 - max(0.0, self.after - self.hold) / self.fade
    hx = int(self.x)
    lit = c <= hx
    vals = np.where(lit, (0.45 + 0.55 * np.exp(-(hx - c) / 4.0)) * level, 0.0).astype(np.float32)
    st.inten[self.r] = np.maximum(st.inten[self.r], vals)
    if hx < st.cols:
      st.head[self.r, hx] = 1.0
      lo = max(0, hx - 6)
      st.glyph[self.r, lo:hx + 1] = st.rng.integers(st.ng, size=hx + 1 - lo)  # decoding shimmer
    return True


def advance(st, args, demo_frame):
  dt = 1.0 / st.fps
  rng = st.rng
  st.inten.fill(0.0)
  st.head.fill(0.0)

  if demo_frame == 1:
    st.effects.append(RowSweep(st))
  if demo_frame == int(2.5 * st.fps):
    trigger_burst(st)
  if rng.random() < args.bursts / 60.0 * dt:
    trigger_burst(st)

  rain_rate = args.rain
  if st.burst_left > 0:
    rain_rate += st.cols * 0.3
    st.burst_left -= dt
  for _ in range(rng.poisson(rain_rate * dt)):
    st.effects.append(Drop(st, fast=st.burst_left > 0))
  for _ in range(rng.poisson(args.glyphs * dt)):
    st.effects.append(Flicker(st))
  if rng.random() < args.rows / 60.0 * dt:
    st.effects.append(RowSweep(st))

  st.effects = [e for e in st.effects if e.step(st)]

  # trailing glyphs occasionally change, like in the film
  n = int(st.rows * st.cols * 0.004) + 1
  st.glyph[rng.integers(st.rows, size=n), rng.integers(st.cols, size=n)] = rng.integers(st.ng, size=n)

  tint = args.tint
  if st.tint_t is not None:
    st.tint_t += dt
    dur = 4.5
    if st.tint_t >= dur:
      st.tint_t = None
    else:
      tint = max(tint, 0.55 * np.sin(np.pi * st.tint_t / dur))
  return tint


def trigger_burst(st):
  st.burst_left = 3.0
  st.tint_t = 0.0


# ---------------------------------------------------------------- compositing
class Renderer:
  """Composites the effect state onto a frame with PIL masked pastes (uint8, C speed).

  Only vertical strips of grid columns that have something lit are touched, so the
  usual sparse rain costs a couple of ms; a full downpour stays well under 33 ms.
  """

  LEVELS = 32  # intensity quantization of the pre-scaled glyph atlas

  def __init__(self, w, h, font_size, args):
    self.w, self.h = w, h
    self.cw = max(6, round(font_size * 0.72))
    self.ch = max(8, round(font_size * 1.12))
    self.cols, self.rows = w // self.cw, h // self.ch
    self.gw, self.gh = self.cols * self.cw, self.rows * self.ch
    self.ox, self.oy = (w - self.gw) // 2, (h - self.gh) // 2
    base = build_atlas(font_size, self.cw, self.ch)  # (N, ch, cw) float 0..1
    self.n_glyphs = len(base)
    lv = np.linspace(0.0, 1.0, self.LEVELS, dtype=np.float32)[:, None, None, None]
    self.atlas = (base[None] * lv * 255 + 0.5).astype(np.uint8)  # (LEVELS, N, ch, cw)
    self.glyph_imgs = [Image.fromarray(self.atlas[-1, i]) for i in range(self.n_glyphs)]
    self.darken = args.darken
    self.glow_lut = [min(255, int(v * args.glow)) for v in range(256)]
    self.glow_on = args.glow > 0
    self.green = tuple(int(v) for v in GREEN)
    self.headc = tuple(int(v) for v in HEAD)

  def _mask(self, glyph, level):
    li = np.minimum((level * (self.LEVELS - 1) + 0.5).astype(np.intp), self.LEVELS - 1)
    m = self.atlas[li, glyph]  # (R, C, ch, cw) uint8
    return Image.fromarray(np.ascontiguousarray(m.transpose(0, 2, 1, 3)).reshape(self.gh, self.gw))

  @staticmethod
  def tint(img, tint):
    """Green "matrix" tint; returns a new image (or img itself when there is none)."""
    if tint <= 0.01:
      return img
    t = min(1.0, tint)
    m = []  # out = (1-t)*rgb + t*TINT*luma(rgb): linear, so a single colour-matrix pass
    for i, k in enumerate(TINT):
      row = [t * k * w for w in (0.299, 0.587, 0.114)]
      row[i] += 1.0 - t
      m += row + [0.0]
    return img.convert("RGB", tuple(m))

  def overlay(self, img, st):
    """Paints the rain onto img in place."""
    colmax = st.inten.max(axis=0)
    if colmax.max() < 0.004:
      return

    # runs of active columns, widened by one column for the backdrop/glow spill
    act = colmax >= 0.004
    act = act | np.r_[act[1:], False] | np.r_[False, act[:-1]]
    edges = np.diff(np.r_[0, act.astype(np.int8), 0])
    runs = zip(np.flatnonzero(edges == 1), np.flatnonzero(edges == -1))

    gw, gh, cw, ox, oy = self.gw, self.gh, self.cw, self.ox, self.oy
    a = self._mask(st.glyph, st.inten)
    # soft dark backdrop behind the streams (cell map upscaled bilinearly) keeps glyphs readable
    dark = Image.fromarray((st.inten * (255 * self.darken)).astype(np.uint8)).resize((gw, gh), Image.BILINEAR)
    if self.glow_on:  # cheap bloom: downscale, blur, upscale; screen-merged into the glyph mask
      glow = a.reduce(4).filter(ImageFilter.GaussianBlur(2)).resize((gw, gh), Image.BILINEAR)
      a = ImageChops.screen(a, glow.point(self.glow_lut))

    for c0, c1 in runs:
      x0, x1 = int(c0) * cw, int(c1) * cw
      box = (ox + x0, oy, ox + x1, oy + gh)
      crop = (x0, 0, x1, gh)
      img.paste((0, 0, 0), box, dark.crop(crop))
      img.paste(self.green, box, a.crop(crop))

    hr, hc = np.nonzero(st.head)
    for r, c in zip(hr.tolist(), hc.tolist()):
      x, y = ox + c * cw, oy + r * self.ch
      img.paste(self.headc, (x, y, x + cw, y + self.ch), self.glyph_imgs[st.glyph[r, c]])


# ---------------------------------------------------------------- background blur
class Segmenter:
  """Person mask from MediaPipe selfie segmentation (landscape 144x256, ONNX, ~1 ms on CPU)."""

  def __init__(self, path, w, h):
    import onnxruntime as ort  # only needed for --blur / --rain-behind

    so = ort.SessionOptions()
    so.intra_op_num_threads = 2
    so.inter_op_num_threads = 1
    so.log_severity_level = 3
    self.sess = ort.InferenceSession(str(path), so, providers=["CPUExecutionProvider"])
    inp = self.sess.get_inputs()[0]
    self.name = inp.name
    self.mh, self.mw = inp.shape[2], inp.shape[3]
    self.size = (w, h)
    self.prev = None

  def mask(self, img):
    """L image at frame size: 255 = person, 0 = background."""
    small = img.resize((self.mw, self.mh), Image.BILINEAR, reducing_gap=2.0)
    x = np.ascontiguousarray(np.asarray(small, np.float32).transpose(2, 0, 1)[None]) * (1 / 255)
    a = self.sess.run(None, {self.name: x})[0][0, 0]
    # light temporal smoothing against edge flicker, then a contrast curve that
    # trims the soft halo the model leaves around hair and shoulders
    self.prev = a if self.prev is None else self.prev * 0.35 + a * 0.65
    a = np.clip((self.prev - 0.25) * 2.0, 0.0, 1.0)
    m = Image.fromarray((a * 255).astype(np.uint8))
    return m.filter(ImageFilter.GaussianBlur(1)).resize(self.size, Image.BILINEAR)


def blur_image(img, radius):
  """Gaussian blur of `radius` full-res pixels, done at quarter resolution (~2 ms at 720p)."""
  w, h = img.size
  return img.reduce(4).filter(ImageFilter.GaussianBlur(radius / 4)).resize((w, h), Image.BILINEAR)


# ---------------------------------------------------------------- code vision
class CodeVision:
  """One-shot "Neo sees the code" moment (end of The Matrix): for a few seconds the whole
  picture becomes flowing green code whose brightness follows the video, with the person
  (segmentation mask) standing out from the background. Rain-wipes in column by column,
  holds, rain-wipes back out. Triggered on demand (SIGRTMIN, `matrix-cam code`)."""

  LEVELS = 32
  LOCAL_CONTRAST = 1.5  # unsharp amount on the brightness grid
  STREAM_VARIATION = 0.25  # random brightness spread along the flowing strips (0 = flat)

  def __init__(self, w, h, font_size, fps, rng, hold_seconds):
    self.cw = max(5, round(font_size * 0.72))
    self.ch = max(7, round(font_size * 1.12))
    self.cols, self.rows = w // self.cw, h // self.ch
    self.gw, self.gh = self.cols * self.cw, self.rows * self.ch
    self.ox, self.oy = (w - self.gw) // 2, (h - self.gh) // 2
    self.box = (self.ox, self.oy, self.ox + self.gw, self.oy + self.gh)
    self.size = (w, h)
    base = build_atlas(font_size, self.cw, self.ch)
    self.ng = len(base)
    lv = np.linspace(0.0, 1.0, self.LEVELS, dtype=np.float32)[:, None, None, None]
    self.atlas = (base[None] * lv * 255 + 0.5).astype(np.uint8)  # (LEVELS, N, ch, cw)
    self.fps, self.rng = fps, rng
    self.hold = hold_seconds * fps
    # every column is an endless strip of glyphs that slowly scrolls down
    self.strip = self.rows * 2
    self.streams = rng.integers(self.ng, size=(self.cols, self.strip))
    self.sbright = (1.0 - self.STREAM_VARIATION * rng.random((self.cols, self.strip))).astype(np.float32)
    self.offset = rng.uniform(0, self.strip, size=self.cols)
    self.speed = rng.uniform(4, 12, size=self.cols) / fps  # rows per frame
    self.state = "off"  # off -> in -> on -> out -> off
    self.front = np.zeros(self.cols)
    self.fspeed = np.zeros(self.cols)
    self.timer = 0
    self.lo, self.hi = 0.05, 0.95
    self.lum = np.zeros((self.rows, self.cols), np.float32)
    # glyph brightness -> colour: black .. matrix green .. near-white for the brightest strokes
    self.luts = []
    for g, hd in zip(GREEN, HEAD):
      self.luts.append([int(g * v / 190) if v <= 190 else int(g + (hd - g) * (v - 190) / 65)
                        for v in range(256)])
    self.glow_lut = [int(v * 0.7) for v in range(256)]

  @property
  def active(self):
    return self.state != "off"

  def _start_wipe(self, state):
    self.state = state
    self.front = -self.rng.uniform(0, self.rows * 0.6, self.cols)
    self.fspeed = self.rows / (0.9 * self.fps) * self.rng.uniform(0.8, 1.5, self.cols)

  def trigger(self):
    if self.state in ("off", "out"):
      self._start_wipe("in")
    self.timer = 0  # pressing again while it is on extends it

  def step(self):
    if self.state == "off":
      return
    self.offset += self.speed
    if self.state in ("in", "out"):
      self.front += self.fspeed
      if (self.front >= self.rows).all():
        self.state = "on" if self.state == "in" else "off"
        self.timer = 0
    else:
      self.timer += 1
      if self.timer >= self.hold:
        self._start_wipe("out")
    n = self.cols * self.strip // 150 + 1  # glyphs keep mutating as they flow
    self.streams[self.rng.integers(self.cols, size=n), self.rng.integers(self.strip, size=n)] = \
      self.rng.integers(self.ng, size=n)

  def sample(self, img, person):
    """Brightness grid from the video (call before the rain is painted on it)."""
    lum = np.asarray(img.convert("L").resize((self.cols, self.rows), Image.BOX, box=self.box),
                     np.float32) / 255.0
    pm = None
    if person is not None:
      pm = np.asarray(person.resize((self.cols, self.rows), Image.BOX, box=self.box), np.float32) / 255.0
    # auto-levels taken from the person when there is one (so the face uses the whole
    # range even in front of a bright wall), smoothed over time
    ref = lum[pm > 0.5] if pm is not None and (pm > 0.5).sum() > 50 else lum
    lo, hi = np.percentile(ref, (3, 97))
    self.lo += 0.15 * (lo - self.lo)
    self.hi += 0.15 * (hi - self.hi)
    lum = np.clip((lum - self.lo) / max(0.05, self.hi - self.lo), 0.0, 1.0) ** 0.75
    pad = np.pad(lum, 1, mode="edge")  # local contrast: features read better in code
    mean = sum(pad[i:i + self.rows, j:j + self.cols] for i in range(3) for j in range(3)) / 9.0
    lum = np.clip(lum + self.LOCAL_CONTRAST * (lum - mean), 0.0, 1.0)
    if pm is not None:  # the person stands out of a dimmer sea of code, like the agents
      lum *= BG_CODE + (1.0 - BG_CODE) * pm
    self.lum = lum

  def render(self, video):
    R, C = self.rows, self.cols
    rows_idx = (np.arange(R)[:, None] - self.offset.astype(np.intp)[None, :]) % self.strip
    cols_idx = np.arange(C)[None, :]
    glyph = self.streams[cols_idx, rows_idx]
    level = (0.07 + 0.93 * self.lum) * self.sbright[cols_idx, rows_idx]
    if self.state == "on":
      cover = None
    else:
      r = np.arange(R)[:, None]
      cover = r < self.front[None, :] if self.state == "in" else r >= self.front[None, :]
      hf = self.front.astype(np.intp)
      ok = (hf >= 0) & (hf < R)
      cover[hf[ok], np.flatnonzero(ok)] = True
      level = np.where(cover, level, 0.0)
      level[hf[ok], np.flatnonzero(ok)] = 1.0  # bright heads of the wipe
    li = np.minimum((level * (self.LEVELS - 1) + 0.5).astype(np.intp), self.LEVELS - 1)
    m = self.atlas[li, glyph]
    mask = Image.fromarray(np.ascontiguousarray(m.transpose(0, 2, 1, 3)).reshape(self.gh, self.gw))
    glow = mask.reduce(4).filter(ImageFilter.GaussianBlur(2)).resize((self.gw, self.gh), Image.BILINEAR)
    mask = ImageChops.screen(mask, glow.point(self.glow_lut))
    canvas = Image.new("RGB", self.size)
    canvas.paste(Image.merge("RGB", [mask.point(lut) for lut in self.luts]), self.box[:2])
    if cover is None:
      return canvas
    cm = Image.fromarray(cover.astype(np.uint8) * 255).resize((self.gw, self.gh), Image.NEAREST)
    full = Image.new("L", self.size)
    full.paste(cm, self.box[:2])
    return Image.composite(canvas, video, full)


# ---------------------------------------------------------------- I/O
def source_cmd(src, w, h, fps, mirror):
  base = ["ffmpeg", "-hide_banner", "-loglevel", "error", "-nostdin"]
  if src.startswith("/dev/"):
    inp = ["-f", "v4l2", "-input_format", "mjpeg", "-video_size", f"{w}x{h}",
           "-framerate", str(fps), "-i", src]
  elif src.startswith("lavfi:"):
    inp = ["-f", "lavfi", "-i", src[6:]]
  else:
    inp = ["-re", "-stream_loop", "-1", "-i", src]
  vf = f"scale={w}:{h},fps={fps}" + (",hflip" if mirror else "")
  return base + inp + ["-vf", vf, "-f", "rawvideo", "-pix_fmt", "rgb24", "-"]


def sink_cmd(out, w, h, fps):
  raw = ["-f", "rawvideo", "-pixel_format", "rgb24", "-video_size", f"{w}x{h}", "-framerate", str(fps), "-i", "-"]
  if out == "preview":
    return ["ffplay", "-hide_banner", "-loglevel", "error", "-window_title", "matrix-cam"] + raw
  base = ["ffmpeg", "-hide_banner", "-loglevel", "error", "-nostdin", "-y"] + raw
  if out.startswith("/dev/video"):
    return base + ["-f", "v4l2", "-pix_fmt", "yuv420p", out]
  return base + ["-pix_fmt", "yuv420p", out]


def find_camera():
  # by-id links exist only for real (USB) cameras, never for v4l2loopback devices
  ids = sorted(Path("/dev/v4l/by-id").glob("*-video-index0"))
  return str(ids[0]) if ids else "/dev/video0"


def sd_notify(msg):
  addr = os.environ.get("NOTIFY_SOCKET")
  if not addr:
    return
  if addr.startswith("@"):
    addr = "\0" + addr[1:]
  try:
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as s:
      s.connect(addr)
      s.sendall(msg.encode())
  except OSError:
    pass


def pid_file():
  return Path(os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}") / "matrix-cam.pid"


def find_loopback(label):
  for d in sorted(Path("/sys/class/video4linux").glob("video*")):
    try:
      if (d / "name").read_text().strip() == label:
        return f"/dev/{d.name}"
    except OSError:
      pass
  return None


def read_exact(f, mv):
  n = 0
  while n < len(mv):
    k = f.readinto(mv[n:])
    if not k:
      return False
    n += k
  return True


def parse_args():
  p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
  p.add_argument("-i", "--input", default="auto",
                 help="camera device, 'auto' (first USB camera), video file, or lavfi:<graph>")
  p.add_argument("-o", "--output", default="auto",
                 help="v4l2loopback device, 'auto' (find by --label), 'preview', or a video file")
  p.add_argument("--label", default="Matrix Cam", help="v4l2loopback card_label for -o auto")
  p.add_argument("--size", default="1280x720")
  p.add_argument("--fps", type=int, default=30)
  p.add_argument("--font-size", type=int, default=18)
  p.add_argument("--rain", type=float, default=0.8, help="falling streams per second (default: %(default)s)")
  p.add_argument("--glyphs", type=float, default=1.0, help="lone flickering glyphs per second")
  p.add_argument("--rows", type=float, default=2.0, help="decoding row sweeps per minute")
  p.add_argument("--bursts", type=float, default=1.0, help="downpours (+green tint) per minute")
  p.add_argument("--tint", type=float, default=0.0, help="permanent green tint 0..1")
  p.add_argument("--darken", type=float, default=0.6, help="backdrop darkening behind streams 0..1")
  p.add_argument("--glow", type=float, default=0.7, help="bloom strength")
  p.add_argument("--frames", type=int, default=0, help="stop after N frames (testing)")
  p.add_argument("--demo", action="store_true",
                 help="row sweep right away, downpour at 2.5 s, code vision at 8 s")
  p.add_argument("--code-seconds", type=float, default=4.0,
                 help="how long code vision holds once fully in (default: %(default)s)")
  p.add_argument("--code-font-size", type=int, default=9,
                 help="glyph size for code vision; smaller = more detail (default: %(default)s)")
  p.add_argument("--stats", action="store_true", help="print render time every 5 s")
  p.add_argument("--seed", type=int)
  p.add_argument("--mirror", action=argparse.BooleanOptionalAction, default=True,
                 help="flip left/right, like a mirror (default: on)")
  p.add_argument("--blur", type=float, default=12,
                 help="background blur radius in px, 0 = off (default: %(default)s)")
  p.add_argument("--rain-behind", action="store_true",
                 help="rain falls behind you instead of over the whole picture")
  p.add_argument("--model", default=str(DEFAULT_MODEL),
                 help="selfie segmentation ONNX model (default: %(default)s)")
  return p.parse_args()


def main():
  if len(sys.argv) > 1 and sys.argv[1] in ("on", "off", "status", "effect", "burst", "code", "preview"):
    sys.exit(f"matrix-cam.py is the filter itself; the control command is: matrix-cam {sys.argv[1]}")
  args = parse_args()
  w, h = (int(x) for x in args.size.lower().split("x"))
  if args.input == "auto":
    args.input = find_camera()
  out = args.output
  if out == "auto":
    out = find_loopback(args.label)
    if not out:
      sys.exit(f"matrix-cam: no v4l2loopback device labelled '{args.label}' "
               "(modprobe v4l2loopback card_label=... ?)")

  ren = Renderer(w, h, args.font_size, args)
  seg = None
  if args.blur > 0 or args.rain_behind:
    try:
      seg = Segmenter(args.model, w, h)
    except Exception as e:  # missing model / onnxruntime: keep the camera working
      print(f"matrix-cam: background segmentation off ({e})", file=sys.stderr)
  code = CodeVision(w, h, args.code_font_size, args.fps, np.random.default_rng(args.seed), args.code_seconds)
  st = State(ren.rows, ren.cols, ren.n_glyphs, args.fps, np.random.default_rng(args.seed))
  enabled = [True]

  def on_usr1(*_):
    trigger_burst(st)

  def on_usr2(*_):
    enabled[0] = not enabled[0]

  signal.signal(signal.SIGUSR1, on_usr1)
  signal.signal(signal.SIGUSR2, on_usr2)
  signal.signal(signal.SIGRTMIN, lambda *_: code.trigger())
  signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
  pidf = pid_file()
  try:
    pidf.write_text(f"{os.getpid()}\n")
  except OSError as e:
    print(f"matrix-cam: cannot write {pidf} ({e}); sway keys will not reach this instance", file=sys.stderr)

  src = subprocess.Popen(source_cmd(args.input, w, h, args.fps, args.mirror), stdout=subprocess.PIPE)
  sink = subprocess.Popen(sink_cmd(out, w, h, args.fps), stdin=subprocess.PIPE)
  print(f"matrix-cam: {args.input} -> {out} ({w}x{h}@{args.fps}, grid {ren.cols}x{ren.rows})", file=sys.stderr)

  # Two-stage pipeline: a reader thread grabs frames and does the per-frame work that
  # does not depend on the rain (segmentation, background blur); the main thread does
  # the rain and output. PIL and onnxruntime release the GIL, so the stages overlap —
  # at the cost of one frame (33 ms) of extra latency.
  frames = queue.Queue(maxsize=2)
  stage1 = [0.0, 0.0]  # total, worst (seconds)

  def reader():
    while True:
      buf = bytearray(w * h * 3)
      if not read_exact(src.stdout, memoryview(buf)):
        frames.put(None)
        return
      t0 = time.perf_counter()
      img = person = bg = None
      if seg:
        img = Image.frombytes("RGB", (w, h), buf)
        person = seg.mask(img)
        if args.blur > 0:
          bg = blur_image(img, args.blur)
      dt = time.perf_counter() - t0
      stage1[0] += dt
      stage1[1] = max(stage1[1], dt)
      frames.put((buf, img, person, bg))

  threading.Thread(target=reader, name="reader", daemon=True).start()

  n = 0
  spent, worst, t_report = 0.0, 0.0, time.monotonic()
  try:
    while (item := frames.get()) is not None:
      buf, img, person, bg = item
      n += 1
      t0 = time.perf_counter()
      tint = advance(st, args, n if args.demo else 0)
      out_bytes = buf
      if args.demo and n == int(8 * args.fps):
        code.trigger()
      code.step()
      fx = enabled[0] and (tint > 0.01 or st.inten.max() >= 0.004)
      if code.state == "on":  # the whole picture is code: skip the rain work
        fx = False
      if fx or seg or code.active:
        if img is None:
          img = Image.frombytes("RGB", (w, h), buf)
        if fx:
          img = ren.tint(img, tint)
        if seg:
          if bg is None:  # no blur, only --rain-behind
            bg = img.copy()
          elif fx:
            bg = ren.tint(bg, tint)  # tint and blur are both linear, so the order does not matter
          if fx and args.rain_behind:
            ren.overlay(bg, st)
          img = Image.composite(img, bg, person)
        if code.active:
          code.sample(img, person)
        if fx and not (seg and args.rain_behind):
          ren.overlay(img, st)
        if code.active:
          img = code.render(img)
        out_bytes = img.tobytes()
      dt = time.perf_counter() - t0
      spent += dt
      worst = max(worst, dt)
      sink.stdin.write(out_bytes)
      if n == 1:
        sd_notify("READY=1")
      if args.stats and time.monotonic() - t_report >= 5:
        print(f"matrix-cam: {spent / max(1, n) * 1000:.1f} ms/frame avg, {len(st.effects)} effects",
              file=sys.stderr)
        t_report = time.monotonic()
      if args.frames and n >= args.frames:
        break
  except (BrokenPipeError, KeyboardInterrupt):
    pass
  finally:
    if args.stats:
      print(f"matrix-cam: {n} frames; rain stage {spent / max(1, n) * 1000:.1f} ms avg, "
            f"{worst * 1000:.1f} ms worst; blur stage {stage1[0] / max(1, n) * 1000:.1f} ms avg, "
            f"{stage1[1] * 1000:.1f} ms worst", file=sys.stderr)
    src.terminate()
    for f in (src.stdout, sink.stdin):
      try:
        f.close()
      except (BrokenPipeError, OSError):
        pass
    for p in (sink, src):
      try:
        p.wait(timeout=5)
      except subprocess.TimeoutExpired:
        p.kill()
    try:
      if pidf.read_text().strip() == str(os.getpid()):
        pidf.unlink()
    except OSError:
      pass
  if n == 0:
    sys.exit(f"matrix-cam: no frames from {args.input} (camera busy or missing?)")


if __name__ == "__main__":
  main()
