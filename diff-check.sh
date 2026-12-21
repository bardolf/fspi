#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
source "$SCRIPT_DIR/lib/logging.sh"

# -------------------------
# Argument parsing
# -------------------------

DETAIL=false
for arg in "$@"; do
  case "$arg" in
  -d | --detail) DETAIL=true ;;
  -h | --help)
    echo "Usage: $(basename "$0") [-d|--detail] [-h|--help]"
    echo ""
    echo "Compare repo files against deployed system files."
    echo "Under each drifting file, prints the cp command that syncs it (repo → system)."
    echo ""
    echo "Options:"
    echo "  -d, --detail  Show unified diffs for changed files"
    echo "  -h, --help    Show this help message"
    echo ""
    echo "Set DEBUG=1 to also show files that are identical."
    exit 0
    ;;
  *)
    log_error "Unknown option: $arg"
    exit 1
    ;;
  esac
done

# -------------------------
# Colors (extend logging.sh)
# -------------------------

if [[ -t 1 ]]; then
  COLOR_HEADER="\033[1;35m"
else
  COLOR_HEADER=""
fi

# -------------------------
# Counters
# -------------------------

total=0
diff_count=0
missing_count=0
nosource_count=0

# -------------------------
# Core functions
# -------------------------

print_section() {
  local title="$1"
  echo ""
  echo -e "${COLOR_HEADER}--- $title ---${COLOR_RESET}"
}

