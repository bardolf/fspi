#!/usr/bin/env bash
# optional: Matrix Cam virtual camera: webcam + digital rain, blur, effects menu (v4l2loopback akmod, Rust filter)
# installed: test -x "$HOME/.local/bin/matrix-cam" && test -x "$HOME/.local/bin/matrix-cam-rs"
set -euo pipefail

STEP_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
PROJECT_ROOT=$(cd "$STEP_DIR/../.." && pwd)
source "$PROJECT_ROOT/lib/logging.sh"
source "$PROJECT_ROOT/lib/utils.sh"

log_info "Optional: Matrix Cam (webcam -> digital rain -> v4l2loopback virtual camera)"

# Filtr je Rust (optional/matrix-cam-rs); původní Python filtr leží zakonzervovaný
# v python/ a neinstaluje se (python/README.md).
LABEL="Matrix Cam"
RS_DIR="$PROJECT_ROOT/optional/matrix-cam-rs"

# --- Packages ---
PACKAGES=(
  # RPM Fusion. akmod, ne kmod: modul se sám přestaví po každém updatu jádra
  # (akmods.service při bootu). Secure Boot je tu vypnutý, podpis se neřeší.
  akmod-v4l2loopback
  # Cesta, ne jméno balíku: stačí jakákoli binárka (MJPEG decode + v4l2 výstup
  # má i Fedorí ffmpeg-free). `ffmpeg` z RPM Fusion koliduje s nainstalovaným
  # ffmpeg-free a dnf bez --allowerasing skončí chybou.
  /usr/bin/ffmpeg
  rust
  cargo
  # Segmentace postavy a detekce obličeje. libonnxruntime z balíku Pythonu filtr
  # načítá za běhu (ort, load-dynamic): netřeba onnxruntime-devel ani stahovat
  # jinou knihovnu. Python sám se nespouští.
  python3-onnxruntime
  # Půlšířková katakana pro znaky deště
  google-noto-sans-mono-cjk-vf-fonts
  # Živá pozadí z YouTube (ISS, Shibuya, Abbey Road): najde adresu HLS přenosu.
  yt-dlp
  # v4l2-ctl --list-devices — ladění, kterou kameru aplikace vidí.
  v4l-utils
  libnotify
)

for pkg in "${PACKAGES[@]}"; do
  ensure_package "$pkg"
done

# --- Trap: akmods -> kernel-devel-matched -> half of the newest kernel ---
# akmods vyžaduje kernel-devel-matched bez verze, takže když běžící jádro není
# nejnovější v repu, dnf přitáhne kernel-core (+ modules-core) toho nejnovějšího
# — ale bez kernel-modules. To se stane výchozím pro boot a nastartuje bez
# amdgpu, zvuku a dalších ovladačů. Doplníme každé takové jádro na celé.
want_extra=false
rpm -q kernel-modules-extra &>/dev/null && want_extra=true
while read -r kver; do
  if rpm -q "kernel-modules-$kver" &>/dev/null; then
    log_debug "Kernel $kver is complete"
    continue
  fi
  log_warn "kernel-core $kver is installed without kernel-modules (pulled in by kernel-devel-matched) — completing it"
  pkgs=("kernel-$kver" "kernel-modules-$kver")
  $want_extra && pkgs+=("kernel-modules-extra-$kver")
  # </dev/null: dnf must not eat the rest of the loop's input (the kernel list)
  run_sudo dnf install -y "${pkgs[@]}" </dev/null
done < <(rpm -q --qf '%{VERSION}-%{RELEASE}.%{ARCH}\n' kernel-core)

# Dracut v posttrans takhle přitaženého kernel-core může selhat a rpm to spolkne
# (return code 0) — stalo se při zstd 1.5.7 vs. libzstd 1.6.0 uprostřed upgradu.
# Bez initramfs Fedora nepřepne výchozí jádro (95-set-boot-entry čeká na platný
# initrd) a s LUKS by z něj ani nenabootovalo. kernel-install add zopakuje celý
# posttrans: dracut, BLS záznam, přepnutí výchozího jádra (UPDATEDEFAULT).
newest_core=$(rpm -q --qf '%{VERSION}-%{RELEASE}.%{ARCH}\n' kernel-core | sort -V | tail -1)
if [[ -e "/boot/initramfs-$newest_core.img" ]]; then
  log_debug "Kernel $newest_core has an initramfs"
else
  log_warn "Kernel $newest_core has no initramfs (dracut failed when it was installed) — re-running kernel-install"
  if ! run_sudo kernel-install add "$newest_core" "/lib/modules/$newest_core/vmlinuz" ||
    [[ ! -e "/boot/initramfs-$newest_core.img" ]]; then
    log_error "Still no /boot/initramfs-$newest_core.img — don't boot $newest_core; see: sudo dracut -f --kver $newest_core"
    exit 1
  fi
fi

