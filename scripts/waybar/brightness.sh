#!/usr/bin/env bash
# Waybar module: screen brightness, one script for the laptop and the desktop
#
# Usage:
#   brightness.sh          - status JSON for waybar; prints nothing (waybar then
#                            hides the module) when there is nothing to control
#   brightness.sh up|down  - brightness +/- STEP %, then refresh the module
#
# The backend is picked on every call, so one waybar config serves both machines:
#   backlight - a panel in /sys/class/backlight (laptop), via brightnessctl,
#               which goes through logind and needs no root
#   ddc       - no panel: the first external monitor that answers DDC/CI (the
#               desktop's Dell), via ddcutil on its I2C bus. The bus is looked
#               up once per login and cached in XDG_RUNTIME_DIR; a failed read
#               or write drops the cache, so a monitor that stopped answering
#               (KVM switched to the other machine) hides the module and is
#               looked up again on the next tick.
#
# DDC/CI is slow (~0.2 s a command) and two ddcutil runs on one bus spoil each
# other's transfers, so every ddcutil call queues on one lock, and a burst of
# scroll steps does not start one write per step: each step moves a shared
# target, and a single writer sends the target to the monitor until it stops
# moving. For FRESH seconds after a change the module shows the target instead
# of reading the monitor back; a change made with the monitor's own buttons
# shows up on the next interval tick.
#
# Waybar: custom/brightness in config/waybar/config.jsonc, with exec-on-event
# off (the status run waybar starts right after a scroll would race the
# change, see inhibitor.sh); this script refreshes it through WAYBAR_SIGNAL.
# Keys: config/sway/config.d/60-bindings-brightness.conf.
set -euo pipefail

STEP=5          # % per scroll notch / key press
FRESH=5         # s after a change during which the target is shown
WAYBAR_SIGNAL=9 # "signal" of custom/brightness in config/waybar/config.jsonc
HINT="Scroll or Super+F1 / Super+F2 to change"

STATE="${XDG_RUNTIME_DIR:-/tmp}/waybar-brightness-$(id -u)"
mkdir -p "$STATE"

refresh_waybar() { pkill -RTMIN+"$WAYBAR_SIGNAL" -x waybar || true; }

# emit PERCENT CLASS TOOLTIP
emit() {
  jq -nc --arg text "$1" --argjson pct "$1" --arg class "$2" --arg tooltip "$3" \
    '{text: $text, percentage: $pct, class: $class, tooltip: $tooltip}'
}

# ---------------------------------------------------------------- backlight

# "device,class,current,percent,max" of the panel; fails when there is none
backlight_info() { brightnessctl -m -c backlight info 2>/dev/null; }

backlight_status() {
  local dev cur pct max
  IFS=, read -r dev _ cur pct max <<<"$1"
  pct=${pct%\%}
  emit "$pct" backlight "Panel: $pct %  ($dev, $cur/$max)"$'\n'"$HINT"
}

backlight_change() {
  if (($1 > 0)); then
    brightnessctl -q -c backlight set "+$STEP%"
  else
    brightnessctl -q -c backlight -n set "$STEP%-" # -n: stop at 1, not at a dark panel
  fi
  refresh_waybar
}

# ---------------------------------------------------------------------- ddc

ddc() { flock -w 5 "$STATE/ddc.lock" ddcutil "$@"; }

# "bus<TAB>model" of the first monitor answering DDC/CI, cached per login
ddc_display() {
  if [[ ! -s $STATE/display ]]; then
    command -v ddcutil >/dev/null || return 1
    local tmp
    tmp=$(mktemp "$STATE/display.XXXXXX")
    # Valid entries start "Display N"; "Invalid display" ones (no DDC/CI) are skipped.
    { ddc detect --terse 2>/dev/null || true; } | awk '
      /^Display [0-9]/ { ok = 1; next }
      /^[^ \t]/        { ok = 0 }
      ok && /I2C bus:/ { bus = $0; sub(/.*i2c-/, "", bus) }
      ok && /Monitor:/ {
        mon = $0; sub(/^[^:]*:[ \t]*/, "", mon)  # DEL:DELL P2723QE:519SYV3
        n = split(mon, m, ":")
        if (bus ~ /^[0-9]+$/) { print bus "\t" (n >= 2 ? m[2] : mon); exit }
      }' >"$tmp"
    mv -f "$tmp" "$STATE/display"
  fi
  [[ -s $STATE/display ]] && cat "$STATE/display"
}

