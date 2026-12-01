# matrix-cam-rs — the Matrix Cam filter

The filter behind the Matrix Cam virtual camera, in Rust as one binary. It started as
a port of the original Python filter (now frozen in `optional/matrix-cam/python/`, no
longer installed): the same picture, the same effects menu, a fraction of the CPU and
memory.

    camera (MJPEG, V4L2 mmap) -> person mask (selfie segmentation, onnxruntime)
      -> face (UltraFace, onnxruntime) -> blurred background -> the effects, the green
      tint and the Matrix rain -> I420 -> v4l2loopback

All the effects of the Python filter (src/fx, one struct per Python class, with the
same constants, timing and drawing), plus the ones added since, which only this filter
has (src/fx/pulp.rs: the chapter title card 34, the pulp
magazine cover mode 32; src/fx/bush.rs: backing into the bushes, mode 35;
src/fx/clock.rs: a split-flap clock on the wall, mode 36). `matrix-cam menu|fx|clear` and the rofi menu on
`$mod+Shift+m` drive it through files in `$XDG_RUNTIME_DIR` (src/control.rs). The
camera runs only while an app reads the device (v4l2loopback's client usage event +
5 s, black frames at 2 fps meanwhile).

## Run

    optional/matrix-cam/setup.sh    # loopback, models, the `matrix-cam` command, keys, this filter
    matrix-cam on                   # matrix-cam-rs.service
    matrix-cam off

With it off, the rofi menu offers to start it. Options go to `MATRIX_CAM_RS_ARGS="..."`
in `~/.config/matrix-cam/env`, next to what the effects read (`MATRIX_CAM_NAME` and
`MATRIX_CAM_ROLE` for the name tag, `MATRIX_CAM_MEME="TOP|BOTTOM"` for the meme caption,
`MATRIX_CAM_PULP="TITLE|BLURB"` for the pulp cover); the opening titles read
`~/.config/matrix-cam/crawl.txt`, the chapter cards `~/.config/matrix-cam/chapters.txt`
(a `Kapitola třetí|Deploy v pátek` per line, the next one each run). The options:
`--rain` (start with the rain on), `--rain-behind`, `--downpour-every S`, `--blur R`
(0 = start with the blur off), `--mirror` (start mirrored; 🪞 37 in the menu switches it), `--stats` (ms per step every 5 s),
`--ort-spin`, `--threads N`, `-i CAMERA`, `-o LOOPBACK` (`matrix-cam-rs --help`).

Without a camera, for testing: `-i scene.ppm` (a still picture as the camera, paced
at the frame rate), `-o out.y4m` (a video file), `--frames N` and
`--script 30:fireworks,150:holo,300:clear` (menu commands at frame numbers).

## How it is built

- **V4L2 by hand** (`src/v4l2.rs`): the dozen ioctls as `#[repr(C)]` structs with
  size assertions, through `libc`. No `v4l`/bindgen crate, so no clang needed.
- **MJPEG**: `zune-jpeg` (pure Rust, AVX2), 1.7 ms per 720p frame — faster than
  libjpeg-turbo through PIL (5 ms). Webcam MJPEG without Huffman tables works.
- **onnxruntime**: the `ort` crate with `load-dynamic`, loading the
  `libonnxruntime.so` that ships in `python3-onnxruntime`. No onnxruntime-devel,
  no downloaded binaries.
- **Picture ops** (`src/img.rs`): PIL's `reduce()`, its GaussianBlur (three
  extended box blurs, constant time per pixel), bilinear upscale, all on reused
  buffers; the person/background composite upscales both on the fly.
- **The effects' toolkit**: `src/canvas.rs` (`Image<CH>`: the PIL operations the
  effects use, named as in PIL — point, blend, composite, ImageChops, paste, crop,
  resize with PIL's filters, perspective, rotate, ...), `src/draw.rs` (ImageDraw),
  `src/text.rs` (ImageFont through fontconfig and `ab_glyph`, PIL's metrics,
  stroke), `src/face.rs` (UltraFace and the smoothed face box).