# --- Kernel module for the running kernel ---
# Instalace akmodu spouští build na pozadí (posttrans); tady ho uděláme
# synchronně, ať jde modul hned načíst. Když už ho pozadí stihlo, akmods jen
# zahlásí, že je hotovo.
running_kver=$(uname -r)
if modinfo v4l2loopback &>/dev/null; then
  log_debug "v4l2loopback kmod present for $running_kver"
else
  # kernel-devel-matched přitáhne devel jen pro nejnovější jádro v repu. Když
  # běžící jádro nejnovější není (update bez rebootu), doplníme jeho devel — ale
  # jen pokud ho repo ještě má: updates drží jen poslední verzi, starší mizí.
  # Jinak modul postavíme pro nejnovější jádro a je potřeba do něj rebootovat.
  if ! rpm -q "kernel-devel-$running_kver" &>/dev/null; then
    if [[ -n "$(dnf repoquery -q "kernel-devel-$running_kver" 2>/dev/null)" ]]; then
      log_info "Installing kernel-devel-$running_kver (matches the running kernel)"
      run_sudo dnf install -y "kernel-devel-$running_kver"
    else
      newest_kver=$(rpm -q --qf '%{VERSION}-%{RELEASE}.%{ARCH}\n' kernel-devel 2>/dev/null | sort -V | tail -1 || true)
      log_error "kernel-devel-$running_kver is not installed and no longer in the repos"
      if [[ "$newest_kver" == [0-9]* ]]; then
        log_info "Building v4l2loopback kmod for $newest_kver instead (akmods, takes a minute)"
        run_sudo akmods --kernels "$newest_kver" --akmod v4l2loopback || true
        if modinfo -k "$newest_kver" v4l2loopback &>/dev/null; then
          log_error "  v4l2loopback is built for $newest_kver — reboot into it, then re-run this setup"
          default_kernel=$(run_sudo grubby --default-kernel 2>/dev/null || true)
          if [[ "$default_kernel" != "/boot/vmlinuz-$newest_kver" ]]; then
            log_error "  GRUB boots ${default_kernel:-?} by default — pick $newest_kver in the menu, or: sudo grubby --set-default /boot/vmlinuz-$newest_kver"
          fi
        else
          log_error "  Building it for $newest_kver failed too. Build log: /var/cache/akmods/v4l2loopback/"
        fi
      fi
      exit 1
    fi
  fi
  log_info "Building v4l2loopback kmod for $running_kver (akmods, takes a minute)"
  run_sudo akmods --kernels "$running_kver" --akmod v4l2loopback
  if ! modinfo v4l2loopback &>/dev/null; then
    log_error "akmods did not produce v4l2loopback for $running_kver"
    log_error "  Build log: /var/cache/akmods/v4l2loopback/"
    exit 1
  fi
fi

# --- Module options ---
MODPROBE_SRC="$STEP_DIR/files/98-v4l2loopback.conf"
MODPROBE_DEST=/etc/modprobe.d/98-v4l2loopback.conf
options_changed=false

if cmp -s "$MODPROBE_SRC" "$MODPROBE_DEST" 2>/dev/null; then
  log_debug "Module options already up-to-date: $MODPROBE_DEST"
else
  log_info "Installing module options: $MODPROBE_DEST"
  run_sudo install -m 644 -o root -g root "$MODPROBE_SRC" "$MODPROBE_DEST"
  options_changed=true
fi

loopback_dev() {
  local d
  for d in /sys/class/video4linux/video*; do
    if [[ -r "$d/name" && "$(<"$d/name")" == "$LABEL" ]]; then
      echo "/dev/${d##*/}"
      return 0
    fi
  done
  return 1
}

# Načtený modul se starými volbami (vendor default nebo starší verze našeho
# souboru) je potřeba přenačíst — volby se čtou jen při modprobe.
if dev=$(loopback_dev) && ! $options_changed; then
  log_debug "Loopback device present: $dev ($LABEL)"
else
  if [[ -d /sys/module/v4l2loopback ]]; then
    log_info "Reloading v4l2loopback with the new options"
    if ! run_sudo modprobe -r v4l2loopback; then
      log_error "v4l2loopback is in use — stop matrix-cam / close apps using it and re-run"
      exit 1
    fi
  else
    log_info "Loading v4l2loopback"
  fi
  run_sudo modprobe v4l2loopback
  # udev potřebuje chvilku na vytvoření /dev uzlu
  udevadm settle 2>/dev/null || true
  if ! dev=$(loopback_dev); then
    log_error "v4l2loopback loaded but no device labelled '$LABEL' appeared"
    exit 1
  fi
  log_info "Loopback device ready: $dev ($LABEL)"
fi

