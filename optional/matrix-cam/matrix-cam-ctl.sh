#!/usr/bin/env bash
# matrix-cam — ovládání Matrix Cam (optional/matrix-cam), nasazeno jako ~/.local/bin/matrix-cam
#
#   on        start the filter as a user service: grabs the real camera, feeds "Matrix Cam"
#   off       stop it and release the real camera
#   status    is it running, which device, recent log
#   effect    hide/show the rain (camera keeps running)   — sway: $mod+Shift+m
#   burst     downpour of digital rain + green tint        — sway: $mod+Ctrl+m
#   code      a few seconds of "Neo sees the code": the whole picture as code — sway: $mod+Alt+m
#   preview   watch the Matrix Cam output in ffplay
#
# effect/burst/code/off also reach a filter started by hand (~/scripts/matrix-cam.py in a
# terminal): the filter writes its PID to $XDG_RUNTIME_DIR/matrix-cam.pid either way.
#
# on/off is deliberately not on a key: one stray press would kill the camera in
# the middle of a call. Filter options (blur radius, --rain-behind, ...) go to
# ~/.config/matrix-cam/env as MATRIX_CAM_ARGS="...", see ~/scripts/matrix-cam.py --help.
set -euo pipefail

UNIT=matrix-cam.service
LABEL="Matrix Cam"
PID_FILE="${XDG_RUNTIME_DIR:-/run/user/$UID}/matrix-cam.pid"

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

# Does process $1 have a handler for signal $2 (name)? From the SigCgt bitmask in
# /proc. Matters because a filter from an older version that does not know a newer
# signal (RTMIN for `code`) would be killed by it — the camera gone mid-call.
handles_signal() {
  local mask num
  mask=$(awk '/^SigCgt:/ {print $2}' "/proc/$1/status" 2>/dev/null)
  num=$(kill -l "$2" 2>/dev/null)
  [[ -n "$mask" && -n "$num" ]] || return 1
  (( (16#$mask >> (num - 1)) & 1 ))
}

signal_filter() {
  local pid
  if ! pid=$(filter_pid); then
    echo "Matrix Cam is not running — start it with: matrix-cam on" >&2
    exit 1
  fi
  if ! handles_signal "$pid" "$1"; then
    echo "The running filter (pid $pid) is an older version without this — restart it" >&2
    notify-send -a "Matrix Cam" -t 4000 "Matrix Cam" "Restart the filter to get this effect" 2>/dev/null || true
    exit 1
  fi
  kill "-$1" "$pid"
}

case "${1:-status}" in
  on)
    if service_running; then
      echo "Matrix Cam is already on ($(loopback_dev || echo '?'))"
    elif pid=$(filter_pid); then
      echo "Matrix Cam is already running by hand (pid $pid) — Ctrl+C it there, or: matrix-cam off"
    elif systemctl --user start "$UNIT"; then
      echo "Matrix Cam on ($(loopback_dev || echo '?')) — pick \"$LABEL\" as the camera in the app"
      echo "  \$mod+Shift+m  rain on/off    \$mod+Ctrl+m  downpour    \$mod+Alt+m  code vision"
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
      journalctl --user -u "$UNIT" -n 5 --no-pager -o short 2>/dev/null || true
    elif pid=$(filter_pid); then
      echo "Matrix Cam: running by hand, pid $pid ($(loopback_dev || echo 'no loopback device!'))"
    else
      echo "Matrix Cam: off"
    fi
    ;;
  effect)
    signal_filter USR2
    ;;
  burst)
    signal_filter USR1
    ;;
  code)
    signal_filter RTMIN
    ;;
  preview)
    filter_pid >/dev/null || { echo "Matrix Cam is off — run: matrix-cam on" >&2; exit 1; }
    dev=$(loopback_dev) || { echo "No \"$LABEL\" device" >&2; exit 1; }
    exec ffplay -hide_banner -loglevel error -window_title "$LABEL" -f v4l2 "$dev"
    ;;
  *)
    echo "usage: $(basename "$0") on|off|status|effect|burst|code|preview" >&2
    exit 2
    ;;
esac
