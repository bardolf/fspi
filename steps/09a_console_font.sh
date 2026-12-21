#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source "$SCRIPT_DIR/lib/logging.sh"
source "$SCRIPT_DIR/lib/utils.sh"

log_info "Step 09a: Larger font for the text console (TTY)"

# Výchozí font konzole je 8×16 px, na 4K monitoru to dělá 480×135 znaků
# a písmo je skoro nečitelné. Terminus 16×32 (ter-v32b, tučný) je největší
# font, který je k dispozici → 240×67 znaků. Varianta "v" pokrývá všechny
# kódové stránky, takže čeština je v pořádku.
#
# Spravuje se jen řádek FONT= ve /etc/vconsole.conf, KEYMAP a zbytek
# z instalace zůstávají. Font po bootu nastaví systemd-vconsole-setup,
# a to i na každé nově otevřené konzoli (Ctrl+Alt+F3…).

VCONSOLE_CONF="/etc/vconsole.conf"
CONSOLE_FONT="ter-v32b"

ensure_package terminus-fonts-console

if grep -qx "FONT=\"$CONSOLE_FONT\"" "$VCONSOLE_CONF" 2>/dev/null; then
  log_debug "Console font already set to $CONSOLE_FONT in $VCONSOLE_CONF"
else
  if grep -q '^FONT=' "$VCONSOLE_CONF" 2>/dev/null; then
    log_info "Changing console font to $CONSOLE_FONT in $VCONSOLE_CONF"
    run_sudo sed -i "s/^FONT=.*/FONT=\"$CONSOLE_FONT\"/" "$VCONSOLE_CONF"
  else
    log_info "Adding console font $CONSOLE_FONT to $VCONSOLE_CONF"
    echo "FONT=\"$CONSOLE_FONT\"" | run_sudo tee -a "$VCONSOLE_CONF" >/dev/null
  fi
  # Použije font hned na všech textových konzolích (grafické přeskočí)
  log_info "Applying console font to open text consoles"
  run_sudo systemctl restart systemd-vconsole-setup.service \
    || log_warn "Could not apply the console font now; it takes effect after reboot"
fi

log_info "Step 09a complete"
