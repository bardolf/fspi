#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source "$SCRIPT_DIR/lib/logging.sh"
source "$SCRIPT_DIR/lib/utils.sh"

log_info "Starting full LazyVim setup..."

# --- Preconditions: install required packages ---
# Package names, not commands (neovim -> nvim, fd-find -> fd, ...), so check
# them with rpm via ensure_package instead of command -v.
REQUIRED_PACKAGES=(neovim git nodejs npm ripgrep fd-find unzip curl rust cargo)

for pkg in "${REQUIRED_PACKAGES[@]}"; do
  ensure_package "$pkg"
done

# --- Prepare Neovim config directories ---
NVIM_CONFIG_DIR="$HOME/.config/nvim"

# --- Clone LazyVim starter config ---
STARTER_REPO="https://github.com/LazyVim/starter.git"
if [[ ! -d "$NVIM_CONFIG_DIR" ]]; then
  log_info "Cloning LazyVim starter config..."
  git clone --depth 1 "$STARTER_REPO" "$NVIM_CONFIG_DIR"
else
  if [[ -d "$NVIM_CONFIG_DIR/.git" ]]; then
    log_info "LazyVim starter already cloned, pulling latest changes..."
    git -C "$NVIM_CONFIG_DIR" pull --ff-only || log_warn "Failed to pull latest changes"
  else
    log_warn "$NVIM_CONFIG_DIR already exists and is not a git repo, skipping clone"
  fi
fi

# --- Symlink init.lua if missing ---
if [[ ! -f "$NVIM_CONFIG_DIR/init.lua" ]]; then
  log_info "Setting up init.lua for LazyVim..."
  cp "$NVIM_CONFIG_DIR/init.lua.example" "$NVIM_CONFIG_DIR/init.lua" 2>/dev/null || true
fi

# --- Ensure Node.js tooling is on PATH ---
export PATH="$HOME/.local/bin:$PATH"

# --- Install LazyVim plugins, Treesitter & LSP (headless) ---
log_info "Installing LazyVim plugins, Treesitter parsers, and LSP..."
nvim --headless "+Lazy! sync" "+TSUpdate" "+qa" >/dev/null 2>&1 || log_warn "Some plugin setup steps failed (safe to ignore)"

# --- Optional: install additional Neovim tooling (null-ls, formatter) ---
# ~/.cargo/bin need not be on PATH in the shell running install.sh, so check
# the cargo install location directly too.
if [[ -x "$HOME/.cargo/bin/stylua" ]] || command -v stylua &>/dev/null; then
  log_debug "stylua already installed, skipping"
else
  log_info "Installing stylua for Lua formatting..."
  if cargo install stylua >/dev/null 2>&1; then
    log_info "stylua installed successfully."
  else
    log_warn "Failed to install stylua."
  fi
fi

# --- Setup convenient alias ---
SHELL_RC="$HOME/.bashrc"
if ! grep -q "alias nvim='nvim'" "$SHELL_RC"; then
  log_info "Adding alias 'nvim' to $SHELL_RC"
  echo "alias nvim='nvim'" >>"$SHELL_RC"
fi

log_info "Full LazyVim setup completed successfully!"
