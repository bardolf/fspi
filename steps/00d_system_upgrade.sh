#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source "$SCRIPT_DIR/lib/logging.sh"

# Runs after 00b_cetin_certs, so the refresh works behind TLS inspection.
log_info "Step 00d: Upgrading system packages"
sudo dnf upgrade --refresh -y
