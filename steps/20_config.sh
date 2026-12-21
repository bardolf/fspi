#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source "$SCRIPT_DIR/lib/logging.sh"
source "$SCRIPT_DIR/lib/utils.sh"

log_info "Step 20: Installing and managing configuration files"

# -------------------------
# Functions for copying configs
# -------------------------

# Copy a single file with logic: target exists/does not exist, same/different content
config_step_copy() {
  local origin="$1"
  local target="$2"

  # Source file does not exist
  if [[ ! -f "$origin" ]]; then
    log_warn "Source file $origin does not exist, skipping..."
    return
  fi

  # Target file does not exist → just copy
  if [[ ! -f "$target" ]]; then
    log_info "Copying $origin → $target (target did not exist)"
    mkdir -p "$(dirname "$target")"
    cp "$origin" "$target"
    return
  fi

  # Target exists → compare content
  if cmp -s "$origin" "$target"; then
    log_debug "Target $target is up to date, skipping."
    return
  fi

  # Target exists and is different → backup with timestamp and copy
  local timestamp
  timestamp=$(date +%Y%m%d%H%M%S)
  local backup="${target}.${timestamp}"
  log_info "Backing up $target → $backup and copying $origin → $target"
  cp "$target" "$backup"
  cp "$origin" "$target"
}

# Copy multiple files at once (source/target pairs)
config_step_copy_collection() {
  local args=("$@")
  local total=${#args[@]}
  if ((total % 2 != 0)); then
    log_error "config_step_copy_collection requires pairs of source and target paths"
    return 1
  fi

  for ((i = 0; i < total; i += 2)); do
    config_step_copy "${args[i]}" "${args[i + 1]}"
  done
}

# -------------------------
# Call the step for specific configs
# -------------------------

log_info "Installing configuration files (foot, sway, waybar, etc.)"

config_step_copy_collection \
  "$SCRIPT_DIR/config/waybar/config.jsonc" "$HOME/.config/waybar/config.jsonc" \
  "$SCRIPT_DIR/config/waybar/style.css" "$HOME/.config/waybar/style.css" \
  "$SCRIPT_DIR/config/foot/foot.ini" "$HOME/.config/foot/foot.ini" \
  "$SCRIPT_DIR/config/git/gitconfig" "$HOME/.gitconfig" \
  "$SCRIPT_DIR/config/git/ignore" "$HOME/.config/git/ignore" \
  "$SCRIPT_DIR/config/mise/config.toml" "$HOME/.config/mise/config.toml" \
  "$SCRIPT_DIR/config/wezterm/wezterm.lua" "$HOME/.config/wezterm/wezterm.lua" \
  "$SCRIPT_DIR/config/dunst/dunstrc" "$HOME/.config/dunst/dunstrc" \
  "$SCRIPT_DIR/config/nvim/lua/config/options.lua" "$HOME/.config/nvim/lua/config/options.lua" \
  "$SCRIPT_DIR/config/nvim/lua/plugins/disabled.lua" "$HOME/.config/nvim/lua/plugins/disabled.lua" \
  "$SCRIPT_DIR/config/nvim/lua/plugins/blink.lua" "$HOME/.config/nvim/lua/plugins/blink.lua" \
  "$SCRIPT_DIR/config/satty/config.toml" "$HOME/.config/satty/config.toml" \
  "$SCRIPT_DIR/config/sway/config" "$HOME/.config/sway/config" \
  "$SCRIPT_DIR/config/swaylock/effects.conf" "$HOME/.config/swaylock/effects.conf" \
  "$SCRIPT_DIR/config/sway/config.d/10-displays.conf" "$HOME/.config/sway/config.d/10-displays.conf" \
  "$SCRIPT_DIR/config/sway/config.d/50-rules-browser.conf" "$HOME/.config/sway/config.d/50-rules-browser.conf" \
  "$SCRIPT_DIR/config/sway/config.d/50-rules-floating.conf" "$HOME/.config/sway/config.d/50-rules-floating.conf" \
  "$SCRIPT_DIR/config/sway/config.d/50-rules-gaming.conf" "$HOME/.config/sway/config.d/50-rules-gaming.conf" \
  "$SCRIPT_DIR/config/sway/config.d/50-rules-jetbrains.conf" "$HOME/.config/sway/config.d/50-rules-jetbrains.conf" \
  "$SCRIPT_DIR/config/sway/config.d/50-rules-pip.conf" "$HOME/.config/sway/config.d/50-rules-pip.conf" \
  "$SCRIPT_DIR/config/sway/config.d/55-ffm-jetbrains.conf" "$HOME/.config/sway/config.d/55-ffm-jetbrains.conf" \
  "$SCRIPT_DIR/config/sway/config.d/60-bindings-screenshot.conf" "$HOME/.config/sway/config.d/60-bindings-screenshot.conf" \
  "$SCRIPT_DIR/config/sway/config.d/60-bindings-screenrecord.conf" "$HOME/.config/sway/config.d/60-bindings-screenrecord.conf" \
  "$SCRIPT_DIR/config/sway/config.d/60-bindings-mouse.conf" "$HOME/.config/sway/config.d/60-bindings-mouse.conf" \
  "$SCRIPT_DIR/config/sway/config.d/60-bindings-gamescale.conf" "$HOME/.config/sway/config.d/60-bindings-gamescale.conf" \
  "$SCRIPT_DIR/config/sway/config.d/60-bindings-power.conf" "$HOME/.config/sway/config.d/60-bindings-power.conf" \
  "$SCRIPT_DIR/config/sway/config.d/60-bindings-brightness.conf" "$HOME/.config/sway/config.d/60-bindings-brightness.conf" \
  "$SCRIPT_DIR/config/sway/config.d/90-swayidle.conf" "$HOME/.config/sway/config.d/90-swayidle.conf" \
  "$SCRIPT_DIR/config/ghostty/config.ghostty" "$HOME/.config/ghostty/config.ghostty" \
  "$SCRIPT_DIR/config/herdr/config.toml" "$HOME/.config/herdr/config.toml" \
  "$SCRIPT_DIR/config/yazi/yazi.toml" "$HOME/.config/yazi/yazi.toml" \
  "$SCRIPT_DIR/config/yazi/keymap.toml" "$HOME/.config/yazi/keymap.toml" \
  "$SCRIPT_DIR/config/yazi/theme.toml" "$HOME/.config/yazi/theme.toml" \
  "$SCRIPT_DIR/config/yazi/plugins/smart-enter.yazi/main.lua" "$HOME/.config/yazi/plugins/smart-enter.yazi/main.lua" \
  "$SCRIPT_DIR/config/mimeapps.list" "$HOME/.config/mimeapps.list" \
  "$SCRIPT_DIR/config/xdg-desktop-portal/sway-portals.conf" "$HOME/.config/xdg-desktop-portal/sway-portals.conf" \
  "$SCRIPT_DIR/config/ssh/config" "$HOME/.ssh/config" \
  "$SCRIPT_DIR/config/teams-for-linux/config.json" "$HOME/.var/app/com.github.IsmaelMartinez.teams_for_linux/config/teams-for-linux/config.json"