# --- Models (pinned revision + checksum) ---
# fetch_model <what> <url> <sha256> <dest>: download unless dest already has the checksum
fetch_model() {
  local what=$1 url=$2 sha=$3 dest=$4 tmp
  if [[ -f "$dest" ]] && sha256sum --status -c <<<"$sha  $dest"; then
    log_debug "$what model up-to-date: $dest"
    return 0
  fi
  ensure_command curl
  log_info "Downloading $what model: $dest"
  mkdir -p "$(dirname "$dest")"
  tmp=$(mktemp "$dest.XXXXXX")
  if ! curl -fsSL -o "$tmp" "$url" || ! sha256sum --status -c <<<"$sha  $tmp"; then
    rm -f "$tmp"
    log_error "Model download failed or checksum mismatch: $url"
    exit 1
  fi
  mv -f "$tmp" "$dest"
}

# Background blur: MediaPipe selfie segmentation (landscape 144x256), ONNX build from
# the onnx-community HF repo, Apache-2.0; ~460 kB.
fetch_model segmentation \
  "https://huggingface.co/onnx-community/mediapipe_selfie_segmentation_landscape/resolve/2497d5bec26c626c7b3c4edc6e1fefc21b64f6c3/onnx/model.onnx" \
  7a0adcfdb1715d3b0ff0f61486d8a181c33f4a208343a5abfccbc6540e872d24 \
  "$HOME/.local/share/matrix-cam/selfie_segmentation_landscape.onnx"

# Ship computer: UltraFace RFB-320 face detector from the ONNX model zoo
# (github.com/onnx/models, Git LFS, hence media.githubusercontent.com), MIT; ~1.3 MB.
fetch_model face \
  "https://media.githubusercontent.com/media/onnx/models/4c46cd00fbdb7cd30b6c1c17ab54f2e1f4f7b177/validated/vision/body_analysis/ultraface/models/version-RFB-320.onnx" \
  34cd7e60aeff28744c657de7a3dc64e872d506741de66987f3426f2b79f88017 \
  "$HOME/.local/share/matrix-cam/ultraface-RFB-320.onnx"

# --- The filter: build (in the repo, target/ is gitignored) and install the binary ---
# cd, ne --manifest-path: .cargo/config.toml (target-cpu=native) cargo hledá od cwd
log_info "Building matrix-cam-rs (cargo build --release; the first build fetches crates)"
(cd "$RS_DIR" && cargo build --release --locked --quiet)
BIN="$RS_DIR/target/release/matrix-cam-rs"
mkdir -p "$HOME/.local/bin"
if cmp -s "$BIN" "$HOME/.local/bin/matrix-cam-rs" 2>/dev/null; then
  log_debug "matrix-cam-rs already up to date"
else
  log_info "Installing $HOME/.local/bin/matrix-cam-rs"
  install -D -m 755 "$BIN" "$HOME/.local/bin/matrix-cam-rs"
  # Not restarted from here: it may be in the middle of a call.
  if systemctl --user is-active --quiet matrix-cam-rs.service 2>/dev/null; then
    log_info "  matrix-cam-rs.service is running the old binary — restart it when convenient:"
    log_info "    matrix-cam off && matrix-cam on"
  fi
fi

# --- `matrix-cam` command (~/.local/bin, on PATH) ---
ensure_file_copy "$STEP_DIR/matrix-cam-ctl.sh" "$HOME/.local/bin/matrix-cam"
[[ -x "$HOME/.local/bin/matrix-cam" ]] || chmod +x "$HOME/.local/bin/matrix-cam"

# --- systemd user unit (on demand, deliberately not enabled) ---
ensure_file_copy "$RS_DIR/files/matrix-cam-rs.service" "$HOME/.config/systemd/user/matrix-cam-rs.service"

# --- The Python filter of earlier installs: gone (it is frozen in python/) ---
if systemctl --user is-active --quiet matrix-cam.service 2>/dev/null; then
  log_info "Stopping the old Python filter (matrix-cam.service)"
  systemctl --user stop matrix-cam.service
fi
for f in "$HOME/.config/systemd/user/matrix-cam.service" "$HOME/scripts/matrix-cam.py"; do
  if [[ -e "$f" ]]; then
    log_info "Removing the old Python filter: $f"
    rm -f "$f"
  fi
done
systemctl --user daemon-reload

# --- sway key bindings ---
ensure_file_copy "$STEP_DIR/files/60-bindings-matrix-cam.conf" \
  "$HOME/.config/sway/config.d/60-bindings-matrix-cam.conf"

log_info "Optional Matrix Cam setup complete"
log_info "  Reload sway:   swaymsg reload"
log_info "  Start / stop:  matrix-cam on | matrix-cam off   (then pick \"$LABEL\" in the app)"
log_info "  Keys:          \$mod+Shift+m effects menu, \$mod+Ctrl+m clear all"
log_info "  Tuning:        MATRIX_CAM_RS_ARGS=\"...\" in ~/.config/matrix-cam/env (matrix-cam-rs --help)"
log_info "  Logs:          matrix-cam status / journalctl --user -u matrix-cam-rs.service"
