#!/usr/bin/env bash
# matrix-cam — ovládání Matrix Cam (optional/matrix-cam), nasazeno jako ~/.local/bin/matrix-cam
#
#   on        start the filter (matrix-cam-rs.service, optional/matrix-cam-rs) feeding
#             "Matrix Cam"; it uses the real camera (and the CPU) only while an app
#             shows Matrix Cam
#   off       stop it
#   status    is it running, which device, which effects are on, recent log
#   menu      rofi menu of the effects, always in the same order (by number): a number
#             + Enter runs that one                                 — sway: $mod+Shift+m
#   fx <id>   run one effect by its id or number; without one, list them
#   clear     all effects off at once, clean picture                — sway: $mod+Ctrl+m
#   preview   watch the Matrix Cam output in ffplay
#
# The effects (ids, labels, which are on) come from the running filter, however it was
# started (the service, or by hand): it publishes them to $XDG_RUNTIME_DIR/matrix-cam.menu
# and reads effect ids from the FIFO $XDG_RUNTIME_DIR/matrix-cam.cmd. A new effect
# therefore only needs adding to MENU in matrix-cam-rs's src/control.rs. (The frozen
# Python filter, optional/matrix-cam/python/, speaks the same protocol when run by hand.)
#
# off is deliberately on no key and not in the menu: one stray press would kill the
# camera in the middle of a call. Filter options (blur radius, --rain-behind, ...) go to
# ~/.config/matrix-cam/env as MATRIX_CAM_RS_ARGS="...", see matrix-cam-rs --help.
set -euo pipefail

LABEL="Matrix Cam"
RUN_DIR="${XDG_RUNTIME_DIR:-/run/user/$UID}"
PID_FILE="$RUN_DIR/matrix-cam.pid"
CMD_FIFO="$RUN_DIR/matrix-cam.cmd"
MENU_FILE="$RUN_DIR/matrix-cam.menu"
UNIT=matrix-cam-rs.service