# Print the ready-to-paste command that syncs system_file from repo_file, right
# under the drift line. Pure cp, mirroring how the install steps deploy it
# (sudo install for the CA anchors, system units and /usr/local/bin, sudo cp
# for anything else outside $HOME).
print_fix() {
  local repo_file="$1" system_file="$2"

  if [[ "$system_file" == /etc/pki/ca-trust/source/anchors/* ]]; then
    echo "            sudo install -m 0644 \"$repo_file\" \"$system_file\" && sudo update-ca-trust"
  elif [[ "$system_file" == /etc/systemd/system/* ]]; then
    echo "            sudo install -m 0644 \"$repo_file\" \"$system_file\" && sudo systemctl daemon-reload"
  elif [[ "$system_file" == /usr/local/bin/* ]]; then
    echo "            sudo install -m 0755 \"$repo_file\" \"$system_file\""
  elif [[ "$system_file" == "$HOME"/* ]]; then
    echo "            cp -f \"$repo_file\" \"$system_file\""
  else
    echo "            sudo cp -f \"$repo_file\" \"$system_file\""
  fi
}

check_file() {
  local repo_file="$1"
  local system_file="$2"
  local optional="${3:-false}"

  # A listed source that is gone from the repo is a stale list entry (renamed
  # or deleted file), not something to skip quietly.
  if [[ ! -f "$repo_file" ]]; then
    ((nosource_count++)) || true
    log_warn "[NO SRC]  $repo_file is listed but missing in the repo (target $system_file)"
    return
  fi

  if [[ ! -f "$system_file" ]]; then
    if $optional; then
      log_debug "[SKIP]    $system_file (optional, not installed)"
      return
    fi
    ((total++)) || true
    ((missing_count++)) || true
    echo -e "  ${COLOR_ERROR}[MISSING]${COLOR_RESET} $system_file"
    print_fix "$repo_file" "$system_file"
    return
  fi

  ((total++)) || true

  if cmp -s "$repo_file" "$system_file"; then
    log_debug "[OK]      $system_file"
    return
  fi

  ((diff_count++)) || true
  echo -e "  ${COLOR_WARN}[DIFF]${COLOR_RESET}    $system_file"
  print_fix "$repo_file" "$system_file"

  if $DETAIL; then
    diff -u --color=auto "$system_file" "$repo_file" || true
    echo ""
  fi
}

# =========================================================
# Section 1: Configs (mirrors steps/20_config.sh)
# =========================================================

print_section "Configs"

CONFIG_PAIRS=(
  "config/waybar/config.jsonc" "$HOME/.config/waybar/config.jsonc"
  "config/waybar/style.css" "$HOME/.config/waybar/style.css"
  "config/foot/foot.ini" "$HOME/.config/foot/foot.ini"
  "config/git/gitconfig" "$HOME/.gitconfig"
  "config/git/ignore" "$HOME/.config/git/ignore"
  "config/mise/config.toml" "$HOME/.config/mise/config.toml"
  "config/wezterm/wezterm.lua" "$HOME/.config/wezterm/wezterm.lua"
  "config/dunst/dunstrc" "$HOME/.config/dunst/dunstrc"
  "config/nvim/lua/config/options.lua" "$HOME/.config/nvim/lua/config/options.lua"
  "config/nvim/lua/plugins/disabled.lua" "$HOME/.config/nvim/lua/plugins/disabled.lua"
  "config/nvim/lua/plugins/blink.lua" "$HOME/.config/nvim/lua/plugins/blink.lua"
  "config/satty/config.toml" "$HOME/.config/satty/config.toml"
  "config/sway/config" "$HOME/.config/sway/config"
  "config/swaylock/effects.conf" "$HOME/.config/swaylock/effects.conf"
  "config/sway/config.d/10-displays.conf" "$HOME/.config/sway/config.d/10-displays.conf"
  "config/sway/config.d/50-rules-browser.conf" "$HOME/.config/sway/config.d/50-rules-browser.conf"
  "config/sway/config.d/50-rules-floating.conf" "$HOME/.config/sway/config.d/50-rules-floating.conf"
  "config/sway/config.d/50-rules-gaming.conf" "$HOME/.config/sway/config.d/50-rules-gaming.conf"
  "config/sway/config.d/50-rules-jetbrains.conf" "$HOME/.config/sway/config.d/50-rules-jetbrains.conf"
  "config/sway/config.d/50-rules-pip.conf" "$HOME/.config/sway/config.d/50-rules-pip.conf"
  "config/sway/config.d/55-ffm-jetbrains.conf" "$HOME/.config/sway/config.d/55-ffm-jetbrains.conf"
  "config/sway/config.d/60-bindings-screenshot.conf" "$HOME/.config/sway/config.d/60-bindings-screenshot.conf"
  "config/sway/config.d/60-bindings-screenrecord.conf" "$HOME/.config/sway/config.d/60-bindings-screenrecord.conf"
  "config/sway/config.d/60-bindings-mouse.conf" "$HOME/.config/sway/config.d/60-bindings-mouse.conf"
  "config/sway/config.d/60-bindings-gamescale.conf" "$HOME/.config/sway/config.d/60-bindings-gamescale.conf"
  "config/sway/config.d/60-bindings-power.conf" "$HOME/.config/sway/config.d/60-bindings-power.conf"
  "config/sway/config.d/60-bindings-brightness.conf" "$HOME/.config/sway/config.d/60-bindings-brightness.conf"
  "config/sway/config.d/90-swayidle.conf" "$HOME/.config/sway/config.d/90-swayidle.conf"
  "config/ghostty/config.ghostty" "$HOME/.config/ghostty/config.ghostty"
  "config/herdr/config.toml" "$HOME/.config/herdr/config.toml"
  "config/yazi/yazi.toml" "$HOME/.config/yazi/yazi.toml"
  "config/yazi/keymap.toml" "$HOME/.config/yazi/keymap.toml"
  "config/yazi/theme.toml" "$HOME/.config/yazi/theme.toml"
  "config/yazi/plugins/smart-enter.yazi/main.lua" "$HOME/.config/yazi/plugins/smart-enter.yazi/main.lua"
  "config/mimeapps.list" "$HOME/.config/mimeapps.list"
  "config/xdg-desktop-portal/sway-portals.conf" "$HOME/.config/xdg-desktop-portal/sway-portals.conf"
  "config/zsh/zshrc" "$HOME/.zshrc"
  "config/zsh/zshenv" "$HOME/.zshenv"
  "config/ssh/config" "$HOME/.ssh/config"
  "config/teams-for-linux/config.json" "$HOME/.var/app/com.github.IsmaelMartinez.teams_for_linux/config/teams-for-linux/config.json"
)

for ((i = 0; i < ${#CONFIG_PAIRS[@]}; i += 2)); do
  check_file "$SCRIPT_DIR/${CONFIG_PAIRS[i]}" "${CONFIG_PAIRS[i + 1]}"
done

# =========================================================
# Section 2: Scripts (mirrors steps/30_scripts.sh)
# =========================================================

print_section "Scripts"

SRC_DIR="$SCRIPT_DIR/scripts"
TARGET_DIR="$HOME/scripts"

# Top-level scripts
for script_file in "$SRC_DIR"/*; do
  [[ -f "$script_file" ]] || continue
  check_file "$script_file" "$TARGET_DIR/$(basename "$script_file")"
done

# Subdirectory scripts (skip _* dirs)
for subdir in "$SRC_DIR"/*/; do
  [[ -d "$subdir" ]] || continue
  subdir_name=$(basename "$subdir")
  [[ "$subdir_name" == _* ]] && continue
  for script_file in "$subdir"*; do
    [[ -f "$script_file" ]] || continue
    check_file "$script_file" "$TARGET_DIR/$subdir_name/$(basename "$script_file")"
  done
done

# =========================================================
# Section 3: Desktop entries & icons (mirrors steps/23_desktop_icon.sh)
# =========================================================

print_section "Desktop entries & icons"

DESKTOP_SRC="$SCRIPT_DIR/files/desktop"
ICONS_SRC="$SCRIPT_DIR/files/icons"
DESKTOP_TARGET="$HOME/.local/share/applications"
ICONS_TARGET="$HOME/.local/share/icons"

for file in "$DESKTOP_SRC"/*.desktop; do
  [[ -f "$file" ]] || continue
  check_file "$file" "$DESKTOP_TARGET/$(basename "$file")"
done

for file in "$ICONS_SRC"/*.png "$ICONS_SRC"/*.svg "$ICONS_SRC"/*.xpm; do
  [[ -f "$file" ]] || continue
  check_file "$file" "$ICONS_TARGET/$(basename "$file")"
done

# =========================================================
# Section 5: Audio card profile guard (mirrors steps/31_audio_guard.sh)
# =========================================================

print_section "Audio card profile guard (systemd)"

check_file "$SCRIPT_DIR/files/systemd/audio-card-profile-guard.service" \
  "$HOME/.config/systemd/user/audio-card-profile-guard.service"

# =========================================================
# Section 6: Teams presence watcher (mirrors steps/32_teams_presence.sh)
# =========================================================

print_section "Teams presence watcher (systemd)"

check_file "$SCRIPT_DIR/files/systemd/teams-presence-watcher.service" \
  "$HOME/.config/systemd/user/teams-presence-watcher.service"

# =========================================================
# Section 7: CETIN CA certs (mirrors steps/00b_cetin_certs.sh)
# =========================================================

print_section "CETIN CA certificates"

CERTS_SRC="$SCRIPT_DIR/files/certs"
ANCHOR_TARGET="/etc/pki/ca-trust/source/anchors"

for cert in "$CERTS_SRC"/*.crt; do
  [[ -f "$cert" ]] || continue
  check_file "$cert" "$ANCHOR_TARGET/$(basename "$cert")"
done

# =========================================================
# Section 7b: Claude Code status line (mirrors steps/19c_claude_code.sh)
# One key inside ~/.claude/settings.json, not a whole file: Claude writes its
# own settings there, so only .statusLine.command is compared.
# =========================================================

print_section "Claude Code status line (settings.json key)"

CLAUDE_SETTINGS="$HOME/.claude/settings.json"
# shellcheck disable=SC2088 # literal string as stored in settings.json
CLAUDE_STATUS_CMD="~/scripts/claude-status-line-command.sh"

((total++)) || true
if [[ ! -f "$CLAUDE_SETTINGS" ]]; then
  ((missing_count++)) || true
  echo -e "  ${COLOR_ERROR}[MISSING]${COLOR_RESET} $CLAUDE_SETTINGS"
  echo "            # managed key — re-run: bash \"$SCRIPT_DIR/steps/19c_claude_code.sh\""
elif [[ "$(jq -r '.statusLine.command // empty' "$CLAUDE_SETTINGS" 2>/dev/null)" == "$CLAUDE_STATUS_CMD" ]]; then
  log_debug "[OK]      $CLAUDE_SETTINGS (.statusLine)"
else
  ((diff_count++)) || true
  echo -e "  ${COLOR_WARN}[DIFF]${COLOR_RESET}    $CLAUDE_SETTINGS (.statusLine)"
  echo "            # managed key — re-run: bash \"$SCRIPT_DIR/steps/19c_claude_code.sh\""
fi

# =========================================================
# Section 7c: claude-private shared links (mirrors steps/19c_claude_code.sh)
# ~/.claude-private shares these with ~/.claude through symlinks. A real file
# in place of a link means the two accounts no longer share it.
# =========================================================

print_section "Claude Code: claude-private shared links"

CLAUDE_PRIVATE_DIR="$HOME/.claude-private"
CLAUDE_SHARED_ITEMS=(settings.json settings.local.json projects history.jsonl file-history paste-cache)

for item in "${CLAUDE_SHARED_ITEMS[@]}"; do
  [[ -e "$HOME/.claude/$item" ]] || continue
  ((total++)) || true
  link="$CLAUDE_PRIVATE_DIR/$item"
  if [[ -L "$link" && "$(readlink "$link")" == "$HOME/.claude/$item" ]]; then
    log_debug "[OK]      $link"
  elif [[ ! -e "$link" && ! -L "$link" ]]; then
    ((missing_count++)) || true
    echo -e "  ${COLOR_ERROR}[MISSING]${COLOR_RESET} $link"
    echo "            # re-run: bash \"$SCRIPT_DIR/steps/19c_claude_code.sh\""
  else
    ((diff_count++)) || true
    echo -e "  ${COLOR_WARN}[DIFF]${COLOR_RESET}    $link (not a link to ~/.claude/$item)"
    echo "            # re-run: bash \"$SCRIPT_DIR/steps/19c_claude_code.sh\""
  fi
done

# =========================================================
# Section 8: Optional - Dropbox sync (mirrors optional/dropbox/setup.sh)
# Skipped silently if the optional component was never installed.
# =========================================================

print_section "Optional: Dropbox sync (rclone + systemd)"

DROPBOX_PAIRS=(
  # rclone.conf intentionally not tracked: it holds the OAuth token,
  # which is per-machine and generated by `rclone config`.
  "optional/dropbox/files/systemd/rclone-dropbox.service" "$HOME/.config/systemd/user/rclone-dropbox.service"
  "optional/dropbox/files/systemd/rclone-dropbox.timer"   "$HOME/.config/systemd/user/rclone-dropbox.timer"
)

for ((i = 0; i < ${#DROPBOX_PAIRS[@]}; i += 2)); do
  check_file "$SCRIPT_DIR/${DROPBOX_PAIRS[i]}" "${DROPBOX_PAIRS[i + 1]}" true
done

# =========================================================
# Section 9: Optional - Samba/CIFS mounts (mirrors optional/samba/setup.sh)
# The fstab block lives between markers inside /etc/fstab, so we extract that
# block and compare it to the repo file. Credentials files are intentionally
# not checked: they hold secrets and the repo only ships empty templates.
# Skipped silently if the optional component was never installed.
# =========================================================

print_section "Optional: Samba/CIFS mounts (/etc/fstab block)"

SAMBA_BLOCK="$SCRIPT_DIR/optional/samba/files/fstab-cifs.block"
SAMBA_BEGIN="# >>> fspi samba cifs mounts >>>"
SAMBA_END="# <<< fspi samba cifs mounts <<<"

if [[ -f "$SAMBA_BLOCK" ]] && grep -qF "$SAMBA_BEGIN" /etc/fstab 2>/dev/null; then
  extracted=$(awk -v b="$SAMBA_BEGIN" -v e="$SAMBA_END" '
    $0==e {skip=1} !skip && started {print} $0==b {started=1}
  ' /etc/fstab)
  ((total++)) || true
  if [[ "$extracted" == "$(cat "$SAMBA_BLOCK")" ]]; then
    log_debug "[OK]      /etc/fstab (managed CIFS block)"
  else
    ((diff_count++)) || true
    echo -e "  ${COLOR_WARN}[DIFF]${COLOR_RESET}    /etc/fstab (managed CIFS block)"
    # Managed block, not a plain file: no cp can reproduce it. Point at the setup step.
    echo "            # managed block — re-run: bash \"$SCRIPT_DIR/optional/samba/setup.sh\""
    if $DETAIL; then
      diff -u --color=auto <(printf '%s\n' "$extracted") "$SAMBA_BLOCK" || true
      echo ""
    fi
  fi
else
  log_debug "[SKIP]    /etc/fstab CIFS block (optional, not installed)"
fi

# =========================================================
# Section 10: Optional - Gaming (mirrors optional/gaming/setup.sh)
# Only the Terra repo override is a tracked file; the rest of that setup is
# package installs. Skipped silently if the optional component was never run.
# =========================================================

print_section "Optional: Gaming (Terra repo override)"

check_file "$SCRIPT_DIR/optional/gaming/files/99-terra-no-falcond.repo" \
  "/etc/dnf/repos.override.d/99-terra-no-falcond.repo" true

# =========================================================
# Section 11: Optional - Genealogy backup (mirrors optional/zaloha-genealogie/setup.sh)
# The script itself runs straight from the repo, so only the units are copies.
# Skipped silently if the optional component was never installed.
# =========================================================

print_section "Optional: Genealogy backup to NAS (systemd)"

GENEALOGIE_PAIRS=(
  "optional/zaloha-genealogie/files/systemd/zaloha-genealogie.service" "$HOME/.config/systemd/user/zaloha-genealogie.service"
  "optional/zaloha-genealogie/files/systemd/zaloha-genealogie.timer"   "$HOME/.config/systemd/user/zaloha-genealogie.timer"
)

for ((i = 0; i < ${#GENEALOGIE_PAIRS[@]}; i += 2)); do
  check_file "$SCRIPT_DIR/${GENEALOGIE_PAIRS[i]}" "${GENEALOGIE_PAIRS[i + 1]}" true
done

# =========================================================
# Section 12: Optional - Fingerprint unlock (mirrors optional/fingerprint/setup.sh)
# /etc/pam.d/swaylock always exists (stock: "auth include login"), so the
# component counts as installed only once that file uses pam_fprintd.
# =========================================================

print_section "Optional: Fingerprint unlock (swaylock PAM)"

if grep -q pam_fprintd /etc/pam.d/swaylock 2>/dev/null; then
  check_file "$SCRIPT_DIR/optional/fingerprint/files/swaylock.pam" /etc/pam.d/swaylock
else
  log_debug "[SKIP]    /etc/pam.d/swaylock (optional fingerprint, not installed)"
fi

# =========================================================
# Section 13: Optional - VMware (mirrors optional/vmware/setup.sh)
# Only the KVM modprobe option is a tracked file; the rest is the VMware
# bundle and kernel modules. Skipped silently if never installed.
# =========================================================

print_section "Optional: VMware (KVM modprobe option)"

check_file "$SCRIPT_DIR/optional/vmware/files/kvm-virt-on-demand.conf" \
  "/etc/modprobe.d/kvm-virt-on-demand.conf" true

# =========================================================
# Section 14: Optional - Matrix Cam (mirrors optional/matrix-cam/setup.sh)
# The models are pinned downloads verified by checksum in setup.sh, and the filter
# binary is built from the repo (cargo), not copied, so neither is checked here.
# Skipped silently if the optional component was never installed.
# =========================================================

print_section "Optional: Matrix Cam (v4l2loopback + filter)"

MATRIXCAM_PAIRS=(
  "optional/matrix-cam/matrix-cam-ctl.sh"                  "$HOME/.local/bin/matrix-cam"
  "optional/matrix-cam-rs/files/matrix-cam-rs.service"     "$HOME/.config/systemd/user/matrix-cam-rs.service"
  "optional/matrix-cam/files/60-bindings-matrix-cam.conf"  "$HOME/.config/sway/config.d/60-bindings-matrix-cam.conf"
  "optional/matrix-cam/files/98-v4l2loopback.conf"         "/etc/modprobe.d/98-v4l2loopback.conf"
)

for ((i = 0; i < ${#MATRIXCAM_PAIRS[@]}; i += 2)); do
  check_file "$SCRIPT_DIR/${MATRIXCAM_PAIRS[i]}" "${MATRIXCAM_PAIRS[i + 1]}" true
done

# =========================================================
# Section 15: Optional - Calendar sync (mirrors optional/calendar-sync/setup.sh)
# OAuth client id/secret and token are secrets (secrets.list), not checked.
# Skipped silently if the optional component was never installed.
# =========================================================

print_section "Optional: Calendar sync (vdirsyncer + khal + systemd)"

CALENDAR_PAIRS=(
  "optional/calendar-sync/files/vdirsyncer/config"           "$HOME/.config/vdirsyncer/config"
  "optional/calendar-sync/files/khal/config"                 "$HOME/.config/khal/config"
  "optional/calendar-sync/files/systemd/vdirsyncer.service"  "$HOME/.config/systemd/user/vdirsyncer.service"
  "optional/calendar-sync/files/systemd/vdirsyncer.timer"    "$HOME/.config/systemd/user/vdirsyncer.timer"
)

for ((i = 0; i < ${#CALENDAR_PAIRS[@]}; i += 2)); do
  check_file "$SCRIPT_DIR/${CALENDAR_PAIRS[i]}" "${CALENDAR_PAIRS[i + 1]}" true
done

# =========================================================
# Section 16: Optional - OneDrive backup (mirrors optional/onedrive/setup.sh)
# rclone.conf (OAuth token) is a secret, not checked. Units missing on disk are
# skipped silently unless the timer is enabled (the setup's "installed" test).
# =========================================================

print_section "Optional: OneDrive backup (rclone + systemd)"

onedrive_opt=true
if systemctl --user is-enabled --quiet rclone-onedrive-backup.timer 2>/dev/null; then
  onedrive_opt=false
fi

ONEDRIVE_PAIRS=(
  "optional/onedrive/files/systemd/rclone-onedrive-backup.service" "$HOME/.config/systemd/user/rclone-onedrive-backup.service"
  "optional/onedrive/files/systemd/rclone-onedrive-backup.timer"   "$HOME/.config/systemd/user/rclone-onedrive-backup.timer"
)

for ((i = 0; i < ${#ONEDRIVE_PAIRS[@]}; i += 2)); do
  check_file "$SCRIPT_DIR/${ONEDRIVE_PAIRS[i]}" "${ONEDRIVE_PAIRS[i + 1]}" "$onedrive_opt"
done

# =========================================================
# Section 17: Optional - Strava cleanup (mirrors optional/strava/setup.sh)
# The script runs straight from the repo and credentials.json is a secret, so
# only the units are copies. Skipped silently unless the timer is enabled.
# =========================================================

print_section "Optional: Strava cleanup (systemd)"

strava_opt=true
if systemctl --user is-enabled --quiet strava-cleanup.timer 2>/dev/null; then
  strava_opt=false
fi

STRAVA_PAIRS=(
  "optional/strava/files/systemd/strava-cleanup.service" "$HOME/.config/systemd/user/strava-cleanup.service"
  "optional/strava/files/systemd/strava-cleanup.timer"   "$HOME/.config/systemd/user/strava-cleanup.timer"
)

for ((i = 0; i < ${#STRAVA_PAIRS[@]}; i += 2)); do
  check_file "$SCRIPT_DIR/${STRAVA_PAIRS[i]}" "${STRAVA_PAIRS[i + 1]}" "$strava_opt"
done

# =========================================================
# Section 18: Optional - Chess relay (mirrors optional/chess-relay/setup.sh)
# Relay scripts in /usr/local/bin and system units in /etc/systemd/system
# (both world-readable, no sudo needed). The firewall rich rules and the Lc0
# build/network are not files from the repo. Skipped silently unless
# stockfish.socket is enabled.
# =========================================================

print_section "Optional: Chess relay (Stockfish + Lc0 over TCP)"

chess_opt=true
if systemctl is-enabled --quiet stockfish.socket 2>/dev/null; then
  chess_opt=false
fi

CHESS_PAIRS=(
  "optional/chess-relay/files/stockfish-relay"    "/usr/local/bin/stockfish-relay"
  "optional/chess-relay/files/lc0-relay"          "/usr/local/bin/lc0-relay"
  "optional/chess-relay/files/stockfish.socket"   "/etc/systemd/system/stockfish.socket"
  "optional/chess-relay/files/stockfish@.service" "/etc/systemd/system/stockfish@.service"
  "optional/chess-relay/files/lc0.socket"         "/etc/systemd/system/lc0.socket"
  "optional/chess-relay/files/lc0@.service"       "/etc/systemd/system/lc0@.service"
)

for ((i = 0; i < ${#CHESS_PAIRS[@]}; i += 2)); do
  check_file "$SCRIPT_DIR/${CHESS_PAIRS[i]}" "${CHESS_PAIRS[i + 1]}" "$chess_opt"
done

# =========================================================
# Summary
# =========================================================

echo ""
echo "═══════════════════════════════════════════"
printf "  Summary: %d checked, %d differ, %d missing\n" "$total" "$diff_count" "$missing_count"
if ((nosource_count > 0)); then
  printf "  %d listed source file(s) missing in the repo (see WARN above)\n" "$nosource_count"
fi
echo "═══════════════════════════════════════════"

if ((diff_count + missing_count + nosource_count > 0)); then
  exit 1
else
  log_info "All deployed files match the repo."
  exit 0
fi
