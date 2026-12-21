#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source "$SCRIPT_DIR/lib/logging.sh"
source "$SCRIPT_DIR/lib/utils.sh"

log_info "Step 25: Secret Service (oo7) for the sway session"

# Fedora 45 nahradila gnome-keyring démonem oo7 (system-upgrade gnome-keyring
# odinstaluje). Na GNOME ho nahodí session, pod sway nikdo:
#   - oo7-daemon.service je po instalaci disabled (WantedBy=default.target)
#   - na rozdíl od gnome-keyring nemá D-Bus activation soubor pro
#     org.freedesktop.secrets, takže ho nespustí ani první klient
# Bez něj libsecret nic nenajde a Vivaldi hlásí, že nemá keystore a může
# přijít o data (hesla a cookies jsou šifrované klíčem "Vivaldi Safe Storage"
# z login keyringu).
#
# pam_oo7 v /etc/pam.d/sddm (dodává ho balík sddm) při přihlášení předá heslo
# helperu oo7-daemon-login a ten čeká 120 s, až se démon připojí. Démon pak
# odemkne login keyring a starý ~/.local/share/keyrings/login.keyring
# z gnome-keyring jednorázově zmigruje do ~/.local/share/keyrings/v1/.
#
# Secret portál (Flatpaky) přesměrovává na oo7-portal
# config/xdg-desktop-portal/sway-portals.conf, nasazený krokem 20.

ensure_package oo7-daemon
ensure_package oo7-portal
ensure_package pam_oo7

# Rovnou i start: pam_oo7 zkusí napřed socket běžícího démona
# ($XDG_RUNTIME_DIR/oo7-pam.sock) a helper spouští, jen když chybí. Když user
# manager přežije odhlášení (zpětné přihlášení do UserStopDelaySec), samotný
# enable by démona nespustil a helper by 120 s čekal zbytečně. Spuštěný démon
# je do přihlášení zamčený; starý keyring má jen jako pending migraci.
if systemctl --user is-enabled --quiet oo7-daemon.service; then
  log_debug "oo7-daemon.service already enabled"
else
  log_info "Enabling oo7-daemon.service (log out and back in to unlock the keyring)"
  systemctl --user enable oo7-daemon.service
fi
if systemctl --user is-active --quiet oo7-daemon.service; then
  log_debug "oo7-daemon.service already running"
else
  log_info "Starting oo7-daemon.service"
  systemctl --user start oo7-daemon.service
fi

log_info "Step 25 complete"