# Starts the unit, with a message for a terminal or (from a sway key) a notification.
start_unit() {
  [[ -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/$UNIT" ]] ||
    die "The filter is not installed — run optional/matrix-cam/setup.sh"
  systemctl --user start "$UNIT" || die "Failed to start — journalctl --user -u $UNIT -n 20"
}

notify() {
  notify-send -a "$LABEL" -t 4000 "$LABEL" "$1" 2>/dev/null || true
}

# From a sway key nobody sees stderr, so errors also go out as a notification there.
die() {
  echo "$1" >&2
  [[ -t 2 ]] || notify "$1"
  exit 1
}

loopback_dev() {
  local d
  for d in /sys/class/video4linux/video*; do
    if [[ -r "$d/name" && "$(<"$d/name")" == "$LABEL" ]]; then
      echo "/dev/${d##*/}"
      return 0
    fi
  done
  return 1
}

service_running() {
  systemctl --user is-active --quiet "$UNIT"
}

# PID of the running filter, however it was started (also the frozen Python one, by
# hand). A stale file (crash, reboot leftovers are cleared with /run anyway) is rejected
# by checking the cmdline exactly, as running_pid in matrix-cam-rs's src/control.rs does:
# the program is matrix-cam-rs, or a python whose first non-option argument is
# matrix-cam.py. (A substring match took a reused PID running, say,
# `journalctl -u matrix-cam-rs` for the filter.)
filter_pid() {
  local pid arg prog script=""
  local -a argv=()
  [[ -r "$PID_FILE" ]] || return 1
  pid=$(<"$PID_FILE")
  [[ "$pid" =~ ^[0-9]+$ ]] || return 1
  # 2>/dev/null before the < : a vanished PID must not print the redirect error
  mapfile -d '' -t argv 2>/dev/null <"/proc/$pid/cmdline" || return 1
  ((${#argv[@]})) || return 1
  prog=${argv[0]##*/}
  if [[ "$prog" != matrix-cam-rs ]]; then
    [[ "$prog" == python* ]] || return 1
    for arg in "${argv[@]:1}"; do
      if [[ "$arg" != -* ]]; then
        script=$arg
        break
      fi
    done
    [[ "${script##*/}" == matrix-cam.py ]] || return 1
  fi
  echo "$pid"
}

# Fails with a message unless a filter is running that takes commands.
need_filter() {
  filter_pid >/dev/null || die "Matrix Cam is not running — start it with: matrix-cam on"
  # 7 columns = the menu format this script reads (see MENU_FILE columns below)
  [[ -p "$CMD_FIFO" && -r "$MENU_FILE" && "$(awk -F'\t' '{ print NF; exit }' "$MENU_FILE")" == 7 ]] ||
    die "The running filter is an older version — restart it: matrix-cam off && matrix-cam on"
}

# Sends one effect to the running filter, given by its id or its number.
send() {
  local id
  need_filter
  id=$(awk -F'\t' -v x="$1" '$1 == x || $2 == x { print $1; exit }' "$MENU_FILE")
  [[ -n "$id" ]] || die "Unknown effect: $1 (matrix-cam fx lists them)"
  # Opened read-write, so this never blocks, not even when the filter died a moment ago.
  printf '%s\n' "$id" 1<>"$CMD_FIFO"
}

# MENU_FILE columns (see write_menu in matrix-cam-rs's src/control.rs):
#   1 id   2 key   3 kind   4 on   5 emoji   6 label   7 keywords

# Labels of the modes and filters that are on, comma separated.
modes_on() {
  awk -F'\t' '($3 == "mode" || $3 == "filter") && $4 == 1 { printf "%s%s", sep, $6; sep = ", " }' "$MENU_FILE" 2>/dev/null || true
}

list_fx() {
  need_filter
  local id key kind on emoji label _kw state
  while IFS=$'\t' read -r id key kind on emoji label _kw; do
    state=""
    [[ "$kind" == mode || "$kind" == filter ]] && { [[ "$on" == 1 ]] && state=" (on)" || state=" (off)"; }
    printf '  %2s  %-10s %s %s%s\n' "$key" "$id" "$emoji" "$label" "$state"
  done <"$MENU_FILE"
}

start_from_menu() {
  local idx
  idx=$(printf '%s\n' "▶️  Start Matrix Cam" | rofi -dmenu -i -no-custom -format i -p "$LABEL" \
    -mesg "Matrix Cam is off. Once on, pick \"$LABEL\" in the app; the real camera is used only while one shows it.") || return 0
  [[ "$idx" == 0 ]] || return 0
  start_unit
  notify "On — pick \"$LABEL\" as the camera in the app"
}

menu() {
  if ! filter_pid >/dev/null; then
    start_from_menu
    return 0
  fi
  need_filter

  local ids=() rows=() props=() active=() opts=()
  local -A by_key=()
  local i id key kind on emoji label kw idx out typed

  # One rofi row; props are rofi row options (\0key\x1fvalue): the keywords go in as
  # invisible search terms (meta), see MENU in matrix-cam-rs's src/control.rs.
  add_row() {
    IFS=$'\t' read -r id key kind on emoji label kw <<<"$1"
    if [[ "$kind" == mode || "$kind" == filter ]]; then
      if [[ "$on" == 1 ]]; then
        label+=" — on"
        active+=("${#ids[@]}")
      else
        label+=" — off"
      fi
    fi
    ids+=("$id")
    rows+=("$(printf '%2s' "$key")   $emoji  $label")
    props+=("meta"$'\x1f'"$kw")
    by_key[$key]=$id
  }
  # Lines of MENU_FILE with the given kinds, by number.
  pick() {
    awk -F'\t' -v kinds="$1" 'index(" " kinds " ", " " $3 " ")' "$MENU_FILE" | sort -t $'\t' -k2,2n
  }

  # A section: a title row that cannot be picked, then its entries; nothing when empty.
  section() {
    local title=$1 kinds=$2 header=false line
    while IFS= read -r line; do
      if ! $header && [[ -n "$title" ]]; then
        ids+=("")
        rows+=("── $title ──")
        props+=("nonselectable"$'\x1f'"true")
        header=true
      fi
      add_row "$line"
    done < <(pick "$kinds")
  }

  # Always the same order, so the eye learns where things are, each part by number: the
  # effects (0 "Clear all" first), then everything switched on and off. The filters
  # (the two blurs, the mirror) are the ones Clear all leaves as they are: it must never
  # reveal the room.
  section "" "once action"
  section "On/off · Clear all switches them off, except the blurs and the mirror" "mode filter"
  ((${#active[@]})) && opts+=(-a "$(IFS=,; echo "${active[*]}")")
  # tall enough for the whole menu at once (rofi shows 15 rows by default), at most 30
  opts+=(-l "$((${#rows[@]} < 30 ? ${#rows[@]} : 30))")

  # rofi hands back the selected row and the typed text ("index|text"). Typed text that
  # is exactly a number runs that entry, whichever row is selected: "1" + Enter is 1,
  # although the rows of 10 and 11 match "1" too.
  out=$(for i in "${!rows[@]}"; do printf '%s\0%s\n' "${rows[i]}" "${props[i]}"; done |
    rofi -dmenu -i -normalize-match -no-custom -format 'i|f' -p "$LABEL" \
      -mesg "Number + Enter, or type to search · Enter alone: the selected one" "${opts[@]}") || return 0
  idx=${out%%|*}
  typed=${out#*|}
  if [[ "$typed" =~ ^[0-9]+$ ]]; then
    id=${by_key[$((10#$typed))]:-}
  elif [[ "$idx" =~ ^[0-9]+$ ]] && ((idx < ${#ids[@]})); then
    id=${ids[idx]}
  else
    id=""
  fi
  [[ -n "$id" ]] || return 0
  send "$id"
}

case "${1:-status}" in
  on)
    if service_running; then
      echo "Matrix Cam is already on ($(loopback_dev || echo '?'))"
    elif pid=$(filter_pid); then
      echo "Matrix Cam is already running by hand (pid $pid) — Ctrl+C it there, or: matrix-cam off"
    else
      start_unit
      echo "Matrix Cam on ($(loopback_dev || echo '?')) — pick \"$LABEL\" as the camera in the app"
      echo "  \$mod+Shift+m  effects menu    \$mod+Ctrl+m  clear all"
      echo "  real camera used only while an app shows Matrix Cam;  matrix-cam off  to stop"
    fi
    ;;
  off)
    if service_running; then
      systemctl --user stop "$UNIT"
      echo "Matrix Cam off — real camera released"
    elif pid=$(filter_pid); then
      kill -TERM "$pid"
      echo "Matrix Cam (started by hand, pid $pid) stopped — real camera released"
    else
      echo "Matrix Cam is not running"
    fi
    ;;
  status)
    if service_running; then
      echo "Matrix Cam: on, $UNIT ($(loopback_dev || echo 'no loopback device!'))"
    elif pid=$(filter_pid); then
      echo "Matrix Cam: running by hand, pid $pid ($(loopback_dev || echo 'no loopback device!'))"
    else
      echo "Matrix Cam: off"
      exit 0
    fi
    if [[ -r "$MENU_FILE" ]]; then
      echo "On: $(modes_on | grep . || echo none)"
    else
      echo "Effects menu: not in this filter yet — restart it: matrix-cam off && matrix-cam on"
    fi
    if service_running; then
      journalctl --user -u "$UNIT" -n 5 --no-pager -o short 2>/dev/null || true
    fi
    ;;
  menu)
    menu
    ;;
  fx)
    if [[ -n "${2:-}" ]]; then
      send "$2"
    else
      list_fx
    fi
    ;;
  clear)
    send clear
    ;;
  preview)
    filter_pid >/dev/null || { echo "Matrix Cam is off — run: matrix-cam on" >&2; exit 1; }
    dev=$(loopback_dev) || { echo "No \"$LABEL\" device" >&2; exit 1; }
    exec ffplay -hide_banner -loglevel error -window_title "$LABEL" -f v4l2 "$dev"
    ;;
  *)
    echo "usage: $(basename "$0") on|off|status|menu|fx [<id>|<number>]|clear|preview" >&2
    exit 2
    ;;
esac
