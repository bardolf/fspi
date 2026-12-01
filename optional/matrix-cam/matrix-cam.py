#!/usr/bin/env python3
"""matrix-cam: webcam with Matrix "digital rain" and on-demand effects, as a virtual camera.

  ffmpeg (camera, MJPEG decode) --rgb24--> numpy/PIL effects --rgb24--> ffmpeg --> v4l2loopback

Deployed by optional/matrix-cam/setup.sh, which loads v4l2loopback as a "Matrix Cam"
device. Normally started with `matrix-cam on` (the on-demand user unit matrix-cam.service,
Type=notify, READY after the first frame reaches the loopback), but running this script
directly in a terminal works too. On the loopback device the real camera and the effects run
only while an app reads it (v4l2loopback's client usage event, plus 5 s); otherwise the
device shows black, the camera is free and the filter idles.

Try it without the loopback device:  matrix-cam.py -o preview --demo
Background blur needs onnxruntime and the selfie segmentation model that setup.sh
downloads to ~/.local/share/matrix-cam/ (without them the camera runs unblurred).

Runtime control, through files in $XDG_RUNTIME_DIR (what `matrix-cam menu|fx|clear` use):
  matrix-cam.pid   PID of the running filter
  matrix-cam.cmd   FIFO; every line written to it is an effect id from MENU below,
                   e.g.  echo downpour > $XDG_RUNTIME_DIR/matrix-cam.cmd
  matrix-cam.menu  MENU as TSV, with which modes are on, for the rofi menu
"""
import argparse
import collections
import fcntl
import html
import io
import json
import os
import pwd
import queue
import re
import select
import signal
import socket
import stat
import struct
import subprocess
import sys
import threading
import time
import traceback
import urllib.request
from pathlib import Path

import numpy as np
from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

GREEN = np.array([40, 255, 90], np.float32)
HEAD = np.array([215, 255, 225], np.float32)
TINT = (0.22, 1.0, 0.40)
BG_CODE = 0.2  # code vision: background brightness relative to the person

DEFAULT_MODEL = Path.home() / ".local/share/matrix-cam/selfie_segmentation_landscape.onnx"
DEFAULT_FACE_MODEL = Path.home() / ".local/share/matrix-cam/ultraface-RFB-320.onnx"

KATAKANA = [chr(c) for c in range(0xFF66, 0xFF9E)]  # half-width katakana, mirrored like in the film
EXTRA = list('0123456789Z:."=*+-<>|')

# Everything the menu (`matrix-cam menu`, $mod+Shift+m) offers. The running filter
# publishes it to $XDG_RUNTIME_DIR/matrix-cam.menu, so the menu always shows what the
# filter that is actually running can do. id = the command on the FIFO. The order here
# does not matter: the menu lists the effects by number, then everything switched on and
# off (modes and filters) by number in a section of its own.
#   key:  its number: typed in the menu + Enter runs it (and `matrix-cam fx <key>`). Fixed
#         per entry, so the fingers can learn them: 0 is "clear", the effects that end by
#         themselves take 1-19, everything switched on and off 20 on (modes and filters
#         together, one section of the menu); a new entry takes the next free number of its block.
#   kind: "once"   an effect that ends by itself
#         "mode"   an effect that stays on until picked again (the menu shows on/off)
#         "filter" like a mode, but part of the base picture rather than an effect:
#                  "clear" leaves it alone (a panic must not unblur the room)
#         "action" just acts
#   keywords: invisible search terms for rofi; rofi matches without diacritics, so
#         typing "lijak" finds "liják"
MENU = (
  # id          key  kind      emoji   label              keywords
  ("clear",     "0", "action", "🧹",  "Clear all",       "vše pryč vypnout čisto stop panika"),
  ("downpour",  "1", "once",   "⛈️", "Downpour",        "liják průtrž burst"),
  ("code",      "2", "once",   "👁️", "Code vision",     "kód neo vidění"),
  ("fireworks", "3", "once",   "🎆",  "Fireworks",       "ohňostroj oslava nadšení hurá juchů party"),
  ("approved",  "4", "once",   "✅",  "Stamp: SCHVÁLENO", "razítko schváleno souhlas ano ok approved lgtm"),
  ("rejected",  "5", "once",   "❌",  "Stamp: ZAMÍTNUTO", "razítko zamítnuto nesouhlas ne nope rejected"),
  ("dejavu",    "6", "once",   "🐈",  "Déjà vu",         "dejavu kočka opakování znovu glitch chyba matrix"),
  ("fw_crisp",  "7", "once",   "🎇",  "Fireworks: CRISP", "ohňostroj nápis crisp"),
  ("fw_cetin",  "8", "once",   "🎇",  "Fireworks: CETIN", "ohňostroj nápis cetin"),
  ("confetti",  "9", "once",   "🎊",  "Confetti",        "konfety oslava hurá party gratulace"),
  ("halo",     "10", "once",   "😇",  "Hallelujah",      "aleluja svatozář paprsky konečně funguje"),
  ("mind",     "11", "once",   "🤯",  "Mind blown",      "mind blown atomovka atomový hřib bomba výbuch hlava wow"),
  ("nametag",  "12", "once",   "🪪",  "Name tag",        "jmenovka jméno představení name"),
  ("clones",   "13", "once",   "👥",  "Clones",          "klonování klony kopie dvojníci"),
  ("shades",   "14", "once",   "🕶️", "Deal with it",    "brýle sluneční deal with it cool meme"),
  ("onfire",   "15", "once",   "🔥",  "On fire: To je v pohodě", "hoří oheň požár pohoda v pohodě meme"),
  ("caption",  "16", "once",   "💬",  "Meme caption",    "nápis meme meeting email e-mail text"),
  ("hyper",    "17", "once",   "🚀",  "Hyperspace jump", "hyperprostor skok vesmír hvězdy warp star wars hvězdné války"),
  ("crawl",    "18", "once",   "📜",  "Opening titles",  "titulky úvod intro epizoda crisp makalu star wars hvězdné války"),
  ("rain",     "20", "mode",   "🌧️", "Digital rain",    "déšť matrix znaky"),
  ("brb",      "21", "mode",   "☕",  "BRB: Hned jsem zpátky", "brb pryč hned jsem zpátky přestávka pauza káva away"),
  ("ship",     "22", "mode",   "🖥️", "Ship computer (Holly)", "palubní počítač holly hlava obrazovka monitor crt retro loď"),
  ("winter",   "23", "mode",   "❄️", "Winter: snow + hat", "zima sníh čepice vánoce prosinec"),
  ("witness",  "24", "mode",   "🕵️", "Secret witness",  "utajený svědek pixely anonym rozpixelovat"),
  ("ticker",   "25", "mode",   "📰",  "News ticker",     "zprávy zpravodajství počasí ticker cetin ppf praha brno"),
  ("blur",     "26", "filter", "🌫️", "Background blur", "rozmazání pozadí rozostření"),
  ("privacy",  "27", "filter", "🔒",  "Privacy blur",    "soukromí rozmazat skrýt schovat privacy"),
  ("vhs",      "28", "mode",   "📼",  "VHS look",        "vhs kazeta video retro osmdesátky stará kamera"),
  ("bg_iss",   "29", "mode",   "🛰️", "Live behind me: ISS", "živě pozadí vesmír stanice země iss nasa"),
  ("bg_shibuya", "30", "mode", "🚦",  "Live behind me: Shibuya", "živě pozadí tokio japonsko křižovatka shibuya"),
  ("bg_abbey", "31", "mode",   "🚶",  "Live behind me: Abbey Road", "živě pozadí londýn přechod abbey road"),
  ("bg_snezka", "32", "mode",  "🏔️", "Live behind me: Sněžka", "živě pozadí hory krkonoše sněžka kamera"),
  ("holo",     "33", "mode",   "💠",  "Hologram",        "hologram projekce modrý přenos star wars hvězdné války"),
)
KIND = {i: kind for i, _key, kind, *_ in MENU}

# Live backgrounds: menu id -> (badge, source, search for the stream when the address
# no longer works). YouTube live streams go through yt-dlp (their ids change when a stream
# restarts, hence the search); an image is fetched again every minute.
LIVE_BACKGROUNDS = {
  "bg_iss": ("ISS · NASA", "https://www.youtube.com/watch?v=ROboUHfPUrU",
             "ytsearch8:Live High-Definition Views from the International Space Station Official NASA Stream"),
  "bg_shibuya": ("Shibuya · FNN", "https://www.youtube.com/watch?v=dfVK7ld38Ys",
                 "ytsearch8:FNN いまの渋谷 スクランブル交差点 ライブカメラ"),
  "bg_abbey": ("Abbey Road · EarthCam", "https://www.youtube.com/watch?v=zMCea32gpmg",
               "ytsearch8:EarthCam Live Abbey Road Crossing London"),
  "bg_snezka": ("Sněžka · spindleruv-mlyn.com", "https://api.spindleruv-mlyn.com/_kamera/cam17.jpg", None),
}

# Fireworks that write a word: menu id -> the word
WORDS = {"fw_crisp": "CRISP", "fw_cetin": "CETIN"}

# Rubber stamps: menu id -> text, ink colour
STAMPS = {
  "approved": ("SCHVÁLENO", (20, 185, 70)),
  "rejected": ("ZAMÍTNUTO", (230, 25, 40)),
}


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


def advance(st, args, demo_frame, ambient):
  """One frame of rain. With ambient off (the "rain" mode) nothing new starts by itself,
  what is falling finishes, and a downpour asked for from the menu still comes."""
  dt = 1.0 / st.fps
  rng = st.rng
  st.inten.fill(0.0)
  st.head.fill(0.0)

  if demo_frame == 1:
    st.effects.append(RowSweep(st))
  if demo_frame == int(2.5 * st.fps):
    trigger_burst(st)
  if ambient and rng.random() < args.bursts / 60.0 * dt:
    trigger_burst(st)

  rain_rate = args.rain if ambient else 0.0
  if st.burst_left > 0:
    rain_rate += st.cols * 0.3
    st.burst_left -= dt
  for _ in range(rng.poisson(rain_rate * dt)):
    st.effects.append(Drop(st, fast=st.burst_left > 0))
  if ambient:
    for _ in range(rng.poisson(args.glyphs * dt)):
      st.effects.append(Flicker(st))
    if rng.random() < args.rows / 60.0 * dt:
      st.effects.append(RowSweep(st))

  st.effects = [e for e in st.effects if e.step(st)]

  # trailing glyphs occasionally change, like in the film
  n = int(st.rows * st.cols * 0.004) + 1
  st.glyph[rng.integers(st.rows, size=n), rng.integers(st.cols, size=n)] = rng.integers(st.ng, size=n)

  tint = args.tint if ambient else 0.0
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


def clear_rain(st):
  """Everything falling or glowing gone at once (the "clear" panic)."""
  st.effects.clear()
  st.burst_left = 0.0
  st.tint_t = None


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
    # No busy-waiting of the two threads after every run: at 30 runs a second that alone
    # cost ~65 % of a core (measured, see optional/matrix-cam-rs/README.md)
    so.add_session_config_entry("session.intra_op.allow_spinning", "0")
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


class FaceDetector:
  """The most certain face in a frame, from UltraFace RFB-320 (ONNX model zoo, MIT,
  ~1 MB, ~4 ms on CPU). The model already returns decoded boxes, no anchors to undo."""

  def __init__(self, path, w, h):
    import onnxruntime as ort

    so = ort.SessionOptions()
    so.intra_op_num_threads = 2
    so.inter_op_num_threads = 1
    so.log_severity_level = 3  # the zoo export warns about every initializer
    so.add_session_config_entry("session.intra_op.allow_spinning", "0")  # as in Segmenter
    self.sess = ort.InferenceSession(str(path), so, providers=["CPUExecutionProvider"])
    self.name = self.sess.get_inputs()[0].name
    self.scale = np.array((w, h, w, h), np.float32)

  def detect(self, img):
    """(x1, y1, x2, y2) in frame pixels, or None."""
    x = (np.asarray(img.resize((320, 240), Image.BILINEAR), np.float32) - 127.0) / 128.0
    scores, boxes = self.sess.run(None, {self.name: np.ascontiguousarray(x.transpose(2, 0, 1)[None])})
    p, b = scores[0, :, 1], boxes[0]
    best = b[int(p.argmax())]
    if p.max() < 0.7:
      return None
    # the confident boxes around the best one, averaged: steadier than the best alone
    cx, cy = (b[:, 0] + b[:, 2]) / 2, (b[:, 1] + b[:, 3]) / 2
    near = (p > 0.7) & (cx > best[0]) & (cx < best[2]) & (cy > best[1]) & (cy < best[3])
    return (b[near] * p[near, None]).sum(0) / p[near].sum() * self.scale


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

  def stop(self):
    self.state = "off"  # at once, no wipe out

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


# ---------------------------------------------------------------- fireworks
# Saturated, no white: overexposed light keeps its hue (see render), so they stay vivid.
FW_COLORS = np.array([
  (255, 25, 35), (255, 110, 0), (255, 215, 0), (30, 255, 60), (0, 225, 255),
  (40, 80, 255), (165, 40, 255), (255, 30, 190),
], np.float32) / 255.0
FW_GOLD = np.array((255, 170, 40), np.float32) / 255.0


class Fireworks:
  """A salvo of fireworks behind the person: rockets climb from the bottom edge and burst
  into coloured stars that fall, fade and crackle, leaving short light trails. The
  background dims like at nightfall, so the bursts show up even in front of a bright
  wall, and each burst briefly lights it up in its colour. About 7 s; picking it again
  while it runs adds another salvo.

  Simulated in full-resolution pixels, drawn at half resolution into a light buffer that
  decays every frame (the trails), then upscaled and added onto the picture.
  Big, slowish bursts on purpose: the others see the camera as a small, compressed tile.
  """

  DECAY = 0.86   # light buffer kept per frame: trail length
  GAIN = 1.3     # light one star adds per frame
  DIM = 0.78     # how much the background darkens at full show: dark sky, vivid colours
  GLOW = 0.9     # bloom strength
  BACKDROP = 0.0  # darkening under the light, so it reads over a bright face too (0 = none)

  def __init__(self, w, h, fps, rng):
    self.w, self.h, self.fps, self.rng = w, h, fps, rng
    self.bw, self.bh = w // 2, h // 2
    self.glow_lut = [min(255, int(v * self.GLOW)) for v in range(256)] * 3
    self.shade_lut = [255 - int(min(255, v * 3) * self.BACKDROP) for v in range(256)]
    self.reset()

  def reset(self):
    self.buf = np.zeros((self.bh, self.bw, 3), np.float32)
    self.launches = []   # [seconds until the rocket goes up, payload for _launch]
    self.rockets = []    # [x, y, x0, y0, x1, y1, t, duration, payload for _burst]
    self.pos = np.zeros((0, 2), np.float32)
    self.vel = np.zeros((0, 2), np.float32)
    self.col = np.zeros((0, 3), np.float32)
    self.age = np.zeros(0, np.float32)
    self.life = np.zeros(0, np.float32)
    self.drag = np.zeros(0, np.float32)
    self.flash = np.zeros(3, np.float32)
    self.env = 0.0       # night envelope 0..1
    self.afterglow = 0   # frames the buffer still fades after the last star died

  def _busy(self):
    """Still going: the night stays. It lifts as soon as the last stars are dying out,
    not after they are gone."""
    return bool(self.launches or self.rockets or (self.age < 0.55 * self.life).any())

  @property
  def active(self):
    return bool(self._busy() or len(self.age) or self.afterglow or self.env > 0.005)

  def trigger(self):
    rng = self.rng
    # 7-9 rockets over ~2.8 s, the last three close together as a finale
    times = np.sort(rng.uniform(0.0, 2.2, size=int(rng.integers(4, 7))))
    finale = 2.5 + rng.uniform(0, 0.3)
    self.launches += [[t, None] for t in times] + [[finale + rng.uniform(0, 0.25), None] for _ in range(3)]

  def stop(self):
    self.reset()

  def _rocket(self, x0, y0, x1, y1, duration, payload):
    self.rockets.append([x0, y0, x0, y0, x1, y1, 0.0, duration, payload])

  def _launch(self, _payload):
    rng, w, h = self.rng, self.w, self.h
    # bursts land left and right of the head and above it, inside the middle of the
    # frame (Teams crops the tile edges); the person hides whatever bursts behind them
    side = rng.choice((-1, 1))
    x1 = w * (0.5 + side * rng.uniform(0.12, 0.33)) if rng.random() < 0.75 else w * rng.uniform(0.38, 0.62)
    y1 = h * rng.uniform(0.24, 0.42)
    x0 = x1 + rng.uniform(-0.05, 0.05) * w
    self._rocket(x0, float(h), x1, y1, rng.uniform(0.75, 1.05), int(rng.integers(len(FW_COLORS))))

  def _add_stars(self, pos, vel, col, life, drag):
    n = len(pos)
    self.pos = np.concatenate([self.pos, np.asarray(pos, np.float32)])
    self.vel = np.concatenate([self.vel, np.asarray(vel, np.float32)])
    self.col = np.concatenate([self.col, np.asarray(col, np.float32)])
    self.age = np.concatenate([self.age, np.zeros(n, np.float32)])
    self.life = np.concatenate([self.life, np.asarray(life, np.float32)])
    self.drag = np.concatenate([self.drag, np.broadcast_to(np.float32(drag), (n,))])

  def _burst(self, x, y, ci):
    rng, h = self.rng, self.h
    shape = rng.choice(("peony", "peony", "peony", "ring", "ring", "rainbow", "rainbow", "willow"))
    n = int(rng.integers(150, 210))
    ang = rng.uniform(0, 2 * np.pi, n)
    if shape == "ring":  # one speed, a tilted circle
      r = np.full(n, 1.0) * rng.uniform(0.95, 1.05, n)
      squash = rng.uniform(0.45, 1.0)
      d = np.stack([np.cos(ang), np.sin(ang) * squash], 1)
    else:  # a sphere of stars seen from the side: denser towards the rim
      r = np.sqrt(1.0 - rng.uniform(0, 1, n) ** 2)
      d = np.stack([np.cos(ang), np.sin(ang)], 1)
    radius = h * (0.18 if shape == "willow" else rng.uniform(0.21, 0.27))
    drag = 3.0 if shape == "willow" else 1.9
    vel = d * (r * radius * drag)[:, None]  # with drag k, a star travels v0 / k
    if shape == "willow":
      col = np.tile(FW_GOLD, (n, 1))
      life = rng.uniform(2.0, 2.6, n)
    elif shape == "rainbow":  # every star its own colour
      col = FW_COLORS[rng.integers(len(FW_COLORS), size=n)]
      life = rng.uniform(1.4, 2.0, n)
    else:
      col = np.tile(FW_COLORS[ci], (n, 1))
      if rng.random() < 0.5:  # two-tone
        col[rng.random(n) < 0.5] = FW_COLORS[(ci + int(rng.integers(1, len(FW_COLORS)))) % len(FW_COLORS)]
      life = rng.uniform(1.4, 2.0, n)
    self._add_stars(np.tile((x, y), (n, 1)), vel, col, life, drag)
    self.flash = np.maximum(self.flash, col.mean(0) * 0.12)

  def _splat(self, x, y, rgb):
    """Adds light at full-res points (x, y) to the half-res buffer, bilinearly."""
    x, y = x * 0.5, y * 0.5
    x0, y0 = np.floor(x).astype(np.intp), np.floor(y).astype(np.intp)
    fx, fy = (x - x0)[:, None], (y - y0)[:, None]
    # the four neighbours in one np.add.at call: its cost is mostly per call
    xi = np.concatenate([x0, x0 + 1, x0, x0 + 1])
    yi = np.concatenate([y0, y0, y0 + 1, y0 + 1])
    val = np.concatenate([rgb * ((1 - fx) * (1 - fy)), rgb * (fx * (1 - fy)),
                          rgb * ((1 - fx) * fy), rgb * (fx * fy)])
    ok = (xi >= 0) & (xi < self.bw) & (yi >= 0) & (yi < self.bh)
    np.add.at(self.buf.reshape(-1, 3), yi[ok] * self.bw + xi[ok], val[ok])

  def step(self):
    if not self.active:
      return
    dt, rng, h = 1.0 / self.fps, self.rng, self.h
    self.buf *= self.DECAY
    self.flash *= 0.72

    for ln in self.launches:
      ln[0] -= dt
      if ln[0] <= 0:
        self._launch(ln[1])
    self.launches = [ln for ln in self.launches if ln[0] > 0]

    # rockets: decelerating climb, a bright head drawn in sub-steps (a streak) and a
    # few dim gold sparks left behind
    left = []
    for rk in self.rockets:
      px, py = rk[0], rk[1]
      rk[6] += dt
      u = min(1.0, rk[6] / rk[7])
      e = 1 - (1 - u) ** 2
      rk[0], rk[1] = rk[2] + (rk[4] - rk[2]) * e, rk[3] + (rk[5] - rk[3]) * e
      s = np.linspace(0.25, 1.0, 4)
      self._splat(px + (rk[0] - px) * s, py + (rk[1] - py) * s, np.tile(FW_GOLD * 0.5, (4, 1)))
      k = 2
      self._splat(rk[0] + rng.normal(0, 2, k), rk[1] + rng.uniform(4, 14, k),
                  np.tile(FW_GOLD * 0.25, (k, 1)))
      if u >= 1.0:
        self._burst(rk[0], rk[1], rk[8])
      else:
        left.append(rk)
    self.rockets = left

    if len(self.age):
      prev = self.pos.copy()
      self.vel[:, 1] += 0.22 * h * dt  # gravity
      self.vel *= np.exp(-self.drag * dt)[:, None]
      self.pos += self.vel * dt
      self.age += dt
      t = self.age / self.life
      bright = np.clip(1.0 - t, 0.0, 1.0) ** 1.4
      bright[(t > 0.55) & (rng.random(len(t)) < 0.45)] = 0.0  # crackle as they die out
      bright[t < 0.06] *= 1.6  # the burst itself is brighter
      hot = np.clip(1.0 - t / 0.08, 0.0, 1.0)[:, None] * 0.5  # white-hot for a moment
      rgb = (self.col + (1.0 - self.col) * hot) * (bright * self.GAIN / 3)[:, None]
      for s in (1 / 3, 2 / 3, 1.0):  # sub-steps: continuous streaks, not dots
        self._splat(prev[:, 0] + (self.pos[:, 0] - prev[:, 0]) * s,
                    prev[:, 1] + (self.pos[:, 1] - prev[:, 1]) * s, rgb)
      keep = (t < 1.0) & (self.pos[:, 1] < h + 10)
      if not keep.all():
        self.pos, self.vel, self.col = self.pos[keep], self.vel[keep], self.col[keep]
        self.age, self.life, self.drag = self.age[keep], self.life[keep], self.drag[keep]

    show = self._busy()
    if show or len(self.age):
      self.afterglow = int(0.6 * self.fps)
    elif self.afterglow:
      self.afterglow -= 1
    target = 1.0 if show else 0.0
    rate = dt / (0.5 if show else 1.2)  # night falls in 0.5 s, the light comes back in 1.2 s
    self.env += max(-rate, min(rate, target - self.env))

  def render(self, img, dim=1.0):
    """The night and the light on the same picture (the background, for fireworks behind
    the person)."""
    return self.light(self.night(img, dim))

  def night(self, img, dim=1.0):
    """img dimmed (dim scales DIM) and lit up by the burst flash, in one colour lookup;
    a new image, or img itself when there is nothing to do."""
    f = 1.0 - self.DIM * dim * (3 - 2 * self.env) * self.env ** 2  # smoothstep
    fl = self.flash * dim
    if f < 0.995 or fl.max() > 0.01:
      lut = []
      for c in fl * 255:  # dim, then screen-blend the flash colour over it
        lut += [int(v * f + c - v * f * c / 255) for v in range(256)]
      img = img.point(lut)
    return img

  def light(self, img):
    """Paints the fireworks onto img in place. Upscaling and blending are the costly
    steps, so they only run on boxes around what glows: one per run of lit columns
    (bursts left and right of the head = two boxes)."""
    # Overexposure keeps the hue: where the brightest channel goes over 1, all three are
    # scaled down together. Clipping each channel on its own drifts every colour to white.
    b = self.buf
    peak = np.maximum(np.maximum(b[..., 0], b[..., 1]), b[..., 2])
    a = (b * (255.0 / np.maximum(peak, 1.0))[..., None]).astype(np.uint8)
    lit = (a[..., 0] | a[..., 1] | a[..., 2]) > 0  # max(axis=2) over 3 channels is ~10x slower
    pad = 14  # room for the glow around the stars
    cols = np.convolve(lit.any(axis=0), np.ones(2 * pad + 1), "same") > 0
    edges = np.diff(np.r_[0, cols.astype(np.int8), 0])
    for x0, x1 in zip(np.flatnonzero(edges == 1).tolist(), np.flatnonzero(edges == -1).tolist()):
      ys = np.flatnonzero(lit[:, x0:x1].any(axis=1))
      y0, y1 = max(0, int(ys[0]) - pad), min(self.bh, int(ys[-1]) + 1 + pad)
      crop = Image.fromarray(a[y0:y1, x0:x1])
      glow = crop.reduce(2).filter(ImageFilter.GaussianBlur(3)).point(self.glow_lut)
      light = ImageChops.add(crop, glow.resize(crop.size, Image.BILINEAR))
      full = (2 * x0, 2 * y0, 2 * x1, 2 * y1)
      region = img.crop(full)
      if self.BACKDROP:  # a soft shadow around the light, like the rain has
        shade = crop.convert("L").filter(ImageFilter.GaussianBlur(4)).point(self.shade_lut)
        shade = shade.resize(region.size, Image.BILINEAR)  # one channel to upscale, not three
        region = ImageChops.multiply(region, Image.merge("RGB", (shade, shade, shade)))
      img.paste(ImageChops.add(region, light.resize(region.size, Image.BILINEAR)), full[:2])
    return img


