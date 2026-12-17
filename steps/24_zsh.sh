#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source "$SCRIPT_DIR/lib/logging.sh"
source "$SCRIPT_DIR/lib/utils.sh"

log_info "Step 24: Installing and configuring Zsh with Oh-My-Zsh and plugins"

# -------------------------
# Ensure Zsh is installed
# -------------------------
ensure_package zsh

# -------------------------
# Install Oh-My-Zsh if not already
# -------------------------
ZSH="$HOME/.oh-my-zsh"
CUSTOM="$ZSH/custom"
OMZ_INSTALLER_URL="https://raw.githubusercontent.com/ohmyzsh/ohmyzsh/master/tools/install.sh"

# Marker is oh-my-zsh.sh, not the directory: install_plugin below creates
# $ZSH/custom/plugins, so a failed install used to leave a directory that
# looked "installed" forever.
if [[ -f "$ZSH/oh-my-zsh.sh" ]]; then
  log_debug "Oh-My-Zsh already installed, skipping."
else
  if [[ -d "$ZSH" ]]; then
    broken="$ZSH.broken.$(date +%Y%m%d%H%M%S)"
    log_warn "$ZSH exists without oh-my-zsh.sh (broken install), moving it to $broken"
    mv "$ZSH" "$broken"
  fi

  log_info "Installing Oh-My-Zsh..."
  omz_tmp="$(mktemp -d)"
  trap 'rm -rf "$omz_tmp"' EXIT
  # Download to a file first: `sh -c "$(curl …)"` ran an empty script and
  # "succeeded" when the download failed.
  if ! curl -fsSL "$OMZ_INSTALLER_URL" -o "$omz_tmp/install.sh"; then
    log_error "Failed to download Oh-My-Zsh installer from $OMZ_INSTALLER_URL"
    exit 1
  fi
  sh "$omz_tmp/install.sh" --unattended

  if [[ ! -f "$ZSH/oh-my-zsh.sh" ]]; then
    log_error "Oh-My-Zsh installer finished but $ZSH/oh-my-zsh.sh is missing"
    exit 1
  fi
fi

# -------------------------
# Install required plugins
# -------------------------
install_plugin() {
  local name="$1"
  local url="$2"
  local dir="$CUSTOM/plugins/$name"
  if [[ ! -d "$dir" ]]; then
    log_info "Installing plugin $name"
    git clone --depth=1 "$url" "$dir"
  else
    log_debug "Plugin $name already installed"
  fi
}

install_plugin zsh-syntax-highlighting https://github.com/zsh-users/zsh-syntax-highlighting.git
install_plugin zsh-autosuggestions https://github.com/zsh-users/zsh-autosuggestions.git

# -------------------------
# Install other useful tools
# -------------------------
ensure_package fzf
# kubectl here is a standalone binary in /usr/local/bin that no package owns,
# so ensure_package would run `dnf install kubectl` on every run.
if check_command kubectl; then
  log_debug "kubectl already available ($(command -v kubectl)), skipping"
else
  ensure_package kubectl
fi
ensure_package azure-cli

# -------------------------
# Deploy .zshrc from repo
# -------------------------
ZSHRC="$HOME/.zshrc"
ZSHRC_SRC="$SCRIPT_DIR/config/zsh/zshrc"

if [[ -f "$ZSHRC" ]] && ! cmp -s "$ZSHRC_SRC" "$ZSHRC"; then
  timestamp=$(date +%Y%m%d%H%M%S)
  backup="$ZSHRC.$timestamp.bak"
  log_info "Backing up existing $ZSHRC → $backup"
  cp "$ZSHRC" "$backup"
fi

log_info "Writing new .zshrc from $ZSHRC_SRC"
cp "$ZSHRC_SRC" "$ZSHRC"

# -------------------------
# Deploy .zshenv from repo
# -------------------------
# .zshenv is sourced by every zsh invocation (including non-interactive
# `zsh -c`), unlike .zshrc which only interactive shells read. We use it to
# silence zoxide's doctor false-positive in tool/snapshot shells — see the
# file header for the why.
ensure_file_copy "$SCRIPT_DIR/config/zsh/zshenv" "$HOME/.zshenv"

# -------------------------
# Set Zsh as default shell
# -------------------------
# Login shell from passwd, not $SHELL of the running session (that one stays
# stale until re-login, and is bash when install.sh runs from a bash shell).
CURRENT_SHELL=$(basename "$(getent passwd "$USER" | cut -d: -f7)")
if [[ "$CURRENT_SHELL" != "zsh" ]]; then
  log_info "Changing default shell to Zsh"
  sudo chsh -s "$(command -v zsh)" "$USER"
fi

log_info "Zsh setup complete. Run 'source ~/.zshrc' or restart terminal."
