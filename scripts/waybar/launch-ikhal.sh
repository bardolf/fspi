#!/usr/bin/env bash
# khal comes only with optional/calendar-sync; without it the terminal would open and close at once.
if ! command -v ikhal >/dev/null 2>&1; then
  notify-send -a khal "Calendar" "khal not installed — run optional/calendar-sync" 2>/dev/null || true
  exit 0
fi

TERMINAL="${TERMINAL:-$(command -v ghostty || command -v foot || command -v xterm)}"
exec "$TERMINAL" -e ikhal
