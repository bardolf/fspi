# matrix-cam-rs — Matrix Cam in Rust (experiment)

The heavy path of `optional/matrix-cam` rewritten in Rust as one binary, to see
what the Python filter costs and why:

    camera (MJPEG, V4L2 mmap) -> person mask (selfie segmentation, onnxruntime)
      -> blurred background -> green tint + Matrix rain with glow -> I420 -> v4l2loopback

Same model file, same rain (streams, flickers, row sweeps, downpours), the same
"camera only while an app reads the device" logic (v4l2loopback's client usage
event + 5 s, black frames at 2 fps meanwhile). No effects menu: no fireworks,
stamps, ship computer, ...; rain and downpours are command-line flags.

## Run

    ./setup.sh                                  # needs optional/matrix-cam installed first
    systemctl --user start matrix-cam-rs        # stops matrix-cam.service (Conflicts=), and vice versa
    ffplay -f v4l2 /dev/video10                 # look at it
    systemctl --user stop matrix-cam-rs

Options go to `MATRIX_CAM_RS_ARGS="..."` in `~/.config/matrix-cam/env`:
`--rain` (ambient rain on), `--downpour-every S`, `--blur R` (0 = off),
`--no-mirror`, `--stats` (ms per step every 5 s), `--ort-spin`, `--threads N`,
`-i CAMERA`, `-o LOOPBACK` (`matrix-cam-rs --help`).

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
- **Rain** (`src/rain.rs`): a 1:1 port of the Python state machine; the glyph atlas
  is rendered with `ab_glyph` from the same Noto Sans Mono CJK font (Medium).
- Two threads like the Python filter: camera + decode + mask + blur, then
  compose + rain + I420 + write. `target-cpu=native` (`.cargo/config.toml`).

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

Not compared: the effects the Rust version does not have.