# "percent max" read from the monitor; a failure forgets the display
ddc_read() {
  local out
  out=$(ddc --bus "$1" --terse getvcp 10 2>/dev/null) || out=
  if [[ $out =~ ^VCP\ 10\ C\ ([0-9]+)\ ([0-9]+) ]] && ((BASH_REMATCH[2] > 0)); then
    echo "$(((BASH_REMATCH[1] * 100 + BASH_REMATCH[2] / 2) / BASH_REMATCH[2])) ${BASH_REMATCH[2]}"
  else
    rm -f "$STATE/display"
    return 1
  fi
}

# the target was set less than FRESH seconds ago
target_fresh() {
  local now mtime
  [[ -s $STATE/target ]] || return 1
  mtime=$(stat -c %Y "$STATE/target" 2>/dev/null) || return 1
  printf -v now '%(%s)T' -1
  ((now - mtime < FRESH))
}

written() { cat "$STATE/written" 2>/dev/null || true; }

ddc_status() {
  local bus=$1 model=$2 pct max
  if target_fresh; then
    read -r pct max <"$STATE/target"
  elif ! read -r pct max < <(ddc_read "$bus"); then
    return 0 # not answering: print nothing, the module hides
  fi
  emit "$pct" ddc "$model: $pct %  (DDC/CI, i2c-$bus)"$'\n'"$HINT"
}

ddc_change() {
  local bus=$1 delta=$2 pct max want

  # Move the target: from the last target while it is fresh, else from the monitor.
  {
    flock 9
    if target_fresh; then
      read -r pct max <"$STATE/target"
    else
      if ! read -r pct max < <(ddc_read "$bus"); then
        refresh_waybar
        return 0
      fi
      rm -f "$STATE/written" # the monitor's own buttons may have changed it
    fi
    want=$((pct + delta))
    want=$((want < 0 ? 0 : want > 100 ? 100 : want))
    echo "$want $max" >"$STATE/target.tmp"
    mv -f "$STATE/target.tmp" "$STATE/target"
  } 9>"$STATE/target.lock"

  # One writer at a time sends the target until it stops moving; a step that
  # comes while the writer is busy only moves the target and leaves. The writer
  # checks again after letting go, so a step that came just then is not lost.
  exec 8>"$STATE/writer.lock"
  while flock -n 8; do
    while read -r want max 2>/dev/null <"$STATE/target" && [[ $want != "$(written)" ]]; do
      if ! ddc --bus "$bus" --noverify setvcp 10 $(((want * max + 50) / 100)) 2>/dev/null; then
        rm -f "$STATE/display" "$STATE/target" "$STATE/written"
        refresh_waybar
        return 0
      fi
      echo "$want" >"$STATE/written"
      refresh_waybar
    done
    flock -u 8
    read -r want _ 2>/dev/null <"$STATE/target" || break
    [[ $want != "$(written)" ]] || break
  done
}

# --------------------------------------------------------------------- main

main() {
  local delta=0 info display bus model
  case "${1:-}" in
    up) delta=$STEP ;;
    down) delta=-$STEP ;;
    "") ;;
    *)
      echo "usage: ${0##*/} [up|down]" >&2
      exit 2
      ;;
  esac

  if info=$(backlight_info); then
    if ((delta)); then backlight_change "$delta"; else backlight_status "$info"; fi
  elif display=$(ddc_display); then
    IFS=$'\t' read -r bus model <<<"$display"
    if ((delta)); then ddc_change "$bus" "$delta"; else ddc_status "$bus" "$model"; fi
  fi
  # neither: print nothing, waybar hides the module
}

main "$@"
