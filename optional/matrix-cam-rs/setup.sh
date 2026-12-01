#!/usr/bin/env bash
# optional: Matrix Cam in Rust: matrix-cam with all its effects as one binary (a fraction of the CPU), service matrix-cam-rs
# installed: test -x "$HOME/.local/bin/matrix-cam-rs"
set -euo pipefail

STEP_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
PROJECT_ROOT=$(cd "$STEP_DIR/../.." && pwd)
source "$PROJECT_ROOT/lib/logging.sh"
source "$PROJECT_ROOT/lib/utils.sh"

log_info "Optional: Matrix Cam in Rust (matrix-cam-rs, next to the Python filter, same effects menu)"

# Stojí na tom, co nastaví optional/matrix-cam: zařízení v4l2loopback "Matrix Cam"
# a segmentační model. Druhou kopii modelu ani modprobe konfigurace nedělá.
MODEL="$HOME/.local/share/matrix-cam/selfie_segmentation_landscape.onnx"
if [[ ! -f "$MODEL" ]]; then
  log_error "No $MODEL — run optional/matrix-cam/setup.sh first"
  exit 1
fi

# The ship computer, the secret witness and the shades need the face model (also from
# optional/matrix-cam); without it the filter runs and leaves the ship computer out.
FACE_MODEL="$HOME/.local/share/matrix-cam/ultraface-RFB-320.onnx"
[[ -f "$FACE_MODEL" ]] || log_warn "No $FACE_MODEL — re-run optional/matrix-cam/setup.sh for the face effects"

# Live backgrounds (yt-dlp + ffmpeg) and the news ticker (curl) run those programs, which
# optional/matrix-cam/setup.sh installs.
PACKAGES=(
  rust
  cargo
  # libonnxruntime: Rust ho načítá za běhu (ort, load-dynamic) z balíku Pythonu,
  # takže netřeba onnxruntime-devel ani stahovat jinou knihovnu
  python3-onnxruntime
  google-noto-sans-mono-cjk-vf-fonts # the katakana of the rain
)
for pkg in "${PACKAGES[@]}"; do
  ensure_package "$pkg"
done

# --- Build (in the repo, target/ is gitignored) and install the binary ---
# cd, ne --manifest-path: .cargo/config.toml (target-cpu=native) cargo hledá od cwd
log_info "Building matrix-cam-rs (cargo build --release; the first build fetches crates)"
(cd "$STEP_DIR" && cargo build --release --locked --quiet)
BIN="$STEP_DIR/target/release/matrix-cam-rs"
if cmp -s "$BIN" "$HOME/.local/bin/matrix-cam-rs" 2>/dev/null; then
  log_debug "matrix-cam-rs already up to date"
else
  log_info "Installing $HOME/.local/bin/matrix-cam-rs"
  install -D -m 755 "$BIN" "$HOME/.local/bin/matrix-cam-rs"
fi

# --- systemd user unit (on demand, deliberately not enabled; Conflicts= with matrix-cam) ---
ensure_file_copy "$STEP_DIR/files/matrix-cam-rs.service" "$HOME/.config/systemd/user/matrix-cam-rs.service"
systemctl --user daemon-reload

log_info "Matrix Cam in Rust ready:"
log_info "  Start/stop:  matrix-cam on rs | matrix-cam off  (stops matrix-cam.service, and vice versa)"
log_info "  Options:     MATRIX_CAM_RS_ARGS=\"--rain\" in ~/.config/matrix-cam/env (matrix-cam-rs --help)"
log_info "  Logs:        journalctl --user -u matrix-cam-rs"
