#!/usr/bin/env bash
# sway-cheatsheet.sh — tahák méně používaných zkratek, sway: $mod+? ($mod+Shift+slash)
#
# Lists only the bindings that are annotated in the sway config with a comment
# line directly above them:
#
#   # ?: Screen recording: region (press again to stop)
#   $mod+Shift+Print  exec ~/scripts/screen-record.sh region
#
# Works for plain `bindsym ...` lines and for entries inside `bindsym { ... }`
# blocks. Keys that are not bound in our files (Fedora defaults, terminal
# commands) can still get a note by naming the keys in brackets:
#
#   # ?: [$mod+Pause] Passthrough mode
#
# The descriptions live next to the bindings, so the list cannot drift from
# them; to add something to the cheat sheet, annotate its binding.
#
# Enter runs the selected binding (through swaymsg), Esc closes.
set -euo pipefail

CONF_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/sway"

# One line per entry: rofi row (pango markup) <TAB> sway command (empty for notes),
# sorted by description so the "Screenshot: …", "Matrix Cam: …" groups stay together.
mapfile -t entries < <(awk '
  function pretty(k) {
    gsub(/\$mod/, "Mod", k); gsub(/Mod4/, "Super", k); gsub(/Mod1/, "Alt", k)
    sub(/Shift\+slash$/, "?", k); sub(/slash$/, "/", k)
    sub(/comma$/, ",", k); sub(/minus$/, "-", k); sub(/Escape$/, "Esc", k)
    return k
  }
  function esc(s) { gsub(/&/, "\\&amp;", s); gsub(/</, "\\&lt;", s); gsub(/>/, "\\&gt;", s); return s }
  function add(keys, desc, cmd) { n++; K[n] = pretty(keys); D[n] = desc; C[n] = cmd
                                  if (length(K[n]) > w) w = length(K[n]) }

  FNR == 1 { pending = "" }
  /^[ \t]*#[ \t]*\?:/ {
    text = $0; sub(/^[ \t]*#[ \t]*\?:[ \t]*/, "", text)
    if (text ~ /^\[/) {                                  # note with explicit keys
      keys = text; sub(/^\[/, "", keys); sub(/\].*/, "", keys)
      desc = text; sub(/^\[[^]]*\][ \t]*/, "", desc)
      add(keys, desc, "")
    } else pending = text
    next
  }
  pending == "" || /^[ \t]*(#|\}|$)/ || /\{[ \t]*$/ { next }
  {
    line = $0; sub(/^[ \t]+/, "", line); sub(/[ \t]+$/, "", line)
    sub(/^bindsym[ \t]+/, "", line)
    while (line ~ /^--/) sub(/^--[^ \t]+[ \t]+/, "", line)   # --to-code, --locked, ...
    keys = line; sub(/[ \t].*/, "", keys)
    cmd = line; sub(/^[^ \t]+[ \t]*/, "", cmd)
    add(keys, pending, cmd)
    pending = ""
  }
  END {
    for (i = 1; i <= n; i++)
      printf "%s\t<span font_family=\"monospace\">%-*s</span>   %s\t%s\n",
             D[i], w, esc(K[i]), esc(D[i]), C[i]
  }
' "$CONF_DIR/config" "$CONF_DIR"/config.d/*.conf | sort -f -t $'\t' -k1,1 | cut -f2-)

((${#entries[@]})) || { notify-send "Cheat sheet" "No '# ?:' annotations found in $CONF_DIR"; exit 0; }

rows=() cmds=()
for e in "${entries[@]}"; do
  rows+=("${e%%$'\t'*}")
  cmds+=("${e#*$'\t'}")
done

# Bigger than the stock rofi look: wider, larger font, and tall enough to show
# every entry without scrolling (capped, in case the list ever grows a lot).
lines=${#rows[@]}
((lines > 30)) && lines=30
theme="window { width: 60%; } listview { lines: $lines; } * { font: \"mono 15\"; }"

index=$(printf '%s\n' "${rows[@]}" | rofi -dmenu -i -markup-rows \
  -theme-str "$theme" \
  -p "Keys" \
  -mesg "Enter: run it — Esc: close" \
  -format i \
  -no-custom) || exit 0

[[ "$index" =~ ^[0-9]+$ ]] || exit 0
((index < ${#cmds[@]})) || exit 0
if [[ -n "${cmds[index]}" ]]; then
  swaymsg -- "${cmds[index]}" >/dev/null
fi
