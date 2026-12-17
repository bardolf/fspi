#!/bin/bash
# Otevře URL jako samostatné okno webappky (--app) v prohlížeči z rodiny Chromia.
# Odkazy z takového okna otevírá vždy týž prohlížeč, výchozí prohlížeč systému
# se nepoužije. Proto má přednost výchozí prohlížeč (pokud umí --app) a seznam
# níž je jen záloha.
set -euo pipefail

URL="$1"
shift

# Výchozí prohlížeč, ale jen když je z rodiny Chromia (Firefox --app neumí)
default_browser() {
  local desktop
  desktop=$(xdg-settings get default-web-browser 2>/dev/null) || return 0
  case "$desktop" in
    vivaldi*) command -v vivaldi ;;
    google-chrome*) command -v google-chrome ;;
    chromium*) command -v chromium-browser ;;
    brave*) command -v brave-browser ;;
    microsoft-edge*) command -v microsoft-edge ;;
  esac || true
}

BROWSER=$(default_browser)
if [[ -z "$BROWSER" ]]; then
  BROWSER=$(command -v vivaldi || command -v chromium-browser || command -v google-chrome \
    || command -v brave-browser || command -v microsoft-edge || true)
fi

if [[ -z "$BROWSER" ]]; then
  echo "No Chrome-like browser found" >&2
  exit 1
fi

# Spustíme webapp jako samostatné okno
exec "$BROWSER" --new-window --app="$URL" "$@"
