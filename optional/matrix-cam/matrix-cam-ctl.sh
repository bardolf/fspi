#!/usr/bin/env bash
# matrix-cam — ovládání Matrix Cam (optional/matrix-cam), nasazeno jako ~/.local/bin/matrix-cam
#
#   on        start the filter as a user service: grabs the real camera, feeds "Matrix Cam"
#   off       stop it and release the real camera
#   status    is it running, which device, which effects are on, recent log
#   menu      rofi menu of the effects: a digit runs one by its number, Enter
#             repeats the last pick                                 — sway: $mod+Shift+m
#   fx <id>   run one effect by its id or number; without one, list them
#   clear     all effects off at once, clean picture                — sway: $mod+Ctrl+m
#   preview   watch the Matrix Cam output in ffplay
#
# The effects (ids, labels, which are on) come from the running filter, however it was
# started: it publishes them to $XDG_RUNTIME_DIR/matrix-cam.menu and reads effect ids
# from the FIFO $XDG_RUNTIME_DIR/matrix-cam.cmd. A new effect therefore only needs
# adding to MENU in matrix-cam.py.
#
# off is deliberately on no key and not in the menu: one stray press would kill the
# camera in the middle of a call. Filter options (blur radius, --rain-behind, ...) go to
# ~/.config/matrix-cam/env as MATRIX_CAM_ARGS="...", see ~/scripts/matrix-cam.py --help.
set -euo pipefail

UNIT=matrix-cam.service
LABEL="Matrix Cam"
RUN_DIR="${XDG_RUNTIME_DIR:-/run/user/$UID}"
PID_FILE="$RUN_DIR/matrix-cam.pid"
CMD_FIFO="$RUN_DIR/matrix-cam.cmd"
MENU_FILE="$RUN_DIR/matrix-cam.menu"
# The last effect picked in the menu, preselected next time: the menu key + Enter repeats it.
LAST_FILE="${XDG_STATE_HOME:-$HOME/.local/state}/matrix-cam/last"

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

# PID of the running filter, however it was started. A stale file (crash, reboot
# leftovers are cleared with /run anyway) is rejected by checking the cmdline.
filter_pid() {
  local pid
  [[ -r "$PID_FILE" ]] || return 1
  pid=$(<"$PID_FILE")
  [[ "$pid" =~ ^[0-9]+$ ]] || return 1
  [[ "$(tr '\0' ' ' <"/proc/$pid/cmdline" 2>/dev/null)" == *matrix-cam.py* ]] || return 1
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

# MENU_FILE columns (see write_menu in matrix-cam.py):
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
    printf '  %s  %-10s %s %s%s\n' "$key" "$id" "$emoji" "$label" "$state"
  done <"$MENU_FILE"
}

start_from_menu() {
  local idx
  idx=$(printf '▶️  Start Matrix Cam\n' | rofi -dmenu -i -no-custom -format i -p "$LABEL" \
    -mesg "Matrix Cam is off. Starting it takes the real camera — then pick \"$LABEL\" in the app.") || return 0
  [[ "$idx" == 0 ]] || return 0
  if systemctl --user start "$UNIT"; then
    notify "On — pick \"$LABEL\" as the camera in the app"
  else
    notify "Failed to start — journalctl --user -u $UNIT -n 20"
  fi
}

menu() {
  if ! filter_pid >/dev/null; then
    start_from_menu
    return 0
  fi
  need_filter

  local lines=() ids=() rows=() props=() active=() opts=()
  local -A by_key=()
  local last="" line i id key kind on emoji label kw idx status=0 header=false
  [[ -r "$LAST_FILE" ]] && last=$(<"$LAST_FILE")
  [[ "$last" == clear ]] && last=""
  mapfile -t lines <"$MENU_FILE"

  # One rofi row; props are rofi row options (\0key\x1fvalue): the keywords go in as
  # invisible search terms (meta), see MENU in matrix-cam.py.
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
    rows+=("$key   $emoji  $label")
    props+=("meta"$'\x1f'"$kw")
    by_key[$key]=$id
  }
  # Lines of MENU_FILE with the given kinds, alphabetically by label, minus clear and
  # the last pick. C collation: Czech would put "Ch..." after "H".
  pick() {
    awk -F'\t' -v kinds="$1" -v last="$last" \
      'index(" " kinds " ", " " $3 " ") && $1 != "clear" && $1 != last' "$MENU_FILE" |
      LC_ALL=C.UTF-8 sort -f -t $'\t' -k6,6
  }

  # "Clear all" first, the last pick second and preselected (Enter repeats it), the
  # effects alphabetically, then the filters in a section of their own.
  for line in "${lines[@]}"; do
    [[ "${line%%$'\t'*}" == clear ]] && add_row "$line"
  done
  for line in "${lines[@]}"; do
    if [[ -n "$last" && "${line%%$'\t'*}" == "$last" ]]; then
      opts+=(-selected-row "${#ids[@]}")
      add_row "$line"
    fi
  done
  while IFS= read -r line; do
    add_row "$line"
  done < <(pick "once mode action")
  while IFS= read -r line; do
    if ! $header; then
      ids+=("")
      rows+=("── Filters · Clear all leaves them as they are ──")
      props+=("nonselectable"$'\x1f'"true")
      header=true
    fi
    add_row "$line"
  done < <(pick "filter")
  ((${#active[@]})) && opts+=(-a "$(IFS=,; echo "${active[*]}")")

  # Digit keys run an entry by its number straight away: rofi exits with 10..18 for
  # custom keys 1..9 and 19 for custom key 10, bound to 0. Digits then no longer go
  # into the search, which the keywords never need.
  for i in 1 2 3 4 5 6 7 8 9; do
    opts+=(-kb-custom-"$i" "$i")
  done
  opts+=(-kb-custom-10 0)

  idx=$(for i in "${!rows[@]}"; do printf '%s\0%s\n' "${rows[i]}" "${props[i]}"; done |
    rofi -dmenu -i -normalize-match -no-custom -format i -p "$LABEL" \
      -mesg "Number: run it at once · Enter: the selected one · or type to search" "${opts[@]}") || status=$?
  case "$status" in
    0)
      [[ "$idx" =~ ^[0-9]+$ ]] && ((idx < ${#ids[@]})) || return 0
      id=${ids[idx]}
      ;;
    1[0-9])
      id=${by_key[$(((status - 9) % 10))]:-}
      ;;
    *)
      return 0
      ;;
  esac
  [[ -n "$id" ]] || return 0

  if [[ "$id" != clear ]]; then
    mkdir -p "${LAST_FILE%/*}"
    printf '%s\n' "$id" >"$LAST_FILE"
  fi
  send "$id"
}

case "${1:-status}" in
  on)
    if service_running; then
      echo "Matrix Cam is already on ($(loopback_dev || echo '?'))"
    elif pid=$(filter_pid); then
      echo "Matrix Cam is already running by hand (pid $pid) — Ctrl+C it there, or: matrix-cam off"
    elif systemctl --user start "$UNIT"; then
      echo "Matrix Cam on ($(loopback_dev || echo '?')) — pick \"$LABEL\" as the camera in the app"
      echo "  \$mod+Shift+m  effects menu    \$mod+Ctrl+m  clear all"
      echo "  matrix-cam off  release the camera"
    else
      echo "Failed to start — journalctl --user -u $UNIT -n 20" >&2
      exit 1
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
      echo "Matrix Cam: on ($(loopback_dev || echo 'no loopback device!'))"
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