FW_LETTER_COLORS = np.array([
  (255, 195, 40), (0, 225, 255), (255, 40, 190), (40, 255, 90), (255, 110, 0), (165, 40, 255),
], np.float32) / 255.0


class WordFireworks(Fireworks):
  """Fireworks that write a word: a rocket per letter, left to right, and each burst
  throws its stars onto the shape of its letter, where they stay twinkling and dripping
  embers, so the word looks like a long-exposure photo of fireworks. When the whole word
  has shone for a while it burns out, sagging and crackling. The sky behind the person
  goes dark as for the plain fireworks (night); the word itself is in front of the person
  (light), big, over the upper part of the picture. ~8 s; picking it again starts over."""

  HEIGHT = 0.34    # letter height, of the frame height
  TOP = 0.07       # top edge of the word, of the frame height
  WIDTH = 0.90     # widest the word may get, of the frame width
  BACKDROP = 0.55  # the word goes over the face: a shadow under it keeps it readable
  STAGGER = 0.55   # s between the letters
  CLIMB = 0.4      # s a rocket climbs: a short one, from not far below its letter
  FLY = 0.45       # s for the stars to reach their places in the letter
  HOLD = 2.8       # s the whole word shines after the last letter is complete
  OUT = 1.4        # s to burn out
  DECAY = 0.78     # shorter trails than the plain fireworks: the letters must stay sharp
  LGAIN = 0.35     # light a letter star adds per frame
  DENSITY = 22     # px² of letter per star

  def __init__(self, w, h, fps, rng):
    self.font = load_font(200, "Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold")
    super().__init__(w, h, fps, rng)

  def reset(self):
    super().reset()
    self._clear_letters()

  def _clear_letters(self):
    self.letters = []  # per letter: target points (N, 2), colour
    self.home = np.zeros((0, 2), np.float32)    # every letter star: its place in the letter,
    self.origin = np.zeros((0, 2), np.float32)  # where its burst threw it from,
    self.born = np.zeros(0, np.float32)         # when (s on self.clock),
    self.lcol = np.zeros((0, 3), np.float32)    # its colour
    self.clock = 0.0
    self.out_at = None  # when the word starts burning out

  def _busy(self):
    return super()._busy() or (self.out_at is not None and self.clock < self.out_at)

  @property
  def active(self):
    return super().active or len(self.home) > 0 or self.out_at is not None

  def trigger(self, word):
    """Starts writing word (from the start, if a word is being written)."""
    w, h, f, rng = self.w, self.h, self.font, self.rng
    self.launches, self.rockets = [], []
    self._clear_letters()
    l, t, r, b = f.getbbox(word)
    scale = min(self.HEIGHT * h / (b - t), self.WIDTH * w / (r - l))
    mask = Image.new("L", (r - l + 4, b - t + 4), 0)
    ImageDraw.Draw(mask).text((2 - l, 2 - t), word, font=f, fill=255)
    ink = np.asarray(mask) > 127
    ox, oy = (w - (r - l) * scale) / 2, self.TOP * h
    for i in range(len(word)):  # each letter: its pixels between the advances
      x0, x1 = int(f.getlength(word[:i]) - l + 2), int(np.ceil(f.getlength(word[:i + 1]) - l + 2))
      ys, xs = np.nonzero(ink[:, x0:x1])
      if not len(xs):
        continue  # a space
      n = int(np.clip(len(xs) * scale * scale / self.DENSITY, 120, 600))
      pick = rng.choice(len(xs), size=min(n, len(xs)), replace=False)
      pts = np.stack([ox + (xs[pick] + x0 - 2 + rng.random(len(pick))) * scale,
                      oy + (ys[pick] - 2 + rng.random(len(pick))) * scale], 1).astype(np.float32)
      self.launches.append([len(self.letters) * self.STAGGER, len(self.letters)])
      self.letters.append((pts, FW_LETTER_COLORS[len(self.letters) % len(FW_LETTER_COLORS)]))
    self.out_at = (len(self.letters) - 1) * self.STAGGER + self.CLIMB + self.FLY + self.HOLD

  def _launch(self, li):
    cx, cy = self.letters[li][0].mean(0)
    self._rocket(cx + self.rng.uniform(-0.02, 0.02) * self.w, cy + 0.25 * self.h, cx, cy, self.CLIMB, li)

  def _burst(self, x, y, li):
    pts, col = self.letters[li]
    n, rng = len(pts), self.rng
    self.home = np.concatenate([self.home, pts])
    self.origin = np.concatenate([self.origin, np.tile(np.float32((x, y)), (n, 1))])
    self.born = np.concatenate([self.born, np.full(n, self.clock, np.float32)])
    self.lcol = np.concatenate([self.lcol, np.tile(col, (n, 1))])
    # plus a puff of loose stars around, so it reads as an explosion first
    k = 60
    ang = rng.uniform(0, 2 * np.pi, k)
    vel = np.stack([np.cos(ang), np.sin(ang)], 1) * (rng.uniform(0.3, 1.0, k) * 0.10 * self.h * 2.5)[:, None]
    self._add_stars(np.tile((x, y), (k, 1)), vel, np.tile(col, (k, 1)), rng.uniform(0.4, 0.8, k), 2.5)
    self.flash = np.maximum(self.flash, col * 0.12)

  def step(self):
    super().step()
    if self.out_at is None:
      return
    dt, rng, h = 1.0 / self.fps, self.rng, self.h
    self.clock += dt
    if not len(self.home):
      return
    age = self.clock - self.born
    u = np.clip(age / self.FLY, 0.0, 1.0)
    up = np.clip((age - dt) / self.FLY, 0.0, 1.0)
    span = self.home - self.origin
    pos = self.origin + span * (1 - (1 - u) ** 3)[:, None]  # thrown out fast, settling in
    prev = self.origin + span * (1 - (1 - up) ** 3)[:, None]
    flying = u < 1.0
    n = len(age)
    settled = ~flying
    pos[settled] += rng.normal(0.0, 1.1, (int(settled.sum()), 2)).astype(np.float32)  # twinkle
    bright = np.where(flying, 1.6, 0.55 + 0.45 * rng.random(n)).astype(np.float32)
    col = self.lcol.copy()
    col[settled & (rng.random(n) < 0.03)] = 1.0  # glitter: white sparks here and there
    k = (self.clock - self.out_at) / self.OUT
    if k > 0:  # burning out: fading, crackling, the letters sagging down
      if k >= 1.0:
        self._clear_letters()
        return
      bright *= (1.0 - k) ** 1.2
      bright[(k > 0.3) & (rng.random(n) < 0.4)] = 0.0
      sag = 0.5 * 0.25 * h * (self.clock - self.out_at) ** 2
      pos[:, 1] += sag
      prev[:, 1] += sag
    rgb = col * (bright * self.LGAIN)[:, None]
    if flying.any():  # streaks from the burst to the letter
      for s in (1 / 3, 2 / 3):
        mid = prev[flying] + (pos[flying] - prev[flying]) * s
        self._splat(mid[:, 0], mid[:, 1], rgb[flying])
    self._splat(pos[:, 0], pos[:, 1], rgb)
    # embers dripping off the finished letters
    drip = settled & (rng.random(n) < 0.012)
    m = int(drip.sum())
    if m and k <= 0:
      vel = np.stack([rng.normal(0, 12, m), rng.uniform(5, 30, m)], 1)
      self._add_stars(pos[drip], vel, self.lcol[drip] * 0.6 + FW_GOLD * 0.4, rng.uniform(0.6, 1.1, m), 0.8)
    self.afterglow = int(0.6 * self.fps)


# ---------------------------------------------------------------- shake
class Shake:
  """Camera shake after an impact: the whole picture jolts a few pixels in random
  directions, dying out within ~0.3 s."""

  def __init__(self, fps, rng):
    self.fps, self.rng = fps, rng
    self.amp = 0.0

  def kick(self, pixels):
    self.amp = max(self.amp, pixels)

  def stop(self):
    self.amp = 0.0

  @property
  def active(self):
    return self.amp >= 0.5

  def apply(self, img):
    """Returns img shifted; the uncovered edge strip keeps the unshifted picture, which
    nobody notices in a jolt this short (cheaper than zooming to hide it)."""
    if not self.active:
      return img
    dx, dy = (int(round(v)) for v in self.rng.normal(0, 1, 2) * self.amp)
    self.amp *= 0.65
    out = img.copy()
    out.paste(img, (dx, dy))
    return out


# ---------------------------------------------------------------- stamps
def fc_file(*patterns):
  """Font file of the first fontconfig pattern (family:style) that is really installed."""
  for pattern in patterns:
    try:
      out = subprocess.run(["fc-match", "-f", "%{family}|%{file}", pattern],
                           capture_output=True, text=True, check=True).stdout
    except (OSError, subprocess.CalledProcessError):
      continue
    fam, _, path = out.partition("|")
    if pattern.split(":")[0] in fam and Path(path).is_file():
      return path
  return None


def load_font(size, *patterns):
  path = fc_file(*patterns)
  return ImageFont.truetype(path, size) if path else ImageFont.load_default(size)


