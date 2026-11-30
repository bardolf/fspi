#!/usr/bin/env bash
# Waybar module: System inhibitor (lid-switch + sleep + idle lock)
# Prevents suspend on lid close and sleep triggers, and keeps swayidle from
# auto-locking / blanking the screen.
#
# Usage:
#   inhibitor.sh         - Output current state as JSON for waybar
#   inhibitor.sh toggle  - Toggle inhibitor on/off
#   inhibitor.sh active  - Exit 0 if active, 1 otherwise (used by swayidle)
#
# Uses systemd-inhibit to block handle-lid-switch and sleep. swayidle ignores
# logind idle inhibitors, so the idle part is a guard in the timeout commands
# of config/sway/config.d/90-swayidle.conf that calls `inhibitor.sh active`.
#
# State is the running systemd-inhibit process itself (found by its --who),
# not a PID file, so a stale file or a leaked second instance can't make the
# icon lie. Toggle refreshes the module through WAYBAR_SIGNAL once the
# process is really up or gone; the module has exec-on-event off, because
# waybar would otherwise re-run the status at the same moment as the toggle
# and show the old state until the next interval tick (clicks looked dead,
# and a second click flipped it back).

WHO="waybar-inhibitor"
MATCH="^systemd-inhibit .*--who=$WHO( |$)"
WAYBAR_SIGNAL=8 # "signal" of custom/inhibitor in config/waybar/config.jsonc

# ============================================
# Check if inhibitor is currently active
# ============================================
is_active() {
  pgrep -u "$(id -u)" -f -- "$MATCH" >/dev/null
}

# Wait (max ~1 s) until is_active returns the wanted result (0 = on, 1 = off)
wait_for_state() {
  local want=$1
  for _ in {1..20}; do
    is_active
    [[ $? -eq $want ]] && return 0
    sleep 0.05
  done
  return 1
}

# ============================================
# Start the inhibitor
# ============================================
start_inhibitor() {
  # Own session, so it doesn't share the process group of waybar's on-click
  setsid -f systemd-inhibit \
    --what=handle-lid-switch:sleep \
    --who="$WHO" \
    --why="User activated inhibitor" \
    sleep infinity </dev/null >/dev/null 2>&1
  wait_for_state 0
}

# ============================================
# Stop the inhibitor (every instance, a leaked one too)
# ============================================
stop_inhibitor() {
  pkill -u "$(id -u)" -f -- "$MATCH"
  wait_for_state 1 || pkill -KILL -u "$(id -u)" -f -- "$MATCH"
}

# ============================================
# Toggle inhibitor on/off
# ============================================
toggle() {
  if is_active; then
    stop_inhibitor
  else
    start_inhibitor
  fi
  pkill -RTMIN+"$WAYBAR_SIGNAL" -x waybar
  return 0
}

# ============================================
# Output JSON for waybar
# ============================================
output_json() {
  local text tooltip class

  if is_active; then
    text=$'\xef\x81\xae'   # U+F06E fa-eye
    tooltip=$'Inhibitor active\nLid-switch, sleep and idle lock inhibited\nClick to deactivate'
    class="activated"
  else
    text=$'\xef\x81\xb0'   # U+F070 fa-eye-slash
    tooltip=$'Inhibitor inactive\nClick to activate'
    class="deactivated"
  fi

  jq -nc \
    --arg text "$text" \
    --arg tooltip "$tooltip" \
    --arg class "$class" \
    '{text: $text, tooltip: $tooltip, class: $class}'
}

# ============================================
# Main
# ============================================
case "${1:-}" in
  toggle)
    toggle
    ;;
  active)
    is_active
    ;;
  *)
    output_json
    ;;
esac
