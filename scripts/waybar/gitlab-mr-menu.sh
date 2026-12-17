#!/usr/bin/env bash
# gitlab-mr-menu.sh — rofi list of the MRs the waybar GitLab module counts
# (waybar click, $mod+m). Enter opens the chosen MR in the browser; typing
# filters. The last row opens the ni_group MR list sorted by GitLab.
#
# Reads the list gitlab-mr-status.sh leaves behind on every bar refresh (20 s),
# so it comes up instantly. When the bar's last try failed (VPN down, token
# expired) the header says why, with the time of the list shown. GitLab is asked
# here only when nobody has tried for a while (bar not running).
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
MR_DIR="${XDG_RUNTIME_DIR:-/tmp}/waybar-gitlab-mrs"
MENU_FILE="$MR_DIR/menu.tsv"
UNREACHABLE_FILE="$MR_DIR/unreachable" # exists while the last try failed, holds the reason
GROUP_URL="https://devops.cetin/groups/it/ni_group/-/merge_requests?state=opened"
STALE_AFTER=120

# Seconds since GitLab was last asked, whatever the answer.
since_last_try() {
  local newest=0 f t
  for f in "$MENU_FILE" "$UNREACHABLE_FILE"; do
    [[ -f "$f" ]] || continue
    t=$(stat -c %Y "$f")
    if ((t > newest)); then newest=$t; fi
  done
  echo $(($(date +%s) - newest))
}

# The bar retries every 20 s by itself, so a recent failure is not retried here
# (glab gives up on a hung VPN only after ~5 s, every click would wait for it).
if (($(since_last_try) > STALE_AFTER)); then
  timeout 15 "$HERE/gitlab-mr-status.sh" >/dev/null || true
fi

rows=() urls=()
if [[ -f "$MENU_FILE" ]]; then
  while IFS=$'\t' read -r row url; do
    [[ -n "$url" ]] || continue
    rows+=("$row")
    urls+=("$url")
  done <"$MENU_FILE"
fi
n_mrs=${#rows[@]}
rows+=('<span alpha="55%">   all open MRs in ni_group</span>')
urls+=("$GROUP_URL")

mesg="Enter: open in browser — Esc: close"
if [[ -f "$UNREACHABLE_FILE" || ! -f "$MENU_FILE" ]]; then
  reason=$(cat "$UNREACHABLE_FILE" 2>/dev/null || true)
  reason=${reason:-GitLab unreachable (VPN down?)}
  if [[ -f "$MENU_FILE" ]]; then
    mesg="<b>$reason</b> — list from $(date -r "$MENU_FILE" +%H:%M) — $mesg"
  else
    mesg="<b>$reason</b> — $mesg"
  fi
elif ((n_mrs == 0)); then
  mesg="Nothing waiting on you — $mesg"
fi

lines=${#rows[@]}
((lines > 20)) && lines=20
theme="window { width: 70%; } listview { lines: $lines; } * { font: \"mono 14\"; }"

index=$(printf '%s\n' "${rows[@]}" | rofi -dmenu -i -markup-rows \
  -theme-str "$theme" \
  -p "MRs" \
  -mesg "$mesg" \
  -format i \
  -no-custom) || exit 0

[[ "$index" =~ ^[0-9]+$ ]] || exit 0
((index < ${#urls[@]})) || exit 0
xdg-open "${urls[index]}" >/dev/null 2>&1
