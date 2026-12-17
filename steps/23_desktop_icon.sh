#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source "$SCRIPT_DIR/lib/logging.sh"
source "$SCRIPT_DIR/lib/utils.sh"

log_info "Step 23: Installing desktop entries and icons"

# -------------------------
# Paths
# -------------------------
DESKTOP_SRC="$SCRIPT_DIR/files/desktop"
ICONS_SRC="$SCRIPT_DIR/files/icons"

DESKTOP_TARGET="$HOME/.local/share/applications"
ICONS_TARGET="$HOME/.local/share/icons"

# -------------------------
# Create target directories if needed
# -------------------------
mkdir -p "$DESKTOP_TARGET"
mkdir -p "$ICONS_TARGET"

# -------------------------
# Copy .desktop files
# -------------------------
# ensure_file_copy copies (and logs) only files that differ.
# Process substitution, not a pipe, so desktop_changed survives the loop.
desktop_changed=false
while IFS= read -r -d '' file; do
  dest="$DESKTOP_TARGET/$(basename "$file")"
  if ! cmp -s "$file" "$dest"; then
    desktop_changed=true
  fi
  ensure_file_copy "$file" "$dest"
done < <(find "$DESKTOP_SRC" -type f -name "*.desktop" -print0)

# -------------------------
# Copy icon files
# -------------------------
while IFS= read -r -d '' file; do
  ensure_file_copy "$file" "$ICONS_TARGET/$(basename "$file")"
done < <(find "$ICONS_SRC" -type f \( -name "*.png" -o -name "*.svg" -o -name "*.xpm" \) -print0)

# -------------------------
# Update desktop database
# -------------------------
if ! $desktop_changed; then
  log_debug "No .desktop file changed, skipping desktop database update"
elif command -v update-desktop-database >/dev/null 2>&1; then
  log_info "Updating desktop database..."
  update-desktop-database "$HOME/.local/share/applications" || true
else
  log_warn "Command update-desktop-database not found; skipping cache update."
fi

log_info "Desktop entries and icons installed successfully."
