#!/usr/bin/env bash
# gitlab-mr-menu.sh — rofi list of the MRs the waybar GitLab module counts
# (waybar click, $mod+m). Enter opens the chosen MR in the browser; typing
# filters. The last row opens the ni_group MR list sorted by GitLab.
#
# Reads the list gitlab-mr-status.sh leaves behind on every bar refresh (20 s),
# so it comes up instantly; it asks GitLab itself only when that list is
# missing or old (bar not running, VPN was down).
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
MENU_FILE="${XDG_RUNTIME_DIR:-/tmp}/waybar-gitlab-mrs/menu.tsv"
GROUP_URL="https://devops.cetin/groups/it/ni_group/-/merge_requests?state=opened"
STALE_AFTER=120

menu_age() {
  echo $(($(date +%s) - $(stat -c %Y "$MENU_FILE")))
}

if [[ ! -f "$MENU_FILE" ]] || (($(menu_age) > STALE_AFTER)); then
  "$HERE/gitlab-mr-status.sh" >/dev/null || true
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
if [[ ! -f "$MENU_FILE" ]]; then
  mesg="GitLab unreachable — $mesg"
elif (($(menu_age) > STALE_AFTER)); then
  mesg="GitLab unreachable, list is $(($(menu_age) / 60)) min old — $mesg"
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
