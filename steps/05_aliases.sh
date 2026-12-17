#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source "$SCRIPT_DIR/lib/logging.sh"

log_info "Setting up command aliases"

ALIASES_FILE="$HOME/.aliases"

declare -A ALIASES=(
    ["teams"]="flatpak run com.github.IsmaelMartinez.teams_for_linux"
    ["spotify"]="flatpak run com.spotify.Client"
    ["zapzap"]="flatpak run com.rtosta.zapzap"
    ["whatsapp"]="flatpak run com.rtosta.zapzap"
    ["bitwarden"]="flatpak run com.bitwarden.desktop"
    ["joplin"]="flatpak run net.cozic.joplin_desktop"
)

mkdir -p "$(dirname "$ALIASES_FILE")"

# Ensure file exists
touch "$ALIASES_FILE"

# Remove stale aliases written by earlier versions of this step (no step
# installs these flatpaks; "vivaldi" also shadowed the real RPM binary)
STALE_ALIASES=(
    "alias wezterm='flatpak run org.wezfurlong.wezterm'"
    "alias vivaldi='flatpak run com.vivaldi.Vivaldi'"
)
for line in "${STALE_ALIASES[@]}"; do
    if grep -Fxq "$line" "$ALIASES_FILE"; then
        log_info "Removing stale alias: $line"
        tmp=$(mktemp)
        grep -Fxv "$line" "$ALIASES_FILE" >"$tmp" || true
        cat "$tmp" >"$ALIASES_FILE"
        rm -f "$tmp"
    else
        log_debug "Stale alias not present: $line"
    fi
done

# Add aliases if missing
for name in "${!ALIASES[@]}"; do
    cmd="${ALIASES[$name]}"
    if grep -q "alias $name=" "$ALIASES_FILE" 2>/dev/null; then
        log_debug "Alias already exists: $name"
    else
        log_info "Adding alias: $name -> $cmd"
        echo "alias $name='$cmd'" >> "$ALIASES_FILE"
    fi
done

# Ensure bash sources the aliases file (~/.zshrc is deployed from
# config/zsh/zshrc by step 24, which sources ~/.aliases itself)
rcfile="$HOME/.bashrc"
if [[ -f "$rcfile" ]]; then
    if ! grep -q "source ~/.aliases" "$rcfile"; then
        log_info "Ensuring aliases are sourced from $rcfile"
        echo -e "\n# Load custom aliases\n[ -f ~/.aliases ] && source ~/.aliases" >> "$rcfile"
    else
        log_debug "Aliases already sourced from $rcfile"
    fi
fi

log_info "Alias setup complete. Restart your shell or 'source ~/.aliases' to use them."

