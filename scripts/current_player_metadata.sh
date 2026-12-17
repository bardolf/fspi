#!/usr/bin/env bash
# ~/bin/now_playing.sh
# chmod +x ~/bin/now_playing.sh

# Získat metadata
ARTIST=$(playerctl metadata artist 2>/dev/null || echo "Unknown Artist")
TITLE=$(playerctl metadata title 2>/dev/null || echo "Unknown Title")
ALBUM=$(playerctl metadata album 2>/dev/null || echo "Unknown Album")
ART_URL=$(playerctl metadata mpris:artUrl 2>/dev/null || echo "")

ICON_PATH=""

# Pokud existuje URL obrázku, stáhnout do /tmp
if [[ -n "$ART_URL" ]]; then
  # pokud je file://, použít přímo
  if [[ "$ART_URL" =~ ^file:// ]]; then
    ICON_PATH="${ART_URL#file://}"
  else
    # stáhnout přes curl do soukromého runtime adresáře; když to selže, bez ikony
    # (jinak by zůstal obal předchozí skladby)
    ICON_PATH="${XDG_RUNTIME_DIR:-/tmp}/now_playing_album.png"
    if ! curl -fsSL --max-time 5 --proto '=https,http' --proto-redir '=https,http' \
        -o "$ICON_PATH" -- "$ART_URL"; then
      rm -f "$ICON_PATH"
      ICON_PATH=""
    fi
  fi
fi

# Zobrazit notifikaci
if [[ -n "$ICON_PATH" && -f "$ICON_PATH" ]]; then
  notify-send "Now Playing" "$ARTIST - $TITLE\n$ALBUM" -i "$ICON_PATH" -t 5000
else
  notify-send "Now Playing" "$ARTIST - $TITLE\n$ALBUM" -t 5000
fi