- **Effects** (`src/fx/`): particles (fireworks, the CRISP/CETIN words, mind blown,
  confetti), cards (code vision, stamps, déjà vu, BRB, name tag, shades, caption),
  people (ship computer, clones, secret witness, privacy, winter, hallelujah, VHS),
  world (news ticker, live backgrounds via yt-dlp + ffmpeg, on fire), space
  (hyperspace, opening titles, hologram), and the ones added after the port: pulp
  (chapter card, pulp cover: halftone screens at three angles, plates out
  of register, paper, wear), bush (a hedge drawn leaf by leaf, its front leaves
  closing over you in the order of their distance from your face) and clock (split
  flaps folding in two halves, rolling in to the time when switched on). `src/pipeline.rs` calls them in the Python main()'s order, the Rust-only
  ones where they fit in it. Déjà vu keeps its 1.5 s as I420 (~62 MB at 720p).
- **Rain** (`src/rain.rs`): a 1:1 port of the Python state machine; the glyph atlas
  is rendered with `ab_glyph` from the same Noto Sans Mono CJK font (Medium).
- Two threads like the Python filter: camera + decode + mask + blur + face, then
  effects + rain + I420 + write. `target-cpu=native` (`.cargo/config.toml`).
- Tests: `cargo test --release` (toolkit); the effects' render tests are
  `#[ignore]`d and need a test scene (`src/testkit.rs`).

## Measured (2026-11-30, Ryzen AI 9 HX PRO 370, 1280x720 @ 30 fps)

One app reading the device (ffmpeg), CPU over 30 s after warm-up, summed over the
process tree (the Python filter has two ffmpeg children); memory = PSS of the tree.
The Python filter ran with `--face-model /nonexistent` (no face detection) to do
the same work.

| scenario                         | Python        | Rust      |
|----------------------------------|---------------|-----------|
| blur                             | 187-190 %     | 101 %     |
| blur + rain                      | 217 %         | 109 %     |
| blur + rain + downpour every 3 s | 256 %         | 118 %     |
| blur, no ORT spinning            | 111 %         | **36 %**  |
| blur + rain + downpour, no spin  | 178 %         | **53 %**  |
| idle (nobody reading)            | 1.5-2.4 %     | 0.1 %     |
| memory while streaming (PSS)     | ~500-520 MB   | **58 MB** |
| memory idle (PSS)                | 264-375 MB    | 51 MB     |

(Python as deployed, with face detection every third frame: 229 %, and 137 % without
the spinning — the Python filter has it off since, 30 fps all the same.)

What the numbers say:

- **onnxruntime's thread spinning** was the biggest single cost in both: its intra-op
  threads busy-wait after every inference, ~65-75 % of a core at 30 runs a second.
  One session option (`session.intra_op.allow_spinning = 0`) removes it; the Rust
  binary has it off by default (`--ort-spin` turns it back on), and so does the
  Python filter since.
- In the Python filter the two **ffmpeg processes alone** (MJPEG decode + scale +
  flip, then RGB -> YUV) take 60-75 % — more than the whole Rust binary. In Rust
  decoding is 1.7 ms, the I420 conversion 0.7 ms, and there are no pipes.
- Per frame in Rust (`--stats`): decode 2.6 ms, mask 3 ms (incl. inference), blur
  1.7 ms; compose 2.9 ms, rain 0.8 ms (sparse) to 3.9 ms (downpour), I420 0.7 ms.
- Memory: numpy/PIL/onnxruntime in Python, the déjà vu buffer (45 frames,
  ~124 MB) and two ffmpegs, against one 1.3 MB binary with fixed buffers.

Measured before the effects were ported (the plain blur + rain path). Per effect, on
the same 720p scene (ms per frame, Rust vs Python, as the ports measured them): fireworks
2.8 vs 9.7, the CRISP word 3.5 vs 13.5, mind blown 1.5 vs 7.2, code vision 5.5 vs 14.5,
on fire 4.5 vs 12.9, BRB 6.6 vs 9.5, hologram 6.3 vs ~8. The Rust-only ones, whole
effects stage: pulp cover 8.8 (5.3 of it the print), chapter card 3.4,
into the bushes 6 while you move and 1-2 hidden (the hedge is drawn once, ~35 ms, the
first time it is switched on, on a thread of its own), flip clock 2.3 (0.4 of it the
clock, the rest the room it hangs in).
