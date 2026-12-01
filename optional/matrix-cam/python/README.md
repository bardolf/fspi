# matrix-cam.py — the original Python filter (frozen)

The first Matrix Cam filter (PIL, numpy, onnxruntime, two ffmpeg processes). It was
ported effect for effect to Rust (`optional/matrix-cam-rs`), which needs about a third
of the CPU and a ninth of the memory, and is no longer maintained or installed:
`optional/matrix-cam/setup.sh` installs the Rust filter and removes this one from
earlier installs. New effects (the chapter cards, the pulp cover, the hedge, ...)
exist only in Rust.

It is kept as it was last working: `matrix-cam.py` and its unit `matrix-cam.service`
(which ran it from `~/scripts/matrix-cam.py`). It speaks the same control protocol
(PID file, command FIFO, menu file in `$XDG_RUNTIME_DIR`), so `matrix-cam menu|fx|clear`
drive it when it is run by hand with the Matrix Cam service off:

    sudo dnf install python3-numpy python3-pillow python3-onnxruntime
    python3 optional/matrix-cam/python/matrix-cam.py      # --help for the options