class Stamp:
  """A rubber stamp slammed onto the picture: it drops from big and faint onto the lower
  middle of the frame (over the chest, so the face stays free), the picture jolts on the
  impact, it holds a moment and fades. Ink with gaps and uneven density, like the real
  thing. One stamp at a time: a new one replaces the one shown."""

  WIDTH = 0.5    # of the frame width: readable in a small tile
  CENTER = 0.74  # vertical position of the centre, of the frame height
  DROP = 0.16    # s from the top of the throw to the impact
  HOLD = 2.6     # s on the picture after the impact
  FADE = 0.5     # s
  INK = 0.95     # opacity of full ink
  HALO = 0.35    # soft light rim under the ink, so it reads on a dark shirt too

  def __init__(self, w, h, fps, rng, shake):
    self.w, self.h, self.fps, self.rng, self.shake = w, h, fps, rng, shake
    self.font = load_font(100, "Red Hat Display:black", "Noto Sans:bold", "DejaVu Sans:bold")
    # made up front (~25 ms each, a dropped frame if done on the trigger); a trigger only
    # turns one at a random angle
    self.faces = {kind: self._face(text, ink) for kind, (text, ink) in STAMPS.items()}
    self.img = None   # the current stamp: ink colour (RGB) and its alpha mask (L),
    self.mask = None  # rotated, at the final size
    self.t = 0.0

  @property
  def active(self):
    return self.img is not None

  def stop(self):
    self.img = None

  def _face(self, text, ink):
    """The stamp face at its final size, RGBA: double rounded border around the text,
    ink with uneven density and gaps, a soft light rim underneath."""
    rng, f = self.rng, self.font
    l, t, r, b = f.getbbox(text)
    tw, th = r - l, b - t
    px, py = 46, 34       # padding inside the inner border
    o, i, gap = 11, 4, 7  # outer and inner border width, gap between them
    W, H = tw + 2 * (px + o + gap + i), th + 2 * (py + o + gap + i)
    a = Image.new("L", (W, H), 0)
    d = ImageDraw.Draw(a)
    d.rounded_rectangle((0, 0, W - 1, H - 1), radius=26, outline=255, width=o)
    d.rounded_rectangle((o + gap, o + gap, W - 1 - o - gap, H - 1 - o - gap), radius=16, outline=255, width=i)
    d.text(((W - tw) / 2 - l, (H - th) / 2 - t), text, font=f, fill=255)
    # ink: smooth patches of thinner ink, blotches with none, fine speckle
    def noise(cells):
      n = rng.random((max(2, H // cells), max(2, W // cells))).astype(np.float32)
      return np.asarray(Image.fromarray((n * 255).astype(np.uint8)).resize((W, H), Image.BICUBIC),
                        np.float32) / 255.0
    density = 0.82 + 0.18 * noise(40)
    gaps = np.where(noise(9) < 0.13, 0.35, 1.0) * np.where(rng.random((H, W)) < 0.03, 0.4, 1.0)
    alpha = np.asarray(a, np.float32) / 255.0 * density * gaps * self.INK
    stamp = Image.new("RGBA", (W, H), ink)
    stamp.putalpha(Image.fromarray((alpha * 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(0.7)))
    scale = self.WIDTH * self.w / W
    stamp = stamp.resize((round(W * scale), round(H * scale)), Image.LANCZOS)
    halo = Image.new("RGBA", stamp.size, (255, 255, 255))
    halo.putalpha(stamp.getchannel("A").filter(ImageFilter.MaxFilter(5)).filter(ImageFilter.GaussianBlur(5))
                  .point([int(v * self.HALO) for v in range(256)]))
    return Image.alpha_composite(halo, stamp)

  def trigger(self, kind):
    stamp = self.faces[kind].rotate(self.rng.uniform(6, 13) * self.rng.choice((-1, 1)),
                                    Image.BICUBIC, expand=True)
    self.img, self.mask = stamp.convert("RGB"), stamp.getchannel("A")
    self.cx = self.w * (0.5 + self.rng.uniform(-0.04, 0.04))
    self.cy = self.h * self.CENTER
    self.t = 0.0
    self.hit = False

  def step(self):
    if self.img is None:
      return
    self.t += 1.0 / self.fps
    if not self.hit and self.t >= self.DROP:
      self.hit = True
      self.shake.kick(0.014 * self.h)
    if self.t >= self.DROP + self.HOLD + self.FADE:
      self.img = None

  def render(self, img):
    """Pastes the stamp onto img in place."""
    if self.img is None:
      return img
    t = self.t
    if t < self.DROP:  # thrown down: shrinking faster and faster, ink getting solid
      u = t / self.DROP
      scale, alpha = 2.3 - 1.3 * u * u, 0.25 + 0.75 * u
    else:  # a little squash on the impact, then still; fading at the end
      k = (t - self.DROP) * self.fps
      scale = 0.96 if k < 2 else 1.0
      alpha = min(1.0, (self.DROP + self.HOLD + self.FADE - t) / self.FADE)
    s, mask = self.img, self.mask
    if scale != 1.0:
      size = (max(1, round(s.width * scale)), max(1, round(s.height * scale)))
      s, mask = s.resize(size, Image.BILINEAR), mask.resize(size, Image.BILINEAR)
    if alpha < 0.999:
      mask = mask.point([int(v * alpha) for v in range(256)])
    img.paste(s, (round(self.cx - s.width / 2), round(self.cy - s.height / 2)), mask)
    return img


# ---------------------------------------------------------------- déjà vu
class DejaVu:
  """"A glitch in the Matrix": the picture tears, the last SECONDS play once more (whatever
  was on screen, effects included), and it tears back to live, like the black cat walking
  by twice. Keeps the last SECONDS of output frames for it; those are only references to
  frames that exist anyway (~125 MB at 720p), so it costs no work per frame."""

  SECONDS = 1.5
  GLITCH = 3  # frames of tearing on the way in and on the way out

  def __init__(self, w, h, fps, rng):
    self.w, self.h, self.rng = w, h, rng
    self.past = collections.deque(maxlen=int(self.SECONDS * fps))
    self.replay = None  # the frames being played again
    self.i = 0

  @property
  def active(self):
    return self.replay is not None

  def trigger(self):
    if self.replay is None and len(self.past) >= self.past.maxlen // 2:
      self.replay, self.i = list(self.past), 0

  def stop(self):
    self.replay = None
    self.past.clear()

  def frame(self, live):
    """Takes the live output frame (bytes) and returns the one to send."""
    if self.replay is None:
      self.past.append(live)
      return live
    g, n, i = self.GLITCH, len(self.replay), self.i
    self.i += 1
    if i < g:  # tearing into the past
      return self._glitch(live if i < g - 1 else self.replay[0], (i + 1) / g)
    if i < g + n:
      return self.replay[i - g]
    if i < 2 * g + n:  # and back
      return self._glitch(live, 1.0 - (i - g - n) / g)
    self.stop()  # fresh frames only, the next one does not replay this one
    self.past.append(live)
    return live

  def _glitch(self, data, strength):
    """A torn frame: colour channels apart, horizontal bands shifted, a green cast."""
    rng, w, h = self.rng, self.w, self.h
    img = Image.frombytes("RGB", (w, h), data)
    r, g, b = img.split()
    k = int(6 + 18 * strength)
    img = Image.merge("RGB", (ImageChops.offset(r, k, 0), g, ImageChops.offset(b, -k, 0)))
    for _ in range(int(rng.integers(4, 9))):
      y, bh = int(rng.integers(0, h - 8)), int(rng.integers(6, 50))
      band = img.crop((0, y, w, min(h, y + bh)))
      img.paste(ImageChops.offset(band, int(rng.normal(0, 45 * strength)), 0), (0, y))
    return Renderer.tint(img, 0.4 * strength).tobytes()


# ---------------------------------------------------------------- be right back
class Away:
  """The "be right back" card: the whole picture blurred hard and dimmed (the room stays
  private while you are gone), a big glowing BRB in Matrix green and the Czech line under
  it. The glow breathes slowly, so the others can tell the picture is live, not frozen.
  On while the "brb" mode is; fades in and out."""

  TEXT = ("BRB", "Hned jsem zpátky")
  BLUR = 48    # px
  DIM = 0.45
  FADE = 0.4   # s
  BREATH = 2.4  # s per glow cycle

  def __init__(self, w, h, fps):
    self.w, self.h, self.dt = w, h, 1.0 / fps
    self.on = False
    self.level = 0.0  # 0 = the live picture .. 1 = the card
    self.t = 0.0
    self.dim_lut = [int(v * self.DIM) for v in range(256)] * 3
    self._make()

  def _make(self):
    w, h = self.w, self.h
    big = load_font(round(0.30 * h), "Red Hat Display:black", "Noto Sans:bold", "DejaVu Sans:bold")
    small = load_font(round(0.065 * h), "Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold")
    (l1, t1, r1, b1), (l2, t2, r2, b2) = big.getbbox(self.TEXT[0]), small.getbbox(self.TEXT[1])
    pad, gap = round(0.06 * h), round(0.045 * h)
    W = max(r1 - l1, r2 - l2) + 2 * pad
    H = (b1 - t1) + gap + (b2 - t2) + 2 * pad
    head, line = Image.new("L", (W, H), 0), Image.new("L", (W, H), 0)
    ImageDraw.Draw(head).text(((W - (r1 - l1)) / 2 - l1, pad - t1), self.TEXT[0], font=big, fill=255)
    ImageDraw.Draw(line).text(((W - (r2 - l2)) / 2 - l2, pad + (b1 - t1) + gap - t2), self.TEXT[1],
                              font=small, fill=255)
    self.core = ImageChops.lighter(head, line)
    self.glow = self.core.filter(ImageFilter.MaxFilter(7)).filter(ImageFilter.GaussianBlur(round(0.025 * h)))
    # near-white BRB like the heads of the rain streams, the line in Matrix green
    self.rgb = Image.composite(Image.new("RGB", (W, H), tuple(int(v) for v in HEAD)),
                               Image.new("RGB", (W, H), (120, 255, 150)), head)
    self.pos = ((w - W) // 2, (h - H) // 2)

  @property
  def active(self):
    return self.on or self.level > 0.0

  def stop(self):
    self.on, self.level = False, 0.0

  def step(self):
    self.t += self.dt
    target = 1.0 if self.on else 0.0
    rate = self.dt / self.FADE
    self.level += max(-rate, min(rate, target - self.level))

  def render(self, img):
    if self.level <= 0.0:
      return img
    card = blur_image(img, self.BLUR).point(self.dim_lut)
    g = 0.55 + 0.35 * (0.5 + 0.5 * np.sin(2 * np.pi * self.t / self.BREATH))
    mask = ImageChops.lighter(self.core, self.glow.point([int(v * g) for v in range(256)]))
    card.paste(self.rgb, self.pos, mask)
    if self.level < 1.0:
      card = Image.blend(img, card, (3 - 2 * self.level) * self.level ** 2)  # smoothstep
    return card


# ---------------------------------------------------------------- ship computer
class ShipComputer:
  """"Ship computer" mode: instead of the whole picture only your head, cut out and
  enlarged, floats on the dark glass of an old cool blue-white CRT: scanlines, a phosphor
  glow, a faint flicker, a slow rolling band, dark rounded corners. The face detector
  finds the head (its box smoothed over time, so the picture follows you calmly), the
  person mask cuts it from the room and an oval ending under the chin drops the
  shoulders. Switching on and off works like an old TV: the picture opens out of a bright
  line, and collapses into one and then into a dot."""

  HEAD = 0.80                 # head, hair to chin, of the screen height
  TINT = (0.82, 0.95, 1.12)   # cool blue-white phosphor
  DESAT = 0.6                 # how much colour goes
  GLASS = (6, 10, 16)         # the dark screen around the head
  SCAN = 0.70                 # brightness at the middle of a dark scanline
  ON, OFF = 0.35, 0.35        # s: opening, collapsing
  FOLLOW = 0.25               # how fast the framing follows the face (per detection)

  def __init__(self, w, h, fps, rng):
    self.w, self.h, self.dt, self.rng = w, h, 1.0 / fps, rng
    self.on = False
    self.state, self.t = "off", 0.0  # off | opening | on | closing
    self.box = None  # smoothed face box
    self.dy = 0.0    # smoothed vertical shift that centres what is visible of the head
    # the glass: scanlines (soft, period 4 px, so they do not shimmer when scaled down),
    # a vignette and rounded corners; multiplied over the head, and the empty screen
    y, x = np.mgrid[0:h, 0:w].astype(np.float32)
    nx, ny = (x - w / 2) / (w / 2), (y - h / 2) / (h / 2)
    scan = 1.0 - (1.0 - self.SCAN) * (0.5 - 0.5 * np.cos(2 * np.pi * y / 4))
    vign = np.clip(1.0 - 0.32 * (nx ** 2 + ny ** 2), 0.0, 1.0)
    corners = np.clip((1.0 - (np.abs(nx) ** 10 + np.abs(ny) ** 10)) * 14, 0.0, 1.0)
    screen = Image.fromarray((scan * vign * corners * 255).astype(np.uint8))
    self.screen = Image.merge("RGB", (screen, screen, screen))
    self.glass = ImageChops.multiply(Image.new("RGB", (w, h), self.GLASS), self.screen)
    self.glow_lut = [int(v * 0.3) for v in range(256)] * 3
    self.vis_lut = [255 if v > 40 else 0 for v in range(256)]
    self.band_lut = [min(255, int(v * 1.12) + 3) for v in range(256)] * 3

  @property
  def active(self):
    return self.state != "off"

  def stop(self):
    self.on, self.state = False, "off"

  def step(self, face):
    if face is not None:
      self.box = np.array(face, np.float32) if self.box is None else self.box + self.FOLLOW * (face - self.box)
    self.t += self.dt
    if self.on and self.state in ("off", "closing"):
      self.state, self.t = "opening", 0.0
    elif not self.on and self.state in ("on", "opening"):
      self.state, self.t = "closing", 0.0
    elif self.state == "opening" and self.t >= self.ON:
      self.state = "on"
    elif self.state == "closing" and self.t >= self.OFF:
      self.state = "off"

  def _matrix(self, gain):
    m = []  # out = TINT * gain * ((1 - DESAT) * rgb + DESAT * luma(rgb))
    for i, k in enumerate(self.TINT):
      row = [k * gain * self.DESAT * l for l in (0.299, 0.587, 0.114)]
      row[i] += k * gain * (1.0 - self.DESAT)
      m += row + [0.0]
    return tuple(m)

  @staticmethod
  def _grab(img, src, size):
    """img's region src (float box, may reach past the edges) scaled to size."""
    if src[0] >= 0 and src[1] >= 0 and src[2] <= img.width and src[3] <= img.height:
      return img.resize(size, Image.BILINEAR, box=src)  # sub-pixel exact
    return img.crop(tuple(round(v) for v in src)).resize(size, Image.BILINEAR)  # black past the edge

  def _screen(self, raw, person):
    """The full screen: the head on the glass."""
    w, h = self.w, self.h
    out = self.glass.copy()
    if self.box is None:
      return out  # no face seen yet: an empty screen
    fx1, fy1, fx2, fy2 = (float(v) for v in self.box)
    fw, fh = fx2 - fx1, fy2 - fy1
    top, bottom = fy1 - 0.68 * fh, fy2 + 0.12 * fh  # hair .. just under the chin
    s = self.HEAD * h / (bottom - top)
    cx, cy = (fx1 + fx2) / 2, (top + bottom) / 2
    # the head lands in the middle of the screen; only the box around its oval is worked on
    rx, ry = 0.66 * fw * s, 0.52 * (bottom - top) * s
    X0, Y0 = max(0, int(w / 2 - rx * 1.1)), max(0, int(h / 2 - ry * 1.05))
    X1, Y1 = min(w, int(w / 2 + rx * 1.1)), min(h, int(h / 2 + ry * 1.05))
    if X1 - X0 < 8 or Y1 - Y0 < 8:
      return out
    src = (cx + (X0 - w / 2) / s, cy + (Y0 - h / 2) / s, cx + (X1 - w / 2) / s, cy + (Y1 - h / 2) / s)
    size = (X1 - X0, Y1 - Y0)
    head = self._grab(raw, src, size)
    oval = Image.new("L", (size[0] // 4 + 1, size[1] // 4 + 1), 0)
    ox, oy = (w / 2 - X0) / 4, (h / 2 - Y0) / 4
    ImageDraw.Draw(oval).ellipse((ox - rx / 4, oy - ry / 4, ox + rx / 4, oy + ry / 4), fill=255)
    alpha = oval.filter(ImageFilter.GaussianBlur(3)).resize(size, Image.BILINEAR)
    if person is not None:
      alpha = ImageChops.multiply(alpha, self._grab(person, src, size))
    head = head.convert("RGB", self._matrix(0.95 * self.rng.uniform(0.95, 1.0)))  # with a flicker
    # Centre what is really visible, the oval as the person mask cuts it (short hair, a
    # high collar), not the oval itself: shift it all vertically, smoothly, and clip
    # whatever the shift pushes past the edge.
    vis = alpha.point(self.vis_lut).getbbox()
    if vis:
      self.dy += 0.2 * (h / 2 - (Y0 + (vis[1] + vis[3]) / 2) - self.dy)
    dy = int(round(self.dy))
    cut_top, cut_bottom = max(0, -(Y0 + dy)), max(0, Y1 + dy - h)
    if size[1] - cut_top - cut_bottom < 8:
      return out
    if cut_top or cut_bottom:
      crop = (0, cut_top, size[0], size[1] - cut_bottom)
      head, alpha = head.crop(crop), alpha.crop(crop)
      size = head.size
    box = (X0, Y0 + dy + cut_top, X1, Y0 + dy + cut_top + size[1])
    region = out.crop(box)
    region.paste(head, (0, 0), alpha)
    glow = region.reduce(4).filter(ImageFilter.GaussianBlur(4)).resize(size, Image.BILINEAR).point(self.glow_lut)
    region = ImageChops.multiply(ImageChops.add(region, glow), self.screen.crop(box))
    out.paste(region, box[:2])
    # a slightly brighter band rolling slowly down the screen
    by = int((self.t / 5.0 % 1.0) * (h + 80)) - 80
    band = (0, max(0, by), w, min(h, by + 60))
    if band[3] > band[1]:
      out.paste(out.crop(band).point(self.band_lut), band[:2])
    return out

  def render(self, img, raw, person):
    """img: the picture as it would be without this mode (shown while it is off)."""
    if self.state == "off":
      return img
    screen = self._screen(raw, person)
    if self.state == "on":
      return screen
    w, h = self.w, self.h
    k = min(1.0, self.t / (self.ON if self.state == "opening" else self.OFF))
    if self.state == "opening":  # a bright line opening up into the picture
      sx, sy = 1.0, max(0.004, k ** 0.7)
    elif k < 0.7:  # closing: down to a line ..
      sx, sy = 1.0, max(0.004, 1.0 - k / 0.7)
    else:  # .. and the line down to a dot
      sx, sy = max(0.004, 1.0 - (k - 0.7) / 0.3), 0.004
    out = Image.new("RGB", (w, h))
    part = screen.resize((max(2, int(w * sx)), max(2, int(h * sy))), Image.BILINEAR)
    boost = 1.0 + 2.0 * (1.0 - sy)  # squeezed light is brighter
    part = part.point([min(255, int(v * boost) + int(60 * (1.0 - sy))) for v in range(256)] * 3)
    out.paste(part, ((w - part.width) // 2, (h - part.height) // 2))
    return out


# ---------------------------------------------------------------- the head, for effects around it
class FaceTrack:
  """Where the head is: the face box smoothed over time, or, while no face has been seen,
  a guess from the top of the person mask (or the middle of the frame)."""

  FOLLOW = 0.35

  def __init__(self, w, h):
    self.w, self.h = w, h
    self.box = None

  def update(self, face):
    if face is not None:
      self.box = np.array(face, np.float32) if self.box is None else self.box + self.FOLLOW * (face - self.box)

  def head(self, person):
    """(centre x, top of the hair, face width, face height) in frame pixels."""
    if self.box is not None:
      x1, y1, x2, y2 = (float(v) for v in self.box)
      return (x1 + x2) / 2, y1 - 0.55 * (y2 - y1), x2 - x1, y2 - y1
    w, h = self.w, self.h
    if person is not None:
      m = np.asarray(person.reduce(8)) > 128
      rows = np.flatnonzero(m.any(axis=1))
      if len(rows):
        xs = np.flatnonzero(m[min(rows[0] + 4, m.shape[0] - 1)])
        return (xs.mean() * 8 if len(xs) else w / 2), rows[0] * 8.0, 0.13 * w, 0.3 * h
    return w / 2, 0.15 * h, 0.13 * w, 0.3 * h


# ---------------------------------------------------------------- confetti
class Confetti:
  """Two confetti cannons in the bottom corners: a few hundred paper pieces shoot up and
  across, then flutter down in front of the person, tumbling (darker and lighter as they
  flip over) and swaying. ~6 s; picking it again fires again."""

  COLORS = np.array([(255, 45, 70), (255, 200, 0), (30, 190, 255), (60, 225, 90),
                     (255, 90, 205), (255, 135, 0), (150, 85, 255), (245, 245, 245)], np.float32)

  def __init__(self, w, h, fps, rng):
    self.w, self.h, self.dt, self.rng = w, h, 1.0 / fps, rng
    self.stop()

  def stop(self):
    self.volleys = []  # [seconds until it fires, pieces per cannon]
    z = np.zeros
    self.pos, self.vel = z((0, 2), np.float32), z((0, 2), np.float32)
    self.size, self.theta, self.spin = z(0, np.float32), z(0, np.float32), z(0, np.float32)
    self.phi, self.flip, self.sway = z(0, np.float32), z(0, np.float32), z(0, np.float32)
    self.ci = z(0, np.intp)
    self.t = 0.0

  @property
  def active(self):
    return bool(self.volleys) or len(self.pos) > 0

  def trigger(self):
    self.volleys += [[0.0, 130], [0.45, 70]]

  def _fire(self, n):
    rng, w, h = self.rng, self.w, self.h
    for side in (-1, 1):  # the left cannon aims up and to the right, the right one mirrored
      a = rng.normal(np.radians(-90 - side * 34), np.radians(16), n)
      speed = rng.uniform(1.3, 2.7, n) * h
      pos = np.stack([w * (0.5 + side * 0.47) + rng.normal(0, 0.01 * w, n), np.full(n, 1.02 * h)], 1)
      new = {
        "pos": pos, "vel": np.stack([np.cos(a), np.sin(a)], 1) * speed[:, None],
        "size": rng.uniform(0.024, 0.04, n) * h, "theta": rng.uniform(0, np.pi, n),
        "spin": rng.normal(0, 4, n), "phi": rng.uniform(0, 2 * np.pi, n),
        "flip": rng.uniform(6, 14, n) * rng.choice((-1, 1), n), "sway": rng.uniform(0, 2 * np.pi, n),
      }
      for k, v in new.items():
        setattr(self, k, np.concatenate([getattr(self, k), np.asarray(v, np.float32)]))
      self.ci = np.concatenate([self.ci, rng.integers(len(self.COLORS), size=n)])

  def step(self):
    if not self.active:
      return
    dt, h = self.dt, self.h
    self.t += dt
    for v in self.volleys:
      v[0] -= dt
      if v[0] <= 0:
        self._fire(v[1])
    self.volleys = [v for v in self.volleys if v[0] > 0]
    if len(self.pos):
      self.vel[:, 1] += 0.8 * h * dt               # gravity, against
      self.vel *= np.exp(-2.6 * dt)                # a lot of air drag: paper flutters
      self.vel[:, 0] += np.sin(self.t * 2.6 + self.sway) * 0.35 * h * dt  # swaying
      self.pos += self.vel * dt
      self.theta += self.spin * dt
      self.phi += self.flip * dt
      keep = self.pos[:, 1] < 1.06 * h
      if not keep.all():
        for k in ("pos", "vel", "size", "theta", "spin", "phi", "flip", "sway", "ci"):
          setattr(self, k, getattr(self, k)[keep])

  def render(self, img):
    """Draws the pieces onto img in place: small polygons, flat colours, cheap."""
    if not len(self.pos):
      return img
    a = (self.size * 0.5)[:, None]
    b = a * 0.55 * np.cos(self.phi)[:, None]  # seen edge-on as it flips over
    c, s = np.cos(self.theta)[:, None], np.sin(self.theta)[:, None]
    u, v = np.concatenate([c * a, s * a], 1), np.concatenate([-s * b, c * b], 1)
    corners = np.stack([self.pos + u + v, self.pos + u - v, self.pos - u - v, self.pos - u + v], 1)
    cols = (self.COLORS[self.ci] * (0.55 + 0.45 * np.abs(np.cos(self.phi)))[:, None]).astype(int)
    d = ImageDraw.Draw(img)
    for poly, col in zip(corners.reshape(-1, 8).tolist(), cols.tolist()):
      d.polygon(poly, fill=tuple(col))
    return img


# ---------------------------------------------------------------- hallelujah
class Hallelujah:
  """"Hallelujah" (it finally works): warm golden rays fan out from behind your head, slowly
  turning, and a glowing golden halo hovers over it, bobbing gently. ~5.5 s."""

  IN, HOLD, OUT = 0.7, 3.8, 1.0
  RAYS = 14
  GOLD = (255, 214, 120)

  def __init__(self, w, h, fps, rng):
    self.w, self.h, self.dt, self.rng = w, h, 1.0 / fps, rng
    q = 4
    self.yy, self.xx = np.mgrid[0:h // q, 0:w // q].astype(np.float32)
    self.luts = [[int(v * c / 255) for v in range(256)] for c in self.GOLD]
    self.t = None

  @property
  def active(self):
    return self.t is not None

  def stop(self):
    self.t = None

  def trigger(self, head):
    self.t = 0.0
    fw = head[2]
    # the halo: a thin golden ring seen from a little above, with a soft glow
    W, H = int(1.3 * fw) + 40, int(0.4 * fw) + 40
    ring = Image.new("L", (W, H), 0)
    ImageDraw.Draw(ring).ellipse((20, 20, W - 20, H - 20), outline=255, width=max(4, int(0.075 * fw)))
    glow = ring.filter(ImageFilter.GaussianBlur(8))
    self.halo_mask = ImageChops.lighter(ring, glow.point([min(255, int(v * 2.6)) for v in range(256)]))
    self.halo_rgb = Image.composite(Image.new("RGB", (W, H), (255, 246, 205)),
                                    Image.new("RGB", (W, H), self.GOLD), ring)

  def step(self):
    if self.t is not None:
      self.t += self.dt
      if self.t >= self.IN + self.HOLD + self.OUT:
        self.t = None

  def _env(self):
    t = self.t
    e = t / self.IN if t < self.IN else 1.0 if t < self.IN + self.HOLD else 1.0 - (t - self.IN - self.HOLD) / self.OUT
    return max(0.0, min(1.0, e))

  def rays(self, bg, head):
    """The rays on the background (behind the person); a new image."""
    e, q = self._env(), 4
    cx, top, fw, fh = head
    dx, dy = self.xx - cx / q, self.yy - (top + 0.55 * fh) / q
    ang, r = np.arctan2(dy, dx), np.hypot(dx, dy)
    v = (0.5 + 0.5 * np.cos(self.RAYS * ang + self.t * 0.45)) ** 5 * np.exp(-r / (0.5 * self.h / q))
    core = np.exp(-(r / (0.14 * self.h / q)) ** 2)  # a bright glow right behind the head
    light = Image.fromarray((np.clip(e * (1.0 * v + 0.7 * core + 0.06), 0, 1) * 255).astype(np.uint8))
    light = light.resize((self.w, self.h), Image.BILINEAR)
    bg = bg.point([int(v * (1.0 - 0.3 * e)) for v in range(256)] * 3)  # a light wall would swallow them
    return ImageChops.screen(bg, Image.merge("RGB", [light.point(lut) for lut in self.luts]))

  def halo(self, img, head):
    """The halo over the head, in front; img in place."""
    e = self._env()
    cx, top, fw, fh = head
    y = top - 0.02 * fh + 0.03 * fh * np.sin(self.t * 2.2)
    mask = self.halo_mask.point([int(v * e) for v in range(256)])
    img.paste(self.halo_rgb, (int(cx - mask.width / 2), int(y - mask.height / 2)), mask)
    return img


# ---------------------------------------------------------------- mind blown
class Sparks(Fireworks):
  """Bare stars, no rockets and no night: for bursts other effects throw."""
  DIM = 0.0
  DECAY = 0.75


SMOKE = np.array([  # temperature -> colour of the mushroom cloud
  (0.0, 95, 90, 88), (0.2, 110, 58, 42), (0.4, 205, 75, 25), (0.6, 255, 145, 40),
  (0.8, 255, 212, 120), (1.0, 255, 250, 225)], np.float32)


class MindBlown:
  """Mind blown: a white flash and a jolt, the top of your head bursts in sparks and a
  small atomic mushroom cloud boils up right out of it: a fireball rising on a short
  column of smoke and rolling into a cap that cools from white-hot through orange to
  brown-grey, while a shockwave ring races out. Sized by the face (the cap about as wide
  as the head) and shrunk further when there is not enough room above the head; the
  picture itself stays as it is. The bang is the point, so the aftermath is short: ~3 s."""

  RISE = 1.4           # s for the cap to reach its height
  FADE_AT, END = 2.3, 3.2
  COOL = 1.5           # s scale of the cooling, white-hot to dark, before it fades
  CAP, DOME, STEM = 80, 22, 34  # puffs

  def __init__(self, w, h, fps, rng, shake):
    self.w, self.h, self.dt, self.rng, self.shake = w, h, 1.0 / fps, rng, shake
    self.sparks = Sparks(w, h, fps, rng)
    self.discs = {}
    self.t = None

  @property
  def active(self):
    return self.t is not None or self.sparks.active

  def stop(self):
    self.t = None
    self.sparks.stop()

  def _disc(self, r):
    """Soft round puff mask of radius r (half-res px), cached."""
    r = max(2, int(r))
    if r not in self.discs:
      yy, xx = np.mgrid[-r:r + 1, -r:r + 1]
      a = np.clip(1.0 - np.hypot(xx, yy) / r, 0, 1) ** 1.2  # soft: overlapping puffs merge into smoke
      self.discs[r] = Image.fromarray((a * 255).astype(np.uint8))
    return self.discs[r]

  def trigger(self, head):
    rng = self.rng
    self.t = 0.0
    cx, top, fw, fh = head
    self.base = (cx, top + 0.1 * fh)  # where it comes out of the head
    # full size: a column half a face high, a cap about as wide as the head; smaller if the
    # top of the frame is in the way (cap top ~ column + 2.3 tube radii above the head)
    stem, cap = 0.55 * fh, 0.5 * fw
    need = stem + 2.3 * 0.42 * cap
    f = min(1.0, max(0.5, (self.base[1] - 0.01 * self.h) / need))
    self.stem_h, self.cap_r = stem * f, cap * f
    # still no room (the head at the top edge): it grows out of the forehead instead, so
    # that the whole mushroom is in the picture
    self.base = (cx, max(self.base[1], 0.01 * self.h + need * f))
    self.cap = np.stack([rng.uniform(0, 2 * np.pi, self.CAP), rng.uniform(0, 2 * np.pi, self.CAP),
                         rng.uniform(0.75, 1.25, self.CAP), rng.uniform(0.85, 1.0, self.CAP)], 1)
    self.dome = np.stack([rng.uniform(-1, 1, self.DOME), rng.uniform(0, 1, self.DOME),
                          rng.uniform(0.8, 1.2, self.DOME), rng.uniform(0.85, 1.0, self.DOME)], 1)
    self.stem = np.stack([rng.uniform(0, 1, self.STEM), rng.normal(0, 1, self.STEM),
                          rng.uniform(0.8, 1.2, self.STEM), rng.uniform(0.85, 1.0, self.STEM)], 1)
    # the top of the head bursts
    n = 120
    a = rng.uniform(np.pi, 2 * np.pi, n)  # upwards half
    sp = rng.uniform(0.2, 1.0, n) * 2.0 * self.cap_r * 2.0  # with drag 2: they get ~2 cap radii far
    self.sparks._add_stars(np.tile(self.base, (n, 1)), np.stack([np.cos(a), np.sin(a)], 1) * sp[:, None],
                           SMOKE[rng.integers(3, 6, n), 1:] / 255.0, rng.uniform(0.5, 1.1, n), 2.0)
    self.shake.kick(0.025 * self.h)

  def step(self):
    self.sparks.step()
    if self.t is None:
      return
    t0 = self.t
    self.t += self.dt
    if t0 < 0.4 <= self.t:
      self.shake.kick(0.015 * self.h)  # the rumble after the bang
    if self.t >= self.END:
      self.t = None

  @staticmethod
  def _colour(temp):
    return np.stack([np.interp(temp, SMOKE[:, 0], SMOKE[:, i]) for i in (1, 2, 3)], -1)

  def render(self, img):
    """The whole picture with the explosion: a new image."""
    w, h, t = self.w, self.h, self.t
    if t is None:  # only sparks left
      return self.sparks.light(img)
    bx, by = self.base
    # light: the white flash, then the fireball glow warming the whole picture
    flash, warm = max(0.0, 1.0 - t / 0.25) * 0.7, max(0.0, 1.0 - t / 1.4) * 0.22
    if flash > 0 or warm > 0:
      lut = []
      for c in (255 * flash + 255 * warm, 255 * flash + 140 * warm, 255 * flash + 40 * warm):
        c = min(255.0, c)
        lut += [int(v + c - v * c / 255) for v in range(256)]
      img = img.point(lut)
    # the shockwave: a flat bright ring racing out from the head
    if 0.1 <= t < 1.0:
      u = (t - 0.1) / 0.9
      q, rx = 4, u * 0.9 * w
      ring = Image.new("L", (w // q, h // q), 0)
      ImageDraw.Draw(ring).ellipse(((bx - rx) / q, (by - 0.16 * rx) / q, (bx + rx) / q, (by + 0.16 * rx) / q),
                                   outline=int(255 * (1 - u) ** 1.5), width=3)
      ring = ring.filter(ImageFilter.GaussianBlur(1.5)).resize((w, h), Image.BILINEAR)
      img = ImageChops.add(img, Image.merge("RGB", (ring, ring, ring.point([int(v * 0.8) for v in range(256)]))))
    img = self._cloud(img, t, bx, by)
    return self.sparks.light(img)

  def _cloud(self, img, t, bx, by):
    w, h = self.w, self.h
    k = 1 - (1 - min(1.0, t / self.RISE)) ** 2.5
    Rm = (0.15 + 0.85 * k) * self.cap_r * (1 + 0.15 * max(0.0, t - self.RISE) / 4)  # ring radius, still growing
    rm = 0.42 * Rm                              # tube radius
    cy = by - self.stem_h * k - 0.6 * rm        # the cap rises on its column
    stem_w = 0.3 * Rm
    cool = max(0.0, t - 0.2)
    fade = 1.0 if t < self.FADE_AT else max(0.0, 1.0 - (t - self.FADE_AT) / (self.END - self.FADE_AT))
    puffs = []  # (x, y, r, temperature, shade), drawn back to front
    # the column, scrolling up
    for v0, jit, sz, sh in self.stem.tolist():
      v = (v0 + t * 0.35) % 1.0
      y = by - v * max(0.0, by - cy)
      puffs.append((bx + jit * stem_w * 0.35, y, stem_w * sz * (1 + 0.7 * (1 - v)),
                    0.95 - cool / (0.8 * self.COOL), sh, 0.0))
    # the cap: puffs on a rolling torus (seen a little from above) and a dome on top
    ring = []
    for th, ph0, sz, sh in self.cap.tolist():
      ph = ph0 + t * 1.3  # rolling: up on the outside, down on the inside
      rr = Rm + rm * np.cos(ph)
      x, y = bx + rr * np.cos(th), cy - rm * np.sin(ph) + 0.18 * rr * np.sin(th)
      temp = (1.05 - cool / self.COOL) * (0.8 + 0.25 * -np.cos(ph))  # the inside of the roll stays hotter
      ring.append((np.sin(th), (x, y, rm * 1.0 * sz, temp, sh, 0.25)))
    ring.sort(key=lambda p: p[0])
    dome = [(bx + u * Rm * 0.6, cy - rm * (0.6 + 0.5 * hgt), rm * 1.15 * sz, 1.0 - cool / (0.95 * self.COOL), sh, 0.25)
            for u, hgt, sz, sh in self.dome.tolist()]
    # back to front: the column, the far side of the ring, the dome, the near side
    order = puffs + [p for d, p in ring if d < 0] + dome + [p for d, p in ring if d >= 0]
    if not order:
      return img
    arr = np.array(order, np.float32)
    xs, ys, rs = arr[:, 0], arr[:, 1], np.maximum(arr[:, 2], 2.0)
    x0, y0 = int(max(0, (xs - rs).min() - 4)), int(max(0, (ys - rs).min() - 4))
    x1, y1 = int(min(w, (xs + rs).max() + 4)), int(min(h, (ys + rs).max() + 4))
    if x1 - x0 < 8 or y1 - y0 < 8:
      return img
    # puffs painted at half resolution onto a layer, back to front, then scaled up
    W, H = (x1 - x0) // 2 + 1, (y1 - y0) // 2 + 1
    rgb, alpha = Image.new("RGB", (W, H)), Image.new("L", (W, H), 0)
    cols = self._colour(np.clip(arr[:, 3] + 0.06 * np.sin(t * 9 + xs), 0.0, 1.0)) * arr[:, 4:5]
    for (x, y, r, _tmp, _sh, hl), col in zip(order, cols.tolist()):
      r2 = max(2, int(r / 2))
      mask = self._disc(r2)
      pos = (int((x - x0) / 2) - r2, int((y - y0) / 2) - r2)
      rgb.paste(tuple(int(c) for c in col), pos, mask)
      alpha.paste(255, pos, mask)
      if hl:  # a lighter top-left on the cap puffs: they look round
        hr = max(2, int(r2 * 0.6))
        rgb.paste(tuple(min(255, int(c * 1.08 + 6)) for c in col),
                  (pos[0] + r2 - hr - int(r2 * 0.2), pos[1] + r2 - hr - int(r2 * 0.28)), self._disc(hr))
    size = (x1 - x0, y1 - y0)
    rgb, alpha = rgb.filter(ImageFilter.GaussianBlur(2)), alpha.filter(ImageFilter.GaussianBlur(2))
    if fade < 1.0:
      alpha = alpha.point([int(v * fade) for v in range(256)])
    img.paste(rgb.resize(size, Image.BILINEAR), (x0, y0), alpha.resize(size, Image.BILINEAR))
    return img


# ---------------------------------------------------------------- privacy
class Privacy:
  """The whole picture blurred beyond recognition, at once (someone walked in behind you);
  it comes back with a short fade. A filter: Clear all leaves it alone."""

  BLUR = 70
  OFF = 0.3  # s

  def __init__(self, fps):
    self.dt = 1.0 / fps
    self.on, self.level = False, 0.0
    self.dim = [int(v * 0.85) for v in range(256)] * 3

  @property
  def active(self):
    return self.on or self.level > 0.0

  def step(self):
    self.level = 1.0 if self.on else max(0.0, self.level - self.dt / self.OFF)

  def render(self, img):
    blurred = blur_image(img, self.BLUR).point(self.dim)
    return blurred if self.level >= 1.0 else Image.blend(img, blurred, self.level)


# ---------------------------------------------------------------- winter
def make_hat(width):
  """A red winter hat with a white fur brim and a pompom on a tip flopping to the right,
  RGBA, width px wide; returns (hat, y of the middle of the brim)."""
  W, H = 400, 330
  img = Image.new("RGBA", (W, H))
  d = ImageDraw.Draw(img)
  red, dark, white, shade = (205, 25, 35, 255), (150, 12, 25, 255), (250, 250, 250, 255), (205, 210, 220, 255)
  d.polygon([(48, 258), (352, 258), (300, 120), (262, 62), (205, 40), (150, 70)], fill=red)  # the cone
  d.polygon([(262, 62), (300, 120), (352, 258), (290, 258), (255, 130)], fill=dark)        # its shaded side
  d.polygon([(205, 40), (262, 62), (318, 92), (345, 140), (322, 150), (300, 118), (258, 92)], fill=red)  # the tip
  d.polygon([(300, 118), (322, 150), (345, 140), (330, 160)], fill=dark)
  for x in range(26, 378, 14):  # the fluffy brim: overlapping blobs
    d.ellipse((x - 20, 232, x + 20, 300), fill=shade)
    d.ellipse((x - 18, 226, x + 18, 290), fill=white)
  d.ellipse((310, 125, 380, 195), fill=shade)  # the pompom
  d.ellipse((310, 121, 374, 185), fill=white)
  s = width / W
  return img.resize((max(1, int(W * s)), max(1, int(H * s))), Image.LANCZOS), 262 * s


class Winter:
  """Winter: snow falling behind you (and a few bigger flakes in front, closer to the
  camera) and a red winter hat that drops onto your head and stays on it. Stays on until
  picked again; then the snow stops and falls out and the hat flies off."""

  BACK, FRONT = 260, 50  # flakes
  DROP = 0.45            # s for the hat to drop on (and to fly off)

  def __init__(self, w, h, fps, rng):
    self.w, self.h, self.dt, self.rng = w, h, 1.0 / fps, rng
    self.on, self.was_on, self.t, self.hat_k = False, False, 0.0, 0.0  # hat_k: 0 = off above the frame .. 1 = on the head
    self.back = self._flakes(self.BACK, 1.5, 3.5)
    self.front = self._flakes(self.FRONT, 4.0, 7.0)
    self.hat, self.hat_fw = None, 0.0

  def _flakes(self, n, r0, r1):
    rng = self.rng
    r = rng.uniform(r0, r1, n)
    return {"x": rng.uniform(0, self.w, n), "y": np.full(n, self.h + 20.0),  # out of the picture till on
            "r": r, "v": (0.035 + 0.025 * r) * self.h, "ph": rng.uniform(0, 2 * np.pi, n)}

  @property
  def active(self):
    return self.on or self.hat_k > 0 or any((f["y"] < self.h + 10).any() for f in (self.back, self.front))

  def stop(self):
    self.on, self.hat_k = False, 0.0
    self.was_on = False  # step() skips while inactive: the next on must still be a fresh snowfall
    for f in (self.back, self.front):
      f["y"][:] = self.h + 20

  def step(self):
    if not self.active:
      return
    dt, h = self.dt, self.h
    self.t += dt
    if self.on and not self.was_on:  # switched on: a fresh snowfall from above the frame
      for f in (self.back, self.front):
        f["y"][:] = self.rng.uniform(-h, 0, len(f["y"]))
        f["x"][:] = self.rng.uniform(0, self.w, len(f["x"]))
    self.was_on = self.on
    for f in (self.back, self.front):
      f["y"] += f["v"] * dt
      f["x"] += np.sin(self.t * 1.1 + f["ph"]) * 0.03 * h * dt  # drifting
      gone = f["y"] > h + 10
      if self.on and gone.any():  # while on, flakes that fell out start again at the top
        f["y"][gone] = self.rng.uniform(-40, -5, int(gone.sum()))
        f["x"][gone] = self.rng.uniform(0, self.w, int(gone.sum()))
    self.hat_k = min(1.0, self.hat_k + dt / self.DROP) if self.on else max(0.0, self.hat_k - dt / self.DROP)

  def _draw(self, img, f, colour):
    d = ImageDraw.Draw(img)
    on = f["y"] < self.h + 10
    for x, y, r in zip(f["x"][on].tolist(), f["y"][on].tolist(), f["r"][on].tolist()):
      d.ellipse((x - r, y - r, x + r, y + r), fill=colour)

  def snow_behind(self, bg):
    self._draw(bg, self.back, (222, 228, 240))  # farther: a touch greyer
    return bg

  def front_and_hat(self, img, head):
    if self.hat_k > 0:
      cx, top, fw, fh = head
      if self.hat is None or abs(fw - self.hat_fw) > 0.08 * fw:  # remade only when the head size changes
        self.hat, self.brim = make_hat(1.45 * fw)
        self.hat_fw = fw
      y = top + 0.55 * fh - self.brim  # the brim low on the forehead
      y -= (1 - self.hat_k) ** 2 * (y + self.hat.height)  # dropping in from above the frame / flying off
      img.paste(self.hat, (int(cx - self.hat.width / 2), int(y)), self.hat)
    self._draw(img, self.front, (245, 248, 255))
    return img


# ---------------------------------------------------------------- name tag
SCRAMBLE = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789#$%&@*+=<>"


def default_name():
  """MATRIX_CAM_NAME, else the full name of the user account."""
  name = os.environ.get("MATRIX_CAM_NAME", "").strip()
  if not name:
    try:
      name = pwd.getpwuid(os.getuid()).pw_gecos.split(",")[0].strip()
    except KeyError:
      name = ""
  return name or os.environ.get("USER", "")


class NameTag:
  """Name tag, a lower third: a dark bar slides in from the left and your name decodes into
  it out of scrambled glyphs, Matrix style, left to right, the role under it right after;
  it holds, scrambles away and slides out. Name and role: MATRIX_CAM_NAME and
  MATRIX_CAM_ROLE (in ~/.config/matrix-cam/env), the name defaulting to the full name of
  the user account. Placed above the bottom edge, where the apps put their own name label. ~7 s."""

  SLIDE, STEP, LEAD = 0.3, 0.06, 0.3  # s: bar in, between letters, scrambling before a letter settles
  HOLD_TO, OUT = 5.4, 0.7

  def __init__(self, w, h, fps, rng):
    self.w, self.h, self.dt, self.rng = w, h, 1.0 / fps, rng
    self.name, self.role = default_name(), os.environ.get("MATRIX_CAM_ROLE", "").strip()
    self.f1 = load_font(round(0.08 * h), "Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold")
    self.f2 = load_font(round(0.048 * h), "Red Hat Display:medium", "Noto Sans", "DejaVu Sans")
    self.t = None

  @property
  def active(self):
    return self.t is not None

  def stop(self):
    self.t = None

  def trigger(self):
    if self.name or self.role:
      self.t = 0.0

  def step(self):
    if self.t is not None:
      self.t += self.dt
      if self.t >= self.HOLD_TO + self.OUT + self.SLIDE:
        self.t = None

  def _line(self, d, text, font, x, y, start, t):
    """One line, each letter scrambling until its turn and then settling; scrambling
    away again (right to left) at the end."""
    rng = self.rng
    for i, ch in enumerate(text):
      settle = start + self.STEP * i + self.LEAD
      if t < start + self.STEP * i:
        continue  # not there yet
      out = self.HOLD_TO + self.STEP * 0.5 * (len(text) - 1 - i)
      if t >= out + 0.25:
        continue  # gone
      cx = x + font.getlength(text[:i])
      if ch == " ":
        continue
      if t < settle or t >= out:
        g = SCRAMBLE[int(rng.integers(len(SCRAMBLE)))]
        cw = font.getlength(ch)
        d.text((cx + (cw - font.getlength(g)) / 2, y), g, font=font,
               fill=(40, 255, 90, 255) if rng.random() < 0.7 else (200, 255, 215, 255))
      else:
        d.text((cx, y), ch, font=font, fill=(240, 255, 245, 255))

  def render(self, img):
    t, w, h = self.t, self.w, self.h
    pad, gap = round(0.022 * h), round(0.008 * h)
    l1, t1, r1, b1 = self.f1.getbbox(self.name or " ")
    l2, t2, r2, b2 = self.f2.getbbox(self.role or " ")
    tw = max(self.f1.getlength(self.name), self.f2.getlength(self.role) if self.role else 0)
    bw = int(tw + 2 * pad + 10)
    bh = int((b1 - t1) + (gap + b2 - t2 if self.role else 0) + 2 * pad)
    bar = Image.new("RGBA", (bw, bh))
    d = ImageDraw.Draw(bar)
    d.rounded_rectangle((0, 0, bw - 1, bh - 1), radius=8, fill=(0, 12, 4, 165))
    d.rectangle((0, 0, 5, bh - 1), fill=(40, 255, 90, 235))  # the green edge
    self._line(d, self.name, self.f1, pad + 10, pad - t1, self.SLIDE, t)
    if self.role:  # starts while the name is still settling
      self._line(d, self.role, self.f2, pad + 10, pad + (b1 - t1) + gap - t2,
                 self.SLIDE + self.STEP * len(self.name) * 0.5, t)
    # slides in from the left edge and back out
    end = self.HOLD_TO + self.OUT
    k = min(1.0, t / self.SLIDE) if t < end else max(0.0, 1.0 - (t - end) / self.SLIDE)
    k = 1 - (1 - k) ** 3
    x = int(0.06 * w - (1 - k) * (bw + 0.06 * w))
    img.paste(bar, (x, int(0.80 * h - bh)), bar)
    return img


# ---------------------------------------------------------------- clones
class Clones:
  """Clones: two copies of you build up left and right behind you, a little smaller (farther
  back) and a moment late, like echoes: they move as you did a quarter and half a second
  ago. Green as they materialise, almost natural while they stay; then they fall apart
  top-down into digital rain. ~5.5 s."""

  CLONES = ((-0.3, 8), (0.3, 15))  # (offset of the frame width, delay in frames)
  SCALE = 0.86
  IN, HOLD_TO, OUT = 0.7, 3.8, 1.4

  def __init__(self, w, h, fps, rng, rain_st, ren):
    self.w, self.h, self.dt, self.rng = w, h, 1.0 / fps, rng
    self.st, self.ren = rain_st, ren
    self.past = collections.deque(maxlen=16)  # (camera, person mask), while running
    self.t = None

  @property
  def active(self):
    return self.t is not None

  def stop(self):
    self.t = None
    self.past.clear()

  def trigger(self):
    self.t = 0.0

  def step(self):
    if self.t is not None:
      self.t += self.dt
      if self.t >= self.HOLD_TO + self.OUT:
        self.stop()

  def render(self, bg, raw, person):
    """The clones on the background (behind the person); bg in place."""
    self.past.append((raw, person))
    t, w, h = self.t, self.w, self.h
    for off, delay in self.CLONES:
      cam, mask = self.past[max(0, len(self.past) - 1 - delay)]
      box = mask.reduce(4).point([255 if v > 60 else 0 for v in range(256)]).getbbox()
      if not box:
        continue
      box = tuple(v * 4 for v in box)
      sw, sh = int((box[2] - box[0]) * self.SCALE), int((box[3] - box[1]) * self.SCALE)
      if sw < 8 or sh < 8:
        continue
      rgb = cam.crop(box).resize((sw, sh), Image.BILINEAR)
      alpha = mask.crop(box).resize((sw, sh), Image.BILINEAR)
      x = int(box[0] + (box[2] - box[0] - sw) / 2 + off * w)
      y = box[3] - sh  # standing on the same floor, so farther back
      if t < self.IN:  # materialising: green and flickering in
        g, a = 1.0 - 0.7 * t / self.IN, (t / self.IN) * (0.7 + 0.3 * self.rng.random())
      elif t < self.HOLD_TO:
        g, a = 0.3, 0.95
      else:  # falling apart: wiped away from the top, drops of rain where it goes
        u = (t - self.HOLD_TO) / self.OUT
        g, a = 0.3 + 0.7 * min(1.0, 2 * u), 0.95
        front = int(u * 1.15 * sh)
        alpha.paste(0, (0, 0, sw, min(sh, front)))
        self._rain(x, x + sw)
      rgb = Renderer.tint(rgb, g).point([int(v * 0.85) for v in range(256)] * 3)
      if a < 1.0:
        alpha = alpha.point([int(v * a) for v in range(256)])
      bg.paste(rgb, (x, y), alpha)
    return bg

  def _rain(self, x0, x1):
    ren, st = self.ren, self.st
    c0, c1 = max(0, (x0 - ren.ox) // ren.cw), min(st.cols - 1, (x1 - ren.ox) // ren.cw)
    if c0 > c1:  # the clone is off the rain grid (the person far to one side)
      return
    for _ in range(3):
      d = Drop(st, fast=True)
      d.col = int(self.rng.integers(c0, c1 + 1))
      st.effects.append(d)


# ---------------------------------------------------------------- secret witness
class Witness:
  """Secret witness, as on the news: your face pixelated into big blocks (following you,
  the face detector runs on every frame meanwhile) and a caption at the bottom. Stays on
  until picked again."""

  CAPTION = "UTAJENÝ SVĚDEK"

  def __init__(self, w, h):
    self.w, self.h = w, h
    self.on = False
    self.font = load_font(round(0.045 * h), "Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold")

  @property
  def active(self):
    return self.on

  def render(self, img, head):
    w, h = self.w, self.h
    cx, top, fw, fh = head
    # the head with the hair, as an oval of big blocks
    bw, bh = 1.5 * fw, 1.75 * fh
    x0, y0 = int(cx - bw / 2), int(top + 0.45 * fh - bh / 2 + 0.25 * fh)
    x1, y1 = int(x0 + bw), int(y0 + bh)
    x0, y0, x1, y1 = max(0, x0), max(0, y0), min(w, x1), min(h, y1)
    if x1 - x0 > 8 and y1 - y0 > 8:
      crop = img.crop((x0, y0, x1, y1))
      block = max(10, int(fw / 6))
      small = crop.resize((max(1, crop.width // block), max(1, crop.height // block)), Image.BOX)
      mosaic = small.resize(crop.size, Image.NEAREST)
      oval = Image.new("L", crop.size, 0)
      ImageDraw.Draw(oval).ellipse((0, 0, crop.width - 1, crop.height - 1), fill=255)
      img.paste(mosaic, (x0, y0), oval)
    # the caption
    d = ImageDraw.Draw(img)
    l, t, r, b = self.font.getbbox(self.CAPTION)
    pw, ph = round(0.02 * h), round(0.012 * h)
    bx, by = (w - (r - l)) // 2 - pw, int(0.84 * h)
    d.rectangle((bx, by, bx + (r - l) + 2 * pw, by + (b - t) + 2 * ph), fill=(15, 15, 18))
    d.text((bx + pw - l, by + ph - t), self.CAPTION, font=self.font, fill=(245, 245, 245))
    return img


# ---------------------------------------------------------------- news ticker
WMO = {  # Open-Meteo weather codes, in Czech for the ticker
  0: "jasno", 1: "skoro jasno", 2: "polojasno", 3: "zataženo", 45: "mlha", 48: "námraza",
  51: "mrholení", 53: "mrholení", 55: "mrholení", 56: "mrznoucí mrholení", 57: "mrznoucí mrholení",
  61: "slabý déšť", 63: "déšť", 65: "silný déšť", 66: "mrznoucí déšť", 67: "mrznoucí déšť",
  71: "slabé sněžení", 73: "sněžení", 75: "silné sněžení", 77: "sněhová zrna",
  80: "přeháňky", 81: "přeháňky", 82: "silné přeháňky", 85: "sněhové přeháňky", 86: "sněhové přeháňky",
  95: "bouřka", 96: "bouřka s kroupami", 99: "bouřka s kroupami",
}
CITIES = (("Praha", 50.088, 14.42), ("Brno", 49.195, 16.608))
CETIN_NEWS = "https://www.cetin.cz/o-nas/pro-media/tiskove-zpravy"
PPF_NEWS = "https://www.ppf.eu/cs/pro-media/tiskove-zpravy"


def fetch(url):
  req = urllib.request.Request(url, headers={"User-Agent": "matrix-cam/1.0"})
  with urllib.request.urlopen(req, timeout=10) as r:
    return r.read().decode("utf-8", errors="replace")


def ticker_items():
  """The crawl: the weather now in Prague and Brno, then the latest press release headlines
  of CETIN and PPF (titles only). Whatever fails is left out."""
  items = []
  for city, lat, lon in CITIES:
    try:
      cur = json.loads(fetch(f"https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}"
                             "&current=temperature_2m,weather_code,wind_speed_10m&timezone=Europe%2FPrague"))["current"]
      items.append(f"{city} {round(cur['temperature_2m'])} °C, {WMO.get(cur['weather_code'], '')}, "
                   f"vítr {round(cur['wind_speed_10m'])} km/h")
    except Exception as e:
      print(f"matrix-cam: ticker: weather for {city} failed ({e})", file=sys.stderr)
  try:  # Liferay fragments: an articleDate span, then the articleHeading
    page = fetch(CETIN_NEWS)
    pairs = re.findall(r'data-lfr-editable-id="articleDate"[^>]*>\s*([^<]+?)\s*<.*?'
                       r'data-lfr-editable-id="articleHeading"[^>]*>\s*([^<]+?)\s*<', page, re.S)
    items += [f"CETIN {d}: {' '.join(html.unescape(t).split())}" for d, t in pairs[:4]]
  except Exception as e:
    print(f"matrix-cam: ticker: CETIN news failed ({e})", file=sys.stderr)
  try:  # links to /tiskova-zprava/<slug>, the headline as their text
    page = fetch(PPF_NEWS)
    seen = []
    for href, text in re.findall(r'<a[^>]+href="(/(?:cs/)?tiskova-zprava/[^"]+)"[^>]*>(.*?)</a>', page, re.S):
      text = " ".join(html.unescape(re.sub(r"<[^>]+>", " ", text)).split())
      if len(text) > 15 and href not in (s[0] for s in seen):
        seen.append((href, text))
    items += [f"PPF: {t}" for _, t in seen[:4]]
  except Exception as e:
    print(f"matrix-cam: ticker: PPF news failed ({e})", file=sys.stderr)
  return items


class Ticker:
  """News ticker: a band across the bottom, with a label and the clock on the left and a
  crawl running right to left: the weather in Prague and Brno, then the latest headlines
  from the CETIN and PPF press release pages. A background thread fetches them (every
  REFRESH s, cached in ~/.cache/matrix-cam/ticker.json), so the picture never waits for
  the network, and offline it shows what it had last. Stays on until picked again."""

  REFRESH = 15 * 60
  RETRY = 60  # s after a failed fetch, doubling up to REFRESH
  SPEED = 0.09  # of the frame width per second
  CACHE = Path.home() / ".cache/matrix-cam/ticker.json"
  PLACEHOLDER = ["Načítám zprávy a počasí…"]

  def __init__(self, w, h, fps):
    self.w, self.h, self.dt = w, h, 1.0 / fps
    self.on = False
    self.font = load_font(round(0.042 * h), "Red Hat Display:medium", "Noto Sans", "DejaVu Sans")
    self.bold = load_font(round(0.042 * h), "Red Hat Display:black", "Noto Sans:bold", "DejaVu Sans:bold")
    self.items, self.fetched = [], 0.0
    try:
      c = json.loads(self.CACHE.read_text(encoding="utf-8"))
      self.items, self.fetched = c["items"], float(c["time"])
    except (OSError, ValueError, KeyError):
      pass
    self.fetching = False
    self.retry_at, self.retry = 0.0, self.RETRY
    self.strip, self.strip_items, self.x = None, None, 0.0

  @property
  def active(self):
    return self.on

  def _fetch(self):
    ok = False
    try:
      items = ticker_items()
      if items:
        self.items, self.fetched, ok = items, time.time(), True
        self.CACHE.parent.mkdir(parents=True, exist_ok=True)
        self.CACHE.write_text(json.dumps({"time": self.fetched, "items": items}, ensure_ascii=False),
                              encoding="utf-8")
    except Exception as e:
      print(f"matrix-cam: ticker: {e}", file=sys.stderr)
    finally:
      # offline: not again on the very next frame (a fetch and its errors 100x a second),
      # but in a minute, then two, four, ... up to REFRESH
      if ok:
        self.retry = self.RETRY
      else:
        self.retry_at, self.retry = time.time() + self.retry, min(2 * self.retry, self.REFRESH)
      self.fetching = False

  def step(self):
    if (self.on and not self.fetching and time.time() - self.fetched > self.REFRESH
        and time.time() >= self.retry_at):
      self.fetching = True
      threading.Thread(target=self._fetch, name="ticker", daemon=True).start()
    if self.on:
      self.x += self.SPEED * self.w * self.dt

  def _make_strip(self, items):
    """The whole crawl as one image, a separator after every item, so it can loop."""
    f = self.font
    sep = "   •   "  # (◆ is not in the font)
    text = sep.join(items) + sep
    width = int(f.getlength(text)) + 2
    l, t, r, b = f.getbbox("ÁÉgjy")
    strip = Image.new("RGBA", (width, b - t + 4))
    d = ImageDraw.Draw(strip)
    x = 0.0
    for item in items:
      d.text((x, 2 - t), item, font=f, fill=(245, 248, 245, 255))
      x += f.getlength(item)
      d.text((x, 2 - t), sep, font=f, fill=(40, 255, 90, 255))
      x += f.getlength(sep)
    return strip

  def render(self, img):
    w, h = self.w, self.h
    items = self.items or self.PLACEHOLDER  # the same list every frame: the strip is built once
    if items is not self.strip_items:
      self.strip, self.strip_items = self._make_strip(items), items
    bh = round(0.07 * h)
    y0 = int(0.935 * h) - bh  # above the very bottom, where the apps put their own labels
    band = Image.new("RGBA", (w, bh), (6, 14, 9, 215))
    d = ImageDraw.Draw(band)
    # the label and the clock, in a green box on the left
    label = "ZPRÁVY  " + time.strftime("%H:%M")
    l, t, r, b = self.bold.getbbox(label)
    lw = (r - l) + round(0.03 * h)
    d.rectangle((0, 0, lw, bh), fill=(40, 255, 90, 255))
    d.text((round(0.015 * h) - l, (bh - (b - t)) / 2 - t), label, font=self.bold, fill=(0, 20, 6, 255))
    d.rectangle((0, 0, w, 2), fill=(40, 255, 90, 255))
    # the crawl, looping, only the part between the label and the right edge
    sw, sh, left = self.strip.width, self.strip.height, lw + 10
    ty = (bh - sh) // 2
    x = left - int(self.x) % sw
    while x < w:
      a, b = max(0, left - x), min(sw, w - x)
      if b > a:
        band.alpha_composite(self.strip.crop((a, 0, b, sh)), (x + a, ty))
      x += sw
    img.paste(band, (0, y0), band)
    return img


# ---------------------------------------------------------------- VHS
class VHS:
  """VHS look, for the whole picture (effects included): soft, the colour bleeding and
  slipping sideways off the picture, faded warm colours with lifted blacks, grain, faint
  scanlines, the jittery tracking band at the bottom and now and then a line tearing
  across; "▶ PLAY" and the date like an old camcorder. Done at half resolution, which is
  about what tape had anyway. An on/off mode: Clear all switches it off."""

  def __init__(self, w, h, fps, rng):
    self.w, self.h, self.dt, self.rng = w, h, 1.0 / fps, rng
    self.on = False
    W, H = w // 2, h // 2
    self.W, self.H = W, H
    # one colour matrix: a fifth of the colour gone, then faded and warm (blacks lifted to
    # 18, white rolled off to 225, a touch of red, less blue)
    k, m = (225 - 18) / 255, []
    for i, d in enumerate((6, 0, -8)):
      row = [k * 0.2 * l for l in (0.299, 0.587, 0.114)]
      row[i] += k * 0.8
      m += row + [18 + d]
    self.grade = tuple(m)
    # grain (a few frames to cycle through) and the scanlines with a soft vignette
    self.grain = [Image.fromarray(rng.integers(0, 26, (H, W), dtype=np.uint8)).convert("RGB") for _ in range(6)]
    y, x = np.mgrid[0:H, 0:W].astype(np.float32)
    nx, ny = (x - W / 2) / (W / 2), (y - H / 2) / (H / 2)
    screen = (1.0 - 0.18 * (y % 2)) * np.clip(1.0 - 0.22 * (nx ** 2 + ny ** 2), 0, 1)
    sc = Image.fromarray((screen * 255).astype(np.uint8))
    self.screen = Image.merge("RGB", (sc, sc, sc))
    self.font = load_font(round(0.05 * h), "DejaVu Sans Mono:bold", "Noto Sans Mono:bold")
    self.tear, self.tear_y, self.t = 0, 0, 0.0

  @property
  def active(self):
    return self.on

  def render(self, img):
    rng, W, H = self.rng, self.W, self.H
    self.t += self.dt
    small = img.reduce(2)
    y, cb, cr = small.convert("YCbCr").split()
    # tape keeps little colour detail: chroma smeared sideways and slipped a bit right
    cb = ImageChops.offset(cb.resize((W // 5, H), Image.BOX).resize((W, H), Image.BILINEAR), 3, 0)
    cr = ImageChops.offset(cr.resize((W // 5, H), Image.BOX).resize((W, H), Image.BILINEAR), 3, 0)
    # (the luma gets soft enough from being scaled back up from half resolution)
    out = Image.merge("YCbCr", (y, cb, cr)).convert("RGB").convert("RGB", self.grade)
    out = ImageChops.add(out, self.grain[int(rng.integers(len(self.grain)))], offset=-13)
    out = ImageChops.multiply(out, self.screen)
    # the tracking band at the bottom: rows jumping sideways, white specks (only these
    # rows go through numpy, not the whole frame)
    band = int(0.045 * H)
    a = np.asarray(out.crop((0, H - band, W, H))).copy()
    for r in range(band):
      a[r] = np.roll(a[r], int(rng.integers(-14, 15)), axis=0)
    a[rng.random((band, W)) < 0.02] = 235
    out.paste(Image.fromarray(a), (0, H - band))
    # now and then a line tearing across for a few frames
    if self.tear == 0 and rng.random() < self.dt / 5.0:
      self.tear, self.tear_y = int(rng.integers(3, 7)), int(rng.integers(0, H - band - 8))
    if self.tear:
      self.tear -= 1
      a = np.asarray(out.crop((0, self.tear_y, W, self.tear_y + 6))).copy()
      for r in range(6):
        a[r] = np.roll(a[r], int(rng.integers(-30, 31)), axis=0)
      a[2] = np.clip(a[2].astype(np.int16) + 90, 0, 255).astype(np.uint8)
      out.paste(Image.fromarray(a), (0, self.tear_y))
    out = out.resize((self.w, self.h), Image.BILINEAR)
    # the camcorder's on-screen text, crisp, with a hard shadow
    d = ImageDraw.Draw(out)
    for text, (x, yy) in (("▶ PLAY", (0.05, 0.06)), (time.strftime("%d.%m.%Y %H:%M"), (None, 0.88))):
      tw = self.font.getlength(text)
      px = 0.95 * self.w - tw if x is None else x * self.w
      py = yy * self.h
      d.text((px + 3, py + 3), text, font=self.font, fill=(20, 20, 30))
      d.text((px, py), text, font=self.font, fill=(240, 240, 245))
    return out


# ---------------------------------------------------------------- meme: deal with it
SHADES = [  # pixel sunglasses, 30 x 6 cells: # black, o white shine
  "##############################",
  "##############################",
  "  ###o#######    ###o#######  ",
  "   ###o######    ####o######  ",
  "    ########      ########    ",
  "     ######        ######     ",
]


def outlined(d, xy, text, font, fill=(255, 255, 255), stroke=None):
  """Meme lettering: white with a thick black outline."""
  d.text(xy, text, font=font, fill=fill, stroke_width=stroke or max(2, font.size // 12), stroke_fill=(0, 0, 0))


class Shades:
  """"Deal with it": pixel sunglasses come down from above the frame, slowly and steadily,
  right onto your eyes (the face detector runs on every frame meanwhile, so they stay on
  them), then DEAL WITH IT appears at the bottom; a few seconds later the glasses are
  whisked off. ~6 s."""

  DROP, HOLD_TO, OFF = 1.6, 5.4, 0.35
  TEXT = "DEAL WITH IT"

  def __init__(self, w, h, fps):
    self.w, self.h, self.dt = w, h, 1.0 / fps
    cells = np.array([[c != " " for c in row] for row in SHADES])
    shine = np.array([[c == "o" for c in row] for row in SHADES])
    a = np.zeros(cells.shape + (4,), np.uint8)
    a[cells] = (12, 12, 14, 255)
    a[shine] = (255, 255, 255, 255)
    self.pixels = Image.fromarray(a)
    self.font = load_font(round(0.1 * h), "DejaVu Sans Mono:bold", "Noto Sans Mono:bold")
    self.t, self.cache = None, (None, None)

  @property
  def active(self):
    return self.t is not None

  def stop(self):
    self.t = None

  def trigger(self):
    self.t = 0.0

  def step(self):
    if self.t is not None:
      self.t += self.dt
      if self.t >= self.HOLD_TO + self.OFF:
        self.t = None

  def render(self, img, head):
    t, w, h = self.t, self.w, self.h
    cx, top, fw, fh = head
    width = int(1.2 * fw)
    if self.cache[0] != width:  # pixel art: scaled with hard edges, remade only when the face size changes
      self.cache = (width, self.pixels.resize((width, int(width * len(SHADES) / len(SHADES[0]))), Image.NEAREST))
    glasses = self.cache[1]
    eyes = top + 0.92 * fh  # the eye line: a third into the face box
    y_on = eyes - glasses.height * 0.55
    if t < self.DROP:  # coming down at an even pace, like the original
      y = -glasses.height + (y_on + glasses.height) * t / self.DROP
    elif t < self.HOLD_TO:
      y = y_on
    else:  # whisked off upwards
      y = y_on - (y_on + glasses.height) * (t - self.HOLD_TO) / self.OFF
    img.paste(glasses, (int(cx - width / 2), int(y)), glasses)
    if self.DROP + 0.3 <= t < self.HOLD_TO:
      d = ImageDraw.Draw(img)
      tw = self.font.getlength(self.TEXT)
      outlined(d, ((w - tw) / 2, 0.8 * h), self.TEXT, self.font)
    return img


# ---------------------------------------------------------------- meme: on fire
_DISCS = {}


def soft_disc(r):
  """Soft round mask of radius r px (cached): 255 in the middle fading to 0 at the rim."""
  r = max(2, int(r))
  if r not in _DISCS:
    yy, xx = np.mgrid[-r:r + 1, -r:r + 1]
    _DISCS[r] = Image.fromarray((np.clip(1.0 - np.hypot(xx, yy) / r, 0, 1) ** 1.2 * 255).astype(np.uint8))
  return _DISCS[r]


def fire_palette():
  """Heat 0..36 -> RGBA: transparent black, dark red, orange, yellow, white-hot."""
  stops = [(0, (0, 0, 0)), (8, (120, 10, 0)), (16, (215, 60, 5)), (24, (250, 150, 20)),
           (31, (255, 220, 90)), (36, (255, 250, 220))]
  pal = []
  for i in range(37):
    for (a, ca), (b, cb) in zip(stops, stops[1:]):
      if a <= i <= b:
        u = (i - a) / (b - a)
        pal.append(tuple(int(x + (y - x) * u) for x, y in zip(ca, cb)) + (int(min(1.0, i / 12) * 255),))
        break
  return np.array(pal, np.uint8)


class OnFire:
  """"To je v pohodě.": the room catches fire behind you, a few separate fires that flare up
  one after another and lick up in uneven tongues, glowing (added as light, with a halo),
  dark smoke rising off them, embers drifting up (a few in front of you too); the fire's
  flickering orange light is on you, and you sit there calmly while the subtitle says it
  is all fine. The flames are the classic cellular fire (heat rising and cooling on a
  small grid), fed only where the fires are. ~8 s."""

  GW, GH = 192, 108
  BURN, OUT = 6.6, 1.6  # s of fuel, then it dies down
  TEXT = "To je v pohodě."

  def __init__(self, w, h, fps, rng):
    self.w, self.h, self.dt, self.rng = w, h, 1.0 / fps, rng
    self.pal = fire_palette()
    self.font = load_font(round(0.07 * h), "Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold")
    self.glow_lut = [int(v * 0.7) for v in range(256)] * 3
    self.stop()

  @property
  def active(self):
    return self.t is not None

  def stop(self):
    self.t = None
    self.heat = np.zeros((self.GH, self.GW), np.int16)
    self.smoke = []   # [x, y, r, age, life]
    self.embers = np.zeros((0, 6), np.float32)  # x, y, vx, vy, age, life

  def trigger(self):
    rng = self.rng
    self.stop()
    self.t = 0.0
    # the fires: both sides and behind you, flaring up one after another
    xs = np.array([0.07, 0.24, 0.5, 0.76, 0.93]) + rng.normal(0, 0.03, 5)
    self.fires = np.stack([xs, rng.uniform(0.06, 0.11, 5), rng.uniform(0.75, 1.0, 5),
                           rng.permutation(5) * 0.25, rng.uniform(0, 2 * np.pi, 5)], 1)  # x, width, strength, start, phase

  def _fuel(self):
    """Fuel along the bottom row: a bump per fire that has started, each flickering."""
    t, W = self.t, self.GW
    level = 1.0 if t < self.BURN else max(0.0, 1.0 - (t - self.BURN) / self.OUT)
    x = np.linspace(0, 1, W)
    fuel = np.zeros(W)
    for fx, fw, st, t0, ph in self.fires.tolist():
      grow = min(1.0, max(0.0, (t - t0) / 0.8))
      flick = 0.8 + 0.2 * np.sin(t * 7 + ph) * np.sin(t * 3.1 + 2 * ph)
      fuel = np.maximum(fuel, st * grow * flick * np.exp(-((x - fx) / fw) ** 2))
    return 36 * level * fuel

  def step(self):
    if self.t is None:
      return
    dt, rng, H, W, w, h = self.dt, self.rng, self.GH, self.GW, self.w, self.h
    self.t += dt
    self.heat[-1] = (self._fuel() * rng.uniform(0.75, 1.0, W)).astype(np.int16)
    # every cell takes the heat from the one below (a little to the side: flicker),
    # cooling ~0.45 a row on the way up: the tallest tongues reach past the middle
    cols = np.clip(np.arange(W)[None, :] + rng.integers(-1, 2, (H - 1, W)), 0, W - 1)
    below = self.heat[1:][np.arange(H - 1)[:, None], cols]
    cool = (rng.random((H - 1, W)) < 0.4).astype(np.int16) + (rng.random((H - 1, W)) < 0.05)
    self.heat[:-1] = np.maximum(0, below - cool)
    # where the flames are tallest over each fire, smoke and embers leave
    burning = self.t < self.BURN + 0.5
    for fx, fw, st, t0, ph in self.fires.tolist():
      if self.t < t0 + 0.4:
        continue
      col = self.heat[:, int(np.clip(fx, 0, 0.999) * W)]
      hot = np.flatnonzero(col > 6)
      top_y = (hot[0] / H * h) if len(hot) else h
      if burning and rng.random() < 6 * dt:
        self.smoke.append([fx * w + rng.normal(0, fw * w * 0.3), top_y, 0.03 * h, 0.0, rng.uniform(2.5, 3.5)])
      if burning:
        n = rng.poisson(12 * dt * st)
        if n:
          new = np.stack([fx * w + rng.normal(0, fw * w * 0.4, n), np.full(n, top_y + 0.05 * h),
                          rng.normal(0, 0.03 * h, n), -rng.uniform(0.12, 0.3, n) * h,
                          np.zeros(n), rng.uniform(1.0, 2.2, n)], 1).astype(np.float32)
          self.embers = np.concatenate([self.embers, new])
    for p in self.smoke:  # puffs rise, swell and thin out
      p[1] -= 0.1 * h * dt
      p[0] += np.sin(p[3] * 1.3 + p[0]) * 0.01 * h * dt
      p[2] += 0.035 * h * dt
      p[3] += dt
    self.smoke = [p for p in self.smoke if p[3] < p[4] and p[1] + p[2] > 0]
    if len(self.embers):
      e = self.embers
      e[:, 2] += rng.normal(0, 0.15 * h * dt, len(e))  # wandering in the hot air
      e[:, 0] += e[:, 2] * dt
      e[:, 1] += e[:, 3] * dt
      e[:, 4] += dt
      self.embers = e[(e[:, 4] < e[:, 5]) & (e[:, 1] > 0)]
    if self.t >= self.BURN + self.OUT and not self.heat.any() and not self.smoke and not len(self.embers):
      self.t = None

  def _level(self):
    t = self.t
    return min(1.0, t / 1.2) if t < self.BURN else max(0.0, 1.0 - (t - self.BURN) / self.OUT)

  def _embers(self, img, which):
    d = ImageDraw.Draw(img)
    rng = self.rng
    for x, y, _vx, _vy, age, life in self.embers[which].tolist():
      k = (1 - age / life) * rng.uniform(0.6, 1.0)
      r = 1.2 + 1.8 * k
      d.ellipse((x - r, y - r, x + r, y + r), fill=(255, int(150 + 90 * k), int(40 + 60 * k)))

  def behind(self, bg):
    """Smoke, flames and most embers on the background (behind the person); a new image."""
    w, h = self.w, self.h
    # the room sinks into a warm dusk, so that the fire is the light in it (on a light
    # wall, light added on top would just wash out to white)
    f = 1.0 - 0.55 * self._level()
    bg = bg.point(sum(([min(255, int(v * f * c)) for v in range(256)] for c in (1.05, 0.93, 0.8)), []))
    # smoke: soft dark puffs, accumulated at quarter resolution
    if self.smoke:
      q = 4
      alpha = Image.new("L", (w // q, h // q), 0)
      for x, y, r, age, life in self.smoke:
        rq = max(2, int(r / q))
        a = int(170 * (1 - age / life) * min(1.0, age / 0.4))
        alpha.paste(a, (int(x / q) - rq, int(y / q) - rq), soft_disc(rq))
      alpha = alpha.resize((w, h), Image.BILINEAR)
      bg = Image.composite(Image.new("RGB", (w, h), (24, 21, 20)), bg, alpha)
    # flames: light, added with a glow around them (only the rows that burn)
    rows = np.flatnonzero(self.heat.max(axis=1) > 2)
    if len(rows):
      r0 = int(rows[0])
      small = Image.fromarray(self.pal[np.clip(self.heat[r0:], 0, 36)], "RGBA").filter(ImageFilter.GaussianBlur(1.0))
      a = small.getchannel("A")
      lit = ImageChops.multiply(small.convert("RGB"), Image.merge("RGB", (a, a, a)))  # premultiplied: light
      lit = ImageChops.add(lit, lit.filter(ImageFilter.GaussianBlur(5)).point(self.glow_lut))
      y0 = int(r0 * h / self.GH)
      region = (0, y0, w, h)
      bg.paste(ImageChops.screen(bg.crop(region), lit.resize((w, h - y0), Image.BILINEAR)), region[:2])
    if len(self.embers):
      self._embers(bg, slice(len(self.embers) // 3, None))
    return bg

  def in_front(self, img):
    """The flickering firelight on the person, a few embers in front, the subtitle."""
    k, rng, w, h = self._level(), self.rng, self.w, self.h
    glow = k * rng.uniform(0.12, 0.22)
    lut = []
    for c in (255 * glow, 120 * glow, 30 * glow):  # screen-blended orange
      lut += [int(v + c - v * c / 255) for v in range(256)]
    img = img.point(lut)
    if len(self.embers):
      self._embers(img, slice(0, len(self.embers) // 3))
    if 1.0 <= self.t < self.BURN + 0.6:
      d = ImageDraw.Draw(img)
      tw = self.font.getlength(self.TEXT)
      outlined(d, ((w - tw) / 2, 0.86 * h), self.TEXT, self.font)
    return img


# ---------------------------------------------------------------- meme: caption
class Caption:
  """A meme caption: big white letters with a thick black outline, a line at the top and,
  a beat later, the punch line at the bottom. MATRIX_CAM_MEME="TOP|BOTTOM" (in
  ~/.config/matrix-cam/env) changes the text. ~6 s."""

  DEFAULT = "TENHLE MEETING|MOHL BÝT E-MAIL"
  BEAT, HOLD_TO, OUT = 0.9, 6.0, 0.4

  def __init__(self, w, h, fps):
    self.w, self.h, self.dt = w, h, 1.0 / fps
    top, _, bottom = (os.environ.get("MATRIX_CAM_MEME", "").strip() or self.DEFAULT).partition("|")
    self.lines = [(self._fit(top.strip().upper()), 0.04), (self._fit(bottom.strip().upper()), 0.83)]
    self.t = None

  def _fit(self, text):
    """The biggest condensed bold font that fits the text across the frame."""
    size = round(0.13 * self.h)
    while size > 12:
      f = load_font(size, "DejaVu Sans Condensed:bold", "DejaVu Sans:bold")
      if f.getlength(text) <= 0.92 * self.w:
        return text, f
      size = int(size * 0.92)
    return text, load_font(size, "DejaVu Sans Condensed:bold", "DejaVu Sans:bold")

  @property
  def active(self):
    return self.t is not None

  def stop(self):
    self.t = None

  def trigger(self):
    self.t = 0.0

  def step(self):
    if self.t is not None:
      self.t += self.dt
      if self.t >= self.HOLD_TO + self.OUT:
        self.t = None

  def render(self, img):
    d = ImageDraw.Draw(img)
    for i, ((text, font), y) in enumerate(self.lines):
      start = i * self.BEAT
      if not text or self.t < start or self.t >= self.HOLD_TO:
        continue
      tw = font.getlength(text)
      outlined(d, ((self.w - tw) / 2, y * self.h), text, font)
    return img


# ---------------------------------------------------------------- space opera
def scale_lut(*k):
  """point() table: each channel times its factor (one factor: all three)."""
  k = k * 3 if len(k) == 1 else k
  return [min(255, int(v * f)) for f in k for v in range(256)]


def starfield(w, h, rng, n):
  """Still stars on black: n dots of random brightness, a few bigger ones, a faint glow."""
  img = Image.new("RGB", (w, h))
  d = ImageDraw.Draw(img)
  for _ in range(n):
    x, y = rng.uniform(0, w), rng.uniform(0, h)
    b = rng.uniform(0.3, 1.0) ** 2
    c = (int(255 * b * rng.uniform(0.8, 1.0)), int(255 * b * rng.uniform(0.88, 1.0)), int(255 * b))
    r = rng.uniform(1.2, 1.9) if rng.random() < 0.07 else 0.7
    d.ellipse((x - r, y - r, x + r, y + r), fill=c)
  return ImageChops.add(img, img.filter(ImageFilter.GaussianBlur(2)).point(scale_lut(1.6)))


class Hyperspace:
  """Jump to hyperspace: the room behind you goes dark and fills with stars, they stretch
  into streaks rushing past faster and faster, a flash, a moment in a blue tunnel of light,
  another flash, and the stars stand still again before the room comes back. The stars fly
  at you in 3-D, each streak from where a star was a moment ago to where it is now (drawn
  at half size); behind you with the person mask, the flashes and the blue light on you
  too. ~3.6 s."""

  N = 420
  DARK, GO, JUMP, ARRIVE, BACK, END = 0.5, 1.4, 1.45, 2.8, 3.0, 3.6  # s
  F = 0.55  # focal length, of the width

  def __init__(self, w, h, fps, rng, shake):
    self.w, self.h, self.dt, self.rng, self.shake = w, h, 1.0 / fps, rng, shake
    self.sw, self.sh = w // 2, h // 2
    y, x = np.mgrid[0:self.sh, 0:self.sw].astype(np.float32)
    r = np.hypot(x - self.sw / 2, y - self.sh / 2) / (self.sw / 2)
    ring = 0.12 + 0.55 * np.exp(-((r - 0.55) / 0.35) ** 2)  # the tunnel: bright in a ring
    self.tunnel = Image.fromarray(np.stack([ring * 35, ring * 105, ring * 255], -1).astype(np.uint8))
    self.t = None

  @property
  def active(self):
    return self.t is not None

  def stop(self):
    self.t = None

  def trigger(self):
    self.t = 0.0
    self.x = self.rng.uniform(-1.4, 1.4, self.N)
    self.y = self.rng.uniform(-0.8, 0.8, self.N)
    self.z = self.rng.uniform(0.1, 2.0, self.N)
    self.kicked = False

  def speed(self, t):
    """How fast the stars come (depth per second), and for how long a streak is exposed."""
    if t < self.DARK:
      return 0.08, 0.04
    if t < self.GO:
      return 0.08 + 7.0 * ((t - self.DARK) / (self.GO - self.DARK)) ** 3, 0.04
    if t < self.ARRIVE:
      return 9.0, 0.06
    return 0.05, 0.04  # arrived: the streaks snap back into stars

  def step(self):
    if self.t is None:
      return
    self.t += self.dt
    if self.t >= self.END:
      self.t = None
      return
    v, _ = self.speed(self.t)
    self.z -= v * self.dt
    gone = self.z < 0.05
    if gone.any():  # past us: far away again, somewhere else
      k = int(gone.sum())
      self.z[gone] += 1.95
      self.x[gone] = self.rng.uniform(-1.4, 1.4, k)
      self.y[gone] = self.rng.uniform(-0.8, 0.8, k)
    if self.t < self.ARRIVE:  # the tunnel turns, slowly
      a = self._tunnel() * 0.5 * self.dt
      self.x, self.y = self.x * np.cos(a) - self.y * np.sin(a), self.x * np.sin(a) + self.y * np.cos(a)
    if not self.kicked and self.t >= self.JUMP:
      self.shake.kick(7)
      self.kicked = True

  def _space(self):
    t = self.t
    if t < self.DARK:
      return t / self.DARK
    if t < self.BACK:
      return 1.0
    return max(0.0, 1.0 - (t - self.BACK) / (self.END - self.BACK))

  def _tunnel(self):
    return 0.0 if not self.JUMP <= self.t < self.ARRIVE else min(1.0, (self.t - self.JUMP) / 0.15)

  def _flash(self):
    t = self.t
    return np.exp(-((t - self.JUMP) / 0.06) ** 2) + 0.7 * np.exp(-((t - self.ARRIVE) / 0.06) ** 2)

  def behind(self, bg, dim=1.0):
    space, tun = self._space(), self._tunnel()
    layer = self.tunnel.point(scale_lut(tun)) if tun > 0 else Image.new("RGB", (self.sw, self.sh))
    d = ImageDraw.Draw(layer)
    v, expo = self.speed(self.t)
    f, cx, cy = self.F * self.sw, self.sw / 2, self.sh / 2
    z0, z1 = self.z, self.z + v * expo + 0.004
    x0, y0 = cx + f * self.x / z0, cy + f * self.y / z0
    x1, y1 = cx + f * self.x / z1, cy + f * self.y / z1
    b = np.clip(0.5 / z0, 0.12, 1.0) * space
    blue = 0.35 * tun
    col = np.stack([b * 225 * (1 - blue), b * 235 * (1 - 0.5 * blue), b * 255], -1).astype(int)
    for i in np.flatnonzero((b > 0.03) & (np.abs(x0 - cx) < cx * 3) & (np.abs(y0 - cy) < cy * 3)):
      d.line((x1[i], y1[i], x0[i], y0[i]), fill=tuple(col[i]), width=2 if z0[i] < 0.35 else 1)
    glow = layer.reduce(2).filter(ImageFilter.GaussianBlur(1.2)).resize(layer.size, Image.BILINEAR)
    stars = ImageChops.add(layer, glow).resize((self.w, self.h), Image.BILINEAR)
    k = space * dim
    if k > 0.99:  # nothing left of the room
      return stars
    return ImageChops.add(bg.point(scale_lut(1.0 - k)) if k > 0.01 else bg, stars)

  def in_front(self, img):
    tun, flash = self._tunnel(), float(self._flash())
    if tun > 0:  # the blue light of the tunnel on you
      img = img.point(scale_lut(1 - 0.3 * tun, 1 - 0.1 * tun, 1 + 0.2 * tun))
    if flash > 0.02:
      img = Image.blend(img, Image.new("RGB", img.size, (235, 242, 255)), min(0.9, 0.9 * flash))
    return img


class Crawl:
  """Opening titles: the room behind you turns into stars, you dim, and gold lettering
  scrolls up and away into the distance: an episode title and a few paragraphs about the
  work. The text lies on a plane seen in perspective (one homography per frame; scrolling
  is a shift on the plane), fading out far away. ~/.config/matrix-cam/crawl.txt changes the
  text: paragraphs separated by blank lines, the first one the title, a line each. ~30 s;
  clear (0) ends it."""

  DEFAULT = """EPIZODA XLII
VÝSTUP NA MAKALU

Je to doba velkého vývoje. Statečný tým CRISPu se vydal zdolat vrchol MAKALU, projekt za projektem, ticket za ticketem.

Ve sprintech, code review a merge requestech doručuje nové funkce dřív, než kdokoli stihne napsat „a kdy to bude?“

Zatímco CETIN staví síť napříč celou zemí, vývojáři CRISPu hlídají, aby každý commit prošel pipeline a každé nasazení svítilo zeleně.

Teď se celý tým sešel na tomto meetingu, aby rozhodl o osudu dalšího releasu…"""
  FILE = Path.home() / ".config/matrix-cam/crawl.txt"
  TW, WIN = 1000, 1500   # plane px: width, and the length of it in view
  SPEED = 105            # plane px per second
  IN, OUT = 0.8, 1.0     # s
  GOLD = (255, 206, 72)
  DIM = 0.45             # what is left of you while it runs

  def __init__(self, w, h, fps, rng):
    self.w, self.h, self.dt = w, h, 1.0 / fps
    self.stars = starfield(w, h, rng, 260)
    self.strip = None  # the text, made at the first run (crawl.txt is read then)
    # where the plane lands in the picture: far edge narrow up high, near edge just past the
    # bottom, about as wide as the frame (the nearest line still fits)
    y0 = 0.09 * h
    quad = ((0.34 * w, y0), (0.66 * w, y0), (1.04 * w, 1.04 * h), (-0.04 * w, 1.04 * h))
    rect = ((0, 0), (self.TW, 0), (self.TW, self.WIN), (0, self.WIN))
    a = []
    for (x, y), (u, v) in zip(quad, rect):
      a.append((x, y, 1, 0, 0, 0, -x * u, -y * u))
      a.append((0, 0, 0, x, y, 1, -x * v, -y * v))
    self.coef = np.linalg.solve(np.array(a, np.float64), np.array(rect, np.float64).ravel())
    yy = np.arange(h, dtype=np.float32)
    u = np.clip((yy - (y0 + 0.03 * h)) / (0.42 * h), 0.0, 1.0)
    fade = Image.fromarray((u * u * (3 - 2 * u) * 255).astype(np.uint8)[:, None])
    self.fade = fade.resize((w, h), Image.NEAREST)  # far away the text fades into the dark
    self.t = None

  def _text(self):
    try:
      text = self.FILE.read_text().strip()
    except OSError:
      text = ""
    return text or self.DEFAULT

  def _make_strip(self):
    """The text on the flat plane, L: centred title lines, then justified paragraphs."""
    title_f = load_font(64, "Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold")
    body_f = load_font(44, "Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold")
    space = body_f.getlength(" ")
    paras = [p.strip() for p in re.split(r"\n\s*\n", self._text()) if p.strip()]
    lines = []  # (y, font, words, justified)
    y = 0
    for i, p in enumerate(paras):
      if i == 0:
        for line in p.splitlines():
          lines.append((y, title_f, line.strip(), None))
          y += 1.3 * title_f.size
        y += 1.0 * body_f.size
        continue
      words, cur = p.split(), []
      for word in words:
        if cur and body_f.getlength(" ".join(cur + [word])) > self.TW:
          lines.append((y, body_f, cur, True))
          y += 1.34 * body_f.size
          cur = []
        cur.append(word)
      if cur:
        lines.append((y, body_f, cur, False))
        y += 1.34 * body_f.size
      y += 0.75 * body_f.size
    strip = Image.new("L", (self.TW, int(y) + 8))
    d = ImageDraw.Draw(strip)
    for y, font, words, justify in lines:
      if justify is None:  # a title line
        d.text(((self.TW - font.getlength(words)) / 2, y), words, font=font, fill=255)
      elif justify and len(words) > 1 and (gap := (self.TW - sum(font.getlength(wd) for wd in words))
                                           / (len(words) - 1)) < 3 * space:  # stretched to both edges
        x = 0.0
        for wd in words:
          d.text((x, y), wd, font=font, fill=255)
          x += font.getlength(wd) + gap
      else:
        d.text((0, y), " ".join(words), font=font, fill=255)
    return strip

  @property
  def active(self):
    return self.t is not None

  def stop(self):
    self.t = None

  def trigger(self):
    if self.strip is None:
      self.strip = self._make_strip()
    self.t = 0.0
    # over when the last line is half faded away: the plane's row seen a fifth of the way down
    a, b, c, d, e, f, g, h = self.coef
    x, y = self.w / 2, 0.2 * self.h
    row = (d * x + e * y + f) / (g * x + h * y + 1)
    self.end = (self.strip.height - row + self.WIN) / self.SPEED

  def step(self):
    if self.t is not None:
      self.t += self.dt
      if self.t >= self.end:
        self.t = None

  def _k(self):
    return min(1.0, self.t / self.IN, max(0.0, (self.end - self.t) / self.OUT))

  def behind(self, bg, dim=1.0):
    k = self._k()
    if k < 1 or dim < 1:
      return ImageChops.add(bg.point(scale_lut(1.0 - k * dim)), self.stars.point(scale_lut(k)))
    return self.stars.copy()

  def dim(self, img):
    """You, darker, so the letters read over you."""
    return img.point(scale_lut(1.0 - (1.0 - self.DIM) * self._k()))

  def in_front(self, img):
    off = self.t * self.SPEED - self.WIN  # the plane's row at the far edge of the view
    a, b, c, d, e, f, g, h = self.coef
    coef = (a, b, c, d + off * g, e + off * h, f + off, g, h)
    text = self.strip.transform((self.w, self.h), Image.PERSPECTIVE, coef, Image.BILINEAR)
    mask = ImageChops.multiply(text, self.fade)
    k = self._k()
    if k < 1:
      mask = mask.point([int(v * k) for v in range(256)])
    img.paste(self.GOLD, (0, 0, self.w, self.h), mask)
    return img


class Hologram:
  """"Hologram" mode: you as a flickering blue projection in a dark room. The person mask
  cuts you out and you turn into translucent blue-white light: scanlines you can see the
  room through, a brighter band rolling up, a faint glow around you, now and then a flicker
  or a slice of you jumping sideways, and a cone of light rising from a projector at the
  bottom. Switched on you build up from the bottom, switched off you flicker out."""

  TINT = (0.5, 1.0, 1.4)     # the colour of it all, per channel (blue clips: cyan-white highlights)
  ROOM = 0.12                # what is left of the room's brightness
  ALPHA = 0.8                # how solid you are
  ON, OFF = 0.7, 0.45        # s

  def __init__(self, w, h, fps, rng):
    self.w, self.h, self.dt, self.rng = w, h, 1.0 / fps, rng
    self.on = False
    self.state, self.t, self.age = "off", 0.0, 0.0
    # It is all one colour, so it is all worked out as one brightness and tinted at the end:
    # single-channel images, a third of the work of RGB (~7 ms a frame instead of ~18).
    self.lift = [int(26 + 229 * (v / 255) ** 0.7) for v in range(256)]  # mid tones up: you are light
    self.tint = [min(255, int(v * k)) for k in self.TINT for v in range(256)]
    self.room_lut = [int(v * self.ROOM) for v in range(256)]
    self.bloom_lut = [int(v * 0.45) for v in range(256)]
    # the cone of light from a projector just under the bottom edge, as brightness; at a
    # quarter of the size, like your glow: both are soft
    qw, qh = w // 4, h // 4
    y, x = np.mgrid[0:qh, 0:qw].astype(np.float32)
    half = 0.03 * qw + (qh - y) / qh * 0.33 * qw
    cone = np.clip(1.0 - np.abs(x - qw / 2) / half, 0.0, 1.0) ** 1.6 * (y / qh) ** 1.3 * 0.3
    cone *= 0.85 + 0.15 * np.cos(np.arctan2(x - qw / 2, qh + 5 - y) * 60)  # faint rays
    cone += 0.7 * np.exp(-(((x - qw / 2) / (0.09 * qw)) ** 2 + ((y - qh) / (0.035 * qh)) ** 2))  # the lens
    self.cone = Image.fromarray((np.clip(cone, 0, 1) * 255).astype(np.uint8))
    self.scan = 1.0 - 0.5 * (0.5 - 0.5 * np.cos(2 * np.pi * np.arange(h) / 4))  # period 4 px
    self.glitch = []  # [frames left, y0, y1, dx]

  @property
  def active(self):
    return self.state != "off"

  def stop(self):
    self.on, self.state = False, "off"

  def step(self):
    self.t += self.dt
    self.age += self.dt
    if self.on and self.state in ("off", "closing"):
      self.state, self.t = "opening", 0.0
    elif not self.on and self.state in ("on", "opening"):
      self.state, self.t = "closing", 0.0
    elif self.state == "opening" and self.t >= self.ON:
      self.state = "on"
    elif self.state == "closing" and self.t >= self.OFF:
      self.state = "off"
    self.glitch = [[n - 1, *rest] for n, *rest in self.glitch if n > 1]
    if self.rng.random() < 0.025:  # a slice of you jumps sideways for a few frames
      for _ in range(self.rng.integers(1, 4)):
        y0 = int(self.rng.uniform(0, self.h - 20))
        self.glitch.append([int(self.rng.integers(2, 6)), y0, y0 + int(self.rng.uniform(6, 50)),
                            int(self.rng.choice((-1, 1)) * self.rng.uniform(6, 30))])

  def render(self, img, person):
    if self.state == "off" or person is None:
      return img
    w, h = self.w, self.h
    k = 1.0
    if self.state == "opening":
      k = self.t / self.ON
    elif self.state == "closing":
      k = 1.0 - self.t / self.OFF
    lum = img.convert("L")
    # how solid each row is: scanlines, the rolling band, the flicker, the build-up
    yy = np.arange(h, dtype=np.float32)
    band_y = h + 80 - (self.age * 140) % (h + 240)
    rows = self.scan * (0.82 + 0.4 * np.exp(-((yy - band_y) / 28) ** 2))
    flick = self.rng.uniform(0.45, 0.8) if self.rng.random() < 0.04 else self.rng.uniform(0.93, 1.0)
    if self.state == "opening":  # built up from the bottom, unsteadily
      rows *= np.clip((yy - h * (1 - k * 1.15)) / 40, 0, 1) * self.rng.uniform(0.5, 1.0)
    elif self.state == "closing":
      flick *= k * self.rng.uniform(0.2, 1.0)
    rows = np.clip(rows * self.ALPHA * flick, 0, 1)
    gain = Image.fromarray((rows * 255).astype(np.uint8)[:, None]).resize((w, h), Image.NEAREST)
    alpha = ImageChops.multiply(person, gain)
    you = lum
    if self.glitch:
      you = lum.copy()
      for _, y0, y1, dx in self.glitch:
        for im in (you, alpha):
          im.paste(im.crop((0, y0, w, y1)), (dx, y0))
    # light on the dark room: the projector's cone and the light of you glowing out into it
    glow = ImageChops.multiply(you.reduce(4).point(self.lift), alpha.reduce(4)).filter(ImageFilter.GaussianBlur(4))
    light = ImageChops.add(self.cone, glow.point(self.bloom_lut)).resize((w, h), Image.BILINEAR)
    mono = Image.composite(you.point(self.lift), ImageChops.add(lum.point(self.room_lut), light), alpha)
    out = Image.merge("RGB", (mono, mono, mono)).point(self.tint)
    return Image.blend(img, out, k) if k < 1 else out  # the room darkening as it switches on


# ---------------------------------------------------------------- live backgrounds
class LiveBackground:
  """A live webcam behind you instead of the room (the person mask keeps you in front):
  the ISS, the Shibuya crossing, Abbey Road or Sněžka. A worker thread brings the frames:
  for a YouTube live stream yt-dlp finds the HLS address and ffmpeg decodes it, 10 frames
  a second, already scaled and cropped to the picture; an image is fetched every minute.
  When the stream drops it tries again; until the first frame arrives your own background
  stays. A small badge in the corner names the source. One at a time; on/off modes."""

  FPS = 10

  def __init__(self, w, h):
    self.w, self.h = w, h
    self.source, self.frame = None, None
    self.stop_flag, self.proc = threading.Event(), None
    # set() against the thread of the previous source, which may still be finishing a fetch
    self.lock = threading.Lock()
    self.font = load_font(round(0.03 * h), "Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold")

  @property
  def active(self):
    return self.source is not None

  def set(self, source):
    """Switches to source (a LIVE_BACKGROUNDS id), or off with None."""
    if source == self.source:
      return
    with self.lock:
      self.stop_flag.set()
      if self.proc:
        try:
          self.proc.kill()
        except OSError:
          pass
      self.source, self.frame, self.proc = source, None, None
      if source:
        self.stop_flag = threading.Event()
        threading.Thread(target=self._run, args=(source, self.stop_flag), name="live", daemon=True).start()

  def _keep(self, stop, frame=None, proc=None):
    """Stores what a source's thread got, unless that source has been switched off since
    (its picture would stay behind the person with the menu saying off); False then."""
    with self.lock:
      if stop.is_set():
        return False
      if frame is not None:
        self.frame = frame
      if proc is not None:
        self.proc = proc
      return True

  def _cover(self, img):
    """img scaled to cover the picture, the overflow cropped evenly."""
    s = max(self.w / img.width, self.h / img.height)
    img = img.resize((max(self.w, round(img.width * s)), max(self.h, round(img.height * s))), Image.BILINEAR)
    x, y = (img.width - self.w) // 2, (img.height - self.h) // 2
    return img.crop((x, y, x + self.w, y + self.h))

  @staticmethod
  def _stream(url, search):
    """The HLS address of a YouTube live stream; if the video is gone, the first live
    result of the search."""
    def hls(u):
      out = subprocess.run(["yt-dlp", "-q", "--no-warnings", "-g", "-f", "bv*[height<=480]/b", u],
                           capture_output=True, text=True, timeout=45)
      if out.returncode or not out.stdout.strip():
        raise RuntimeError(out.stderr.strip().splitlines()[-1] if out.stderr.strip() else "no stream")
      return out.stdout.split()[0]
    try:
      return hls(url)
    except Exception:
      if not search:
        raise
      found = subprocess.run(["yt-dlp", "--no-warnings", "--flat-playlist", "--print", "%(id)s %(live_status)s",
                              search], capture_output=True, text=True, timeout=60).stdout.split("\n")
      for line in found:
        vid, _, status = line.partition(" ")
        if status.strip() == "is_live":
          return hls(f"https://www.youtube.com/watch?v={vid}")
      raise

  def _run(self, source, stop):
    _badge, url, search = LIVE_BACKGROUNDS[source]
    w, h = self.w, self.h
    while not stop.is_set():
      try:
        if not url.startswith("https://www.youtube.com/"):  # an image: again every minute
          if not self._keep(stop, frame=self._cover(Image.open(io.BytesIO(urllib.request.urlopen(
              urllib.request.Request(url, headers={"User-Agent": "matrix-cam/1.0"}), timeout=15).read())).convert("RGB"))):
            return
          stop.wait(60)
          continue
        stream = self._stream(url, search)
        vf = f"fps={self.FPS},scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}"
        # -re: frames at the stream's own pace, not each HLS segment decoded in one burst
        # (a jumpy background and CPU spikes) followed by a wait for the next one
        proc = subprocess.Popen(["ffmpeg", "-hide_banner", "-loglevel", "error", "-nostdin", "-re", "-i", stream,
                                 "-an", "-vf", vf, "-f", "rawvideo", "-pix_fmt", "rgb24", "-"],
                                stdout=subprocess.PIPE)
        size = w * h * 3
        if self._keep(stop, proc=proc):
          while len(buf := proc.stdout.read(size)) == size:
            if not self._keep(stop, frame=Image.frombytes("RGB", (w, h), buf)):
              break
        proc.kill()
        proc.wait()
      except Exception as e:
        print(f"matrix-cam: live background {source}: {e}", file=sys.stderr)
      stop.wait(10)  # the stream dropped or failed: try again in a while

  def badge(self, img):
    """● LIVE and the source in the top right corner; img in place."""
    text = ("ŽIVĚ  " if self.frame is not None else "PŘIPOJUJI  ") + LIVE_BACKGROUNDS[self.source][0]
    d = ImageDraw.Draw(img)
    l, t, r, b = self.font.getbbox(text)
    pad = round(0.012 * self.h)
    dot = (b - t)
    x1, y0 = int(0.97 * self.w), int(0.04 * self.h)
    x0 = x1 - (r - l) - dot - 3 * pad
    d.rounded_rectangle((x0, y0, x1, y0 + (b - t) + 2 * pad), radius=pad, fill=(0, 0, 0))
    d.ellipse((x0 + pad, y0 + pad + dot * 0.15, x0 + pad + dot * 0.7, y0 + pad + dot * 0.85),
              fill=(230, 30, 40) if self.frame is not None else (150, 150, 150))
    d.text((x0 + 2 * pad + dot * 0.7 - l, y0 + pad - t), text, font=self.font, fill=(245, 245, 245))
    return img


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


VIDIOC_ENUM_FMT = 0xC0405602  # _IOWR('V', 2, struct v4l2_fmtdesc), 64 bytes


def does_mjpeg(dev):
  """Whether the V4L2 device offers MJPEG capture (asking does not take the camera)."""
  try:
    fd = os.open(dev, os.O_RDWR | os.O_NONBLOCK)
  except OSError:
    return False
  try:
    for i in range(64):
      fmt = bytearray(struct.pack("=II", i, 1) + bytes(56))  # index, V4L2_BUF_TYPE_VIDEO_CAPTURE
      try:
        fcntl.ioctl(fd, VIDIOC_ENUM_FMT, fmt)
      except OSError:
        return False
      if fmt[44:48] == b"MJPG":  # pixelformat, after index/type/flags/description[32]
        return True
    return False
  finally:
    os.close(fd)


VIDIOC_SUBSCRIBE_EVENT = 0x4020565A  # _IOW('V', 90, struct v4l2_event_subscription), 32 bytes
VIDIOC_DQEVENT = 0x80885659  # _IOR('V', 89, struct v4l2_event), 136 bytes on 64-bit
V4L2_EVENT_SUB_FL_SEND_INITIAL = 1
# v4l2loopback's own event (V4L2_EVENT_PRIVATE_START + 0x08E00000 + 1): its count is 1 while
# an app streams from the device, 0 when none does; sent on every STREAMON/STREAMOFF and close
V4L2_EVENT_PRI_CLIENT_USAGE = 0x08000000 + 0x08E00000 + 1


class Viewers:
  """Whether an app is reading the loopback device, from v4l2loopback's client usage event.
  The filter needs the real camera and the effects only while one does."""

  LINGER = 5.0  # seconds to keep going after the last app stops (a call switching resolution)

  def __init__(self, dev):
    self.fd = os.open(dev, os.O_RDWR | os.O_NONBLOCK)  # neither a reader nor a writer of frames
    try:
      fcntl.ioctl(self.fd, VIDIOC_SUBSCRIBE_EVENT,
                  struct.pack("=III20x", V4L2_EVENT_PRI_CLIENT_USAGE, 0, V4L2_EVENT_SUB_FL_SEND_INITIAL))
    except OSError:
      os.close(self.fd)
      raise
    self.count, self.left = 0, time.monotonic()
    self.changed = threading.Event()
    threading.Thread(target=self._run, name="viewers", daemon=True).start()

  def watching(self):
    return self.count > 0 or time.monotonic() - self.left < self.LINGER

  def _run(self):
    poll = select.poll()
    poll.register(self.fd, select.POLLPRI)
    ev = bytearray(136)
    while True:
      for _fd, mask in poll.poll():
        if mask & (select.POLLERR | select.POLLHUP | select.POLLNVAL):
          print("matrix-cam: lost the loopback client events; the camera stays on", file=sys.stderr)
          self.count = 1
          self.changed.set()
          return
      while True:
        try:
          fcntl.ioctl(self.fd, VIDIOC_DQEVENT, ev)
        except OSError:  # ENOENT: no more queued
          break
        if struct.unpack_from("=I", ev, 0)[0] == V4L2_EVENT_PRI_CLIENT_USAGE:
          count = struct.unpack_from("=I", ev, 8)[0]  # the union starts 8-aligned
          if self.count and not count:
            self.left = time.monotonic()
          self.count = count
          self.changed.set()


def find_camera():
  # by-path links exist only for real (USB) cameras, never for v4l2loopback devices. Not by-id:
  # a built-in camera is often an RGB and an IR interface with the same serial, their by-id
  # links collide and the IR one (GREY only) can win. Take the first that does MJPEG.
  # The link, not the /dev/videoN behind it: the filter runs for days and opens the camera
  # for every call, and the number can change on a replug or a resume, the USB path not.
  cams = {}
  for link in sorted(Path("/dev/v4l/by-path").glob("*-video-index0")):
    cams.setdefault(link.resolve(), link)  # usb- and usbv2- links to the same node: one
  for link in cams.values():
    if does_mjpeg(link):
      return str(link)
  return str(next(iter(cams.values()))) if cams else "/dev/video0"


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


def runtime_path(name):
  return Path(os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}") / name


def running_pid(pidf):
  """PID of another live matrix-cam filter recorded in pidf, else None."""
  try:
    pid = int(pidf.read_text())
    cmdline = Path(f"/proc/{pid}/cmdline").read_bytes()
  except (OSError, ValueError):
    return None
  return pid if pid != os.getpid() and b"matrix-cam.py" in cmdline else None


def open_command_fifo(path):
  """The command FIFO, opened read-write: the filter itself then always counts as a
  writer, so its read never hits EOF between commands, and as a reader, so a writer
  never blocks while the filter runs."""
  try:
    if not stat.S_ISFIFO(path.lstat().st_mode):
      path.unlink()
      os.mkfifo(path, 0o600)
  except FileNotFoundError:
    os.mkfifo(path, 0o600)
  return os.open(path, os.O_RDWR)


def read_commands(fd, commands):
  with open(fd, encoding="utf-8", errors="replace") as f:
    for line in f:
      if cmd := line.strip():
        commands.put(cmd)


def write_menu(path, modes, hidden=()):
  """MENU as TSV for the rofi menu: id, key, kind, on (1/0), emoji, label, keywords.
  Entries in hidden (unavailable in this filter) are left out, so the menu cannot offer them."""
  tmp = path.with_name(path.name + ".tmp")
  tmp.write_text("".join(f"{i}\t{key}\t{kind}\t{int(modes.get(i, False))}\t{emoji}\t{label}\t{kw}\n"
                         for i, key, kind, emoji, label, kw in MENU if i not in hidden), encoding="utf-8")
  tmp.replace(path)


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
                 help="row sweep right away, downpour at 2.5 s, code vision at 8 s, fireworks at 14 s")
  p.add_argument("--code-seconds", type=float, default=4.0,
                 help="how long code vision holds once fully in (default: %(default)s)")
  p.add_argument("--code-font-size", type=int, default=9,
                 help="glyph size for code vision; smaller = more detail (default: %(default)s)")
  p.add_argument("--stats", action="store_true", help="print render time every 5 s")
  p.add_argument("--seed", type=int)
  p.add_argument("--mirror", action=argparse.BooleanOptionalAction, default=True,
                 help="flip left/right, like a mirror (default: on)")
  p.add_argument("--blur", type=float, default=12,
                 help="background blur radius in px; 0 = start with the blur off (the menu "
                      "then turns it on at 12) (default: %(default)s)")
  p.add_argument("--rain-behind", action="store_true",
                 help="rain falls behind you instead of over the whole picture")
  p.add_argument("--face-model", default=str(DEFAULT_FACE_MODEL),
                 help="UltraFace RFB-320 face detector ONNX model, for the ship computer (default: %(default)s)")
  p.add_argument("--model", default=str(DEFAULT_MODEL),
                 help="selfie segmentation ONNX model (default: %(default)s)")
  return p.parse_args()


def main():
  if len(sys.argv) > 1 and sys.argv[1] in ("on", "off", "status", "menu", "fx", "clear", "preview"):
    sys.exit(f"matrix-cam.py is the filter itself; the control command is: matrix-cam {sys.argv[1]}")
  args = parse_args()
  pidf = runtime_path("matrix-cam.pid")
  if pid := running_pid(pidf):
    # a second filter would take over the PID file and the command FIFO, and remove
    # them on its way out — the first one would be left without a menu
    sys.exit(f"matrix-cam: already running (pid {pid}); stop it first: matrix-cam off")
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
  # The person mask is always on: the blur can be switched on at any time, and effects
  # like the fireworks go behind the person.
  seg = None
  try:
    seg = Segmenter(args.model, w, h)
  except Exception as e:  # missing model / onnxruntime: keep the camera working
    print(f"matrix-cam: background segmentation off ({e})", file=sys.stderr)
  code = CodeVision(w, h, args.code_font_size, args.fps, np.random.default_rng(args.seed), args.code_seconds)
  st = State(ren.rows, ren.cols, ren.n_glyphs, args.fps, np.random.default_rng(args.seed))
  fw = Fireworks(w, h, args.fps, np.random.default_rng(args.seed))
  wfw = WordFireworks(w, h, args.fps, np.random.default_rng(args.seed))
  shake = Shake(args.fps, np.random.default_rng(args.seed))
  stamp = Stamp(w, h, args.fps, np.random.default_rng(args.seed), shake)
  dejavu = DejaVu(w, h, args.fps, np.random.default_rng(args.seed))
  away = Away(w, h, args.fps)
  facedet = None
  try:
    facedet = FaceDetector(args.face_model, w, h)
  except Exception as e:  # missing model: the rest works, the ship computer is not offered
    print(f"matrix-cam: face detection off ({e})", file=sys.stderr)
  ship = ShipComputer(w, h, args.fps, np.random.default_rng(args.seed))
  track = FaceTrack(w, h)
  confetti = Confetti(w, h, args.fps, np.random.default_rng(args.seed))
  halo = Hallelujah(w, h, args.fps, np.random.default_rng(args.seed))
  mind = MindBlown(w, h, args.fps, np.random.default_rng(args.seed), shake)
  privacy = Privacy(args.fps)
  winter = Winter(w, h, args.fps, np.random.default_rng(args.seed))
  nametag = NameTag(w, h, args.fps, np.random.default_rng(args.seed))
  clones = Clones(w, h, args.fps, np.random.default_rng(args.seed), st, ren)
  witness = Witness(w, h)
  ticker = Ticker(w, h, args.fps)
  vhs = VHS(w, h, args.fps, np.random.default_rng(args.seed))
  shades = Shades(w, h, args.fps)
  onfire = OnFire(w, h, args.fps, np.random.default_rng(args.seed))
  caption = Caption(w, h, args.fps)
  hyper = Hyperspace(w, h, args.fps, np.random.default_rng(args.seed), shake)
  crawl = Crawl(w, h, args.fps, np.random.default_rng(args.seed))
  holo = Hologram(w, h, args.fps, np.random.default_rng(args.seed))
  person = None  # the latest person mask, for commands that need the head
  blur_radius = args.blur if args.blur > 0 else 12.0
  # the rain starts off (the menu turns it on), except in --demo, which shows everything
  modes = {"rain": args.demo, "blur": seg is not None and args.blur > 0, "brb": False, "ship": False,
           "privacy": False, "winter": False, "witness": False, "ticker": False, "vhs": False, "holo": False}
  live = LiveBackground(w, h)
  modes.update(dict.fromkeys(LIVE_BACKGROUNDS, False))
  # without the person mask there is no background to swap or blur
  hidden = (() if seg else ("blur", "holo", *LIVE_BACKGROUNDS)) + (() if facedet else ("ship",))

  def stop_effects():
    """Everything running gone at once (the modes stay switched as they are)."""
    clear_rain(st)
    code.stop()
    fw.stop()
    wfw.stop()
    stamp.stop()
    shake.stop()
    dejavu.stop()
    away.stop()  # at once, no fade or collapse: it is the panic key
    ship.stop()
    confetti.stop()
    halo.stop()
    mind.stop()
    winter.stop()  # the snow and the hat gone at once
    nametag.stop()
    clones.stop()
    shades.stop()
    onfire.stop()
    caption.stop()
    hyper.stop()
    crawl.stop()
    holo.stop()  # at once, like the ship computer

  def run(cmd):
    """Applies one menu command; True when a mode changed (the menu file needs a rewrite)."""
    if KIND.get(cmd) in ("mode", "filter") and cmd not in hidden:
      modes[cmd] = not modes[cmd]
      if cmd in LIVE_BACKGROUNDS and modes[cmd]:  # one live background at a time
        for other in LIVE_BACKGROUNDS:
          modes[other] = other == cmd
      if cmd == "privacy" and modes[cmd]:
        dejavu.stop()  # it must not replay what was on screen before
      return True
    if cmd == "downpour":
      trigger_burst(st)
    elif cmd == "code":
      code.trigger()
    elif cmd == "fireworks":
      fw.trigger()
    elif cmd in WORDS:
      wfw.trigger(WORDS[cmd])
    elif cmd in STAMPS:
      stamp.trigger(cmd)
    elif cmd == "dejavu":
      if not modes["privacy"]:
        dejavu.trigger()
    elif cmd == "confetti":
      confetti.trigger()
    elif cmd == "halo":
      halo.trigger(track.head(person))
    elif cmd == "mind":
      mind.trigger(track.head(person))
    elif cmd == "nametag":
      nametag.trigger()
    elif cmd == "clones":
      clones.trigger()
    elif cmd == "shades":
      shades.trigger()
    elif cmd == "onfire":
      onfire.trigger()
    elif cmd == "caption":
      caption.trigger()
    elif cmd == "hyper":
      hyper.trigger()
    elif cmd == "crawl":
      crawl.trigger()
    elif cmd == "clear":
      stop_effects()
      on = [i for i in modes if KIND[i] == "mode" and modes[i]]  # filters stay as they are
      modes.update(dict.fromkeys(on, False))
      return bool(on)
    else:
      print(f"matrix-cam: unknown command {cmd!r}", file=sys.stderr)
    return False

  signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
  # Commands are applied by the main loop at the start of a frame, so effects never
  # change state halfway through one.
  commands = queue.SimpleQueue()
  fifo, menu = runtime_path("matrix-cam.cmd"), runtime_path("matrix-cam.menu")
  try:
    pidf.write_text(f"{os.getpid()}\n")
    fd = open_command_fifo(fifo)
    threading.Thread(target=read_commands, args=(fd, commands), name="commands", daemon=True).start()
    write_menu(menu, modes, hidden)
  except OSError as e:
    print(f"matrix-cam: no runtime control ({e}); the menu will not reach this instance", file=sys.stderr)

  sink = subprocess.Popen(sink_cmd(out, w, h, args.fps), stdin=subprocess.PIPE)
  # The camera and the effects only while an app reads the loopback device (plus the first
  # frame, which checks the camera and makes the device a camera for apps to list). In
  # between, the sink stays open with a black picture and the real camera is free.
  viewers = None
  if out.startswith("/dev/video"):
    try:
      viewers = Viewers(out)
    except OSError as e:  # v4l2loopback older than 0.12.7, or not v4l2loopback at all
      print(f"matrix-cam: cannot tell when an app reads {out} ({e}); the camera stays on", file=sys.stderr)
  print(f"matrix-cam: {args.input} -> {out} ({w}x{h}@{args.fps}, grid {ren.cols}x{ren.rows})"
        + (", camera only while an app reads it" if viewers else ""), file=sys.stderr)

  # Two-stage pipeline: a reader thread grabs frames and does the per-frame work that
  # does not depend on the rain (segmentation, background blur); the main thread does
  # the rain and output. PIL and onnxruntime release the GIL, so the stages overlap —
  # at the cost of one frame (33 ms) of extra latency.
  frames = queue.Queue(maxsize=2)
  stage1 = [0.0, 0.0]  # total, worst (seconds)

  nread = [0]
  cam = [None]  # the camera ffmpeg while it runs
  quitting = threading.Event()

  def wanted():
    return viewers is None or viewers.watching() or nread[0] == 0

  crashed = threading.Event()

  def reader():
    # A failure here (no process to start, onnxruntime) must end the filter, not leave it
    # sending black forever as "active", maybe with the camera ffmpeg still holding the camera
    try:
      read_camera()
    except Exception:
      traceback.print_exc()
      crashed.set()
      frames.put(None)

  def read_camera():
    failing = False
    while True:
      while not (wanted() or quitting.is_set()):
        viewers.changed.wait(1)
        viewers.changed.clear()
      if quitting.is_set():
        return
      start = nread[0]
      src = cam[0] = subprocess.Popen(source_cmd(args.input, w, h, args.fps, args.mirror), stdout=subprocess.PIPE)
      ok = True
      while ok and wanted() and not quitting.is_set():
        ok = process(src)
      src.terminate()
      # drained rather than closed: ffmpeg finishes the frame it is writing and exits
      # quietly, instead of a screenful of broken pipe errors in the journal
      killer = threading.Timer(5, src.kill)
      killer.start()
      try:
        while src.stdout.read(1 << 16):
          pass
      except OSError:
        pass
      killer.cancel()
      src.stdout.close()
      src.wait()
      cam[0] = None
      # the camera ffmpeg also gets the SIGINT of a Ctrl+C (or a SIGTERM to the whole unit),
      # maybe before the main thread gets to quitting: that is no lost camera
      if quitting.is_set() or (not ok and quitting.wait(0.3)):
        return
      if ok:  # nobody watching any more
        continue
      if nread[0] == 0:  # no frame ever: fail at start, like before
        frames.put(None)
        return
      if nread[0] > start:
        failing = False
      if not failing:  # taken by another app while nobody watched, or unplugged
        print(f"matrix-cam: lost {args.input}; trying again every 3 s", file=sys.stderr)
      failing = True
      quitting.wait(3)

  def process(src):
    """Reads one frame from the camera and queues it with its stage 1 work; False at EOF."""
    buf = bytearray(w * h * 3)
    try:
      if not read_exact(src.stdout, memoryview(buf)):
        return False
    except OSError:
      return False
    t0 = time.perf_counter()
    img = person = bg = face = None
    # every frame for the ship computer, every third for the effects around the head
    nread[0] += 1
    want_face = facedet is not None and (modes["ship"] or ship.active or modes["witness"]
                                         or shades.active or nread[0] % 3 == 0)
    if seg or want_face:
      img = Image.frombytes("RGB", (w, h), buf)
    if seg:
      person = seg.mask(img)
      if modes["blur"]:  # switched by the main thread; a frame late at worst
        bg = blur_image(img, blur_radius)
    if want_face:
      face = facedet.detect(img)
    dt = time.perf_counter() - t0
    stage1[0] += dt
    stage1[1] = max(stage1[1], dt)
    frames.put((buf, img, person, bg, face))
    return True

  reading = threading.Thread(target=reader, name="reader", daemon=True)
  reading.start()

  def apply_commands():
    """Runs the queued menu commands; True when there were any."""
    ran = changed = False
    while not commands.empty():
      changed |= run(commands.get())
      ran = True
    if changed:
      try:
        write_menu(menu, modes, hidden)
      except OSError as e:
        print(f"matrix-cam: cannot update {menu} ({e})", file=sys.stderr)
    return ran

  n = 0
  idle = False  # nobody watching: the camera off, the device black
  black, last_out = bytes(w * h * 3), 0.0
  spent, worst, t_report = 0.0, 0.0, time.monotonic()
  try:
    while True:
      watched = wanted()
      try:
        item = frames.get(timeout=1 / args.fps if watched else 0.5)
      except queue.Empty:  # no camera frame: off, (re)starting or lost
        ran = apply_commands()  # the menu works meanwhile too
        if not watched and not idle:
          live.set(None)  # no webcam stream for nobody; the next frame brings it back
          idle = ran = True
        if idle and ran:
          # Nothing carries over into the next call, maybe hours later: neither what was
          # still running when the last app left (frozen since), nor a stamp or fireworks
          # picked from the menu meanwhile, which nobody saw. Déjà vu included: nothing
          # from this call replayed in the next one. Modes (rain, blur, ...) stay on.
          stop_effects()
        # Without camera frames the device gets black ones: twice a second while nobody
        # watches, at the full rate while an app waits for the camera. A reader's first
        # frame is then never an old picture, and the timestamps run on without a gap —
        # ffplay and browsers pace by them, and a gap of minutes stalls them for minutes.
        if idle or (n and time.monotonic() - last_out >= 0.5):
          sink.stdin.write(black)
          sink.stdin.flush()
          last_out = time.monotonic()
        continue
      if item is None:
        break
      idle = False
      buf, img, person, bg, face = item
      n += 1
      t0 = time.perf_counter()
      apply_commands()
      tint = advance(st, args, n if args.demo else 0, modes["rain"])
      out_bytes = buf
      if args.demo and n == int(8 * args.fps):
        code.trigger()
      if args.demo and n == int(14 * args.fps):
        fw.trigger()
      code.step()
      fw.step()
      wfw.step()
      stamp.step()
      away.on = modes["brb"]
      away.step()
      ship.on = modes["ship"]
      ship.step(face)
      track.update(face)
      confetti.step()
      halo.step()
      mind.step()
      privacy.on = modes["privacy"]
      privacy.step()
      winter.on = modes["winter"]
      winter.step()
      nametag.step()
      clones.step()
      witness.on = modes["witness"]
      ticker.on = modes["ticker"]
      ticker.step()
      vhs.on = modes["vhs"]
      shades.step()
      onfire.step()
      caption.step()
      hyper.step()
      crawl.step()
      holo.on = modes["holo"]
      holo.step()
      live.set(next((k for k in LIVE_BACKGROUNDS if modes[k]), None))
      live_frame = live.frame if person is not None else None
      fx = tint > 0.01 or st.inten.max() >= 0.004
      if code.state == "on":  # the whole picture is code: skip the rain work
        fx = False
      # something to draw behind the person (needs the mask, and a background to draw on)
      behind = person is not None and (fw.active or wfw.active or halo.active or winter.active
                                       or clones.active or onfire.active or live_frame is not None
                                       or hyper.active or crawl.active
                                       or (fx and args.rain_behind))
      if fx or bg is not None or behind or any(e.active for e in (
          code, fw, wfw, stamp, shake, away, ship, confetti, halo, mind, privacy, winter,
          nametag, clones, witness, ticker, vhs, shades, onfire, caption, hyper, crawl, holo, live)):
        if img is None:
          img = Image.frombytes("RGB", (w, h), buf)
        raw = img  # the camera as it is, for the ship computer
        if fx:
          img = ren.tint(img, tint)
        if bg is not None or behind:
          if live_frame is not None:  # a live webcam instead of the room
            bg = ren.tint(live_frame.copy(), tint) if fx else live_frame.copy()
          elif bg is None:  # blur off: a sharp background, just to draw behind the person
            bg = img.copy()
          elif fx:
            bg = ren.tint(bg, tint)  # tint and blur are both linear, so the order does not matter
          if fx and args.rain_behind:
            ren.overlay(bg, st)
          if fw.active:
            bg = fw.render(bg)
          if wfw.active:
            bg = wfw.night(bg)
          if halo.active:
            bg = halo.rays(bg, track.head(person))
          if winter.active:
            bg = winter.snow_behind(bg)
          if clones.active:
            bg = clones.render(bg, raw, person)
          if onfire.active:
            bg = onfire.behind(bg)
          if hyper.active:
            bg = hyper.behind(bg)
          if crawl.active:
            bg = crawl.behind(bg)
            img = crawl.dim(img)
          img = Image.composite(img, bg, person)
        else:  # no person mask: over everything, and dim the person less
          if fw.active:
            img = fw.render(img, dim=0.5)
          if wfw.active:
            img = wfw.night(img, dim=0.5)
          if onfire.active:
            img = onfire.behind(img)
          if hyper.active:
            img = hyper.behind(img, dim=0.5)
          if crawl.active:
            img = crawl.behind(img, dim=0.6)
        if holo.active:  # you as light, the room dark
          img = holo.render(img, person)
        if ship.active:  # the head alone on the old screen, instead of the picture
          img = ship.render(img, raw, person)
        if witness.active:
          img = witness.render(img, track.head(person))
        if wfw.active:  # the word in front of the person
          img = wfw.light(img)
        if halo.active:
          img = halo.halo(img, track.head(person))
        if winter.active:
          img = winter.front_and_hat(img, track.head(person))
        if onfire.active:
          img = onfire.in_front(img)
        if shades.active:
          img = shades.render(img, track.head(person))
        if mind.active:
          img = mind.render(img)
        if confetti.active:
          img = confetti.render(img)
        if nametag.active:
          img = nametag.render(img)
        if crawl.active:
          img = crawl.in_front(img)
        if ticker.active:
          img = ticker.render(img)
        if caption.active:
          img = caption.render(img)
        if live.active:
          img = live.badge(img)
        if hyper.active:  # the flashes and the tunnel light, over everything
          img = hyper.in_front(img)
        if code.active:
          code.sample(img, person)
        if fx and not (seg and args.rain_behind):
          ren.overlay(img, st)
        if code.active:
          img = code.render(img)
        if away.active:
          img = away.render(img)
        if vhs.active:  # the look of everything above
          img = vhs.render(img)
        if privacy.active:  # last of the picture: hides everything above, ship computer included
          img = privacy.render(img)
        if stamp.active:  # on top of everything, it is a stamp on the picture
          img = stamp.render(img)
        img = shake.apply(img)
        out_bytes = img.tobytes()
      out_bytes = dejavu.frame(out_bytes)  # last: it replays what was sent
      dt = time.perf_counter() - t0
      spent += dt
      worst = max(worst, dt)
      sink.stdin.write(out_bytes)
      last_out = time.monotonic()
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
    live.set(None)  # stops its ffmpeg
    quitting.set()  # the reader stops the camera (quietly, as when nobody watches) and returns
    deadline = time.monotonic() + 6
    while reading.is_alive() and time.monotonic() < deadline:
      try:
        frames.get(timeout=0.1)  # so that it never waits on a full queue
      except queue.Empty:
        pass
    if src := cam[0]:  # stuck: the hard way
      src.kill()
    try:
      sink.stdin.close()
    except (BrokenPipeError, OSError):
      pass
    try:
      sink.wait(timeout=5)
    except subprocess.TimeoutExpired:
      sink.kill()
    try:
      if pidf.read_text().strip() == str(os.getpid()):
        for f in (fifo, menu, pidf):
          f.unlink(missing_ok=True)
    except OSError:
      pass
  if crashed.is_set():
    sys.exit("matrix-cam: reading the camera failed (traceback above)")
  if n == 0:
    sys.exit(f"matrix-cam: no frames from {args.input} (camera busy or missing?)")


if __name__ == "__main__":
  main()
