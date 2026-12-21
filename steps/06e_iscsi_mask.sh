#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source "$SCRIPT_DIR/lib/logging.sh"
source "$SCRIPT_DIR/lib/utils.sh"

log_info "Step 06e: Masking iscsi.service (unused, delays the login screen)"

# iscsi-initiator-utils sem táhne udisks2-iscsi. Jeho NetworkManager hook
# (/usr/lib/NetworkManager/dispatcher.d/04-iscsi) při každém "up" rozhraní
# volá `systemctl --no-block reload iscsi.service`. Ten reload job čeká na
# network-online.target (iscsi.service má After=network-online.target)
# a remote-fs.target je seřazený za iscsi.service. Přes
# systemd-user-sessions → plymouth-quit tak čeká i sddm, dokud kabel
# nedostane DHCP: přihlašovací obrazovka naskočí o ~40 s později, přestože
# iscsi.service nikdy neběží (reload neaktivní jednotky jen selže).
#
# Zamaskovaná jednotka reload odmítne hned a žádný job nevznikne. Stroj
# s nakonfigurovanými iSCSI targety (/var/lib/iscsi/nodes není prázdný)
# se nechává být. Vrácení: sudo systemctl unmask iscsi.service

ISCSI_NODES_DIR="/var/lib/iscsi/nodes"

iscsi_state=$(systemctl is-enabled iscsi.service 2>/dev/null || true)

if [[ "$iscsi_state" == "masked" ]]; then
  log_debug "iscsi.service already masked"
elif [[ -d "$ISCSI_NODES_DIR" ]] && [[ -n "$(ls -A "$ISCSI_NODES_DIR" 2>/dev/null)" ]]; then
  log_warn "iSCSI targets configured in $ISCSI_NODES_DIR — leaving iscsi.service alone"
else
  log_info "Masking iscsi.service"
  run_sudo systemctl mask iscsi.service
fi

log_info "Step 06e complete"
