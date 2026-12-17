#!/bin/bash

# --- Check for root privileges ---
if [[ "$EUID" -ne 0 ]]; then
  echo "❌ This script must be run as root. Try:"
  echo "   sudo $0"
  exit 1
fi

VPN_SERVER="zamevpn.cetin.cz"
CERT="/home/milan/work/cetin/vpn/nemecm.crt.pem"
KEY="/home/milan/work/cetin/vpn/nemecm.key.pem"
CAFILE="/home/milan/work/cetin/vpn/cacerts/complete-with-defaults.crt"

# Spustíme openconnect s vpn-slice na pozadí
openconnect --protocol=anyconnect $VPN_SERVER \
  --cafile=$CAFILE \
  --certificate=$CERT \
  --sslkey=$KEY \
  --script "vpn-slice \
    -d cetin \
    -d ad.cetin \
    -d privatelink.germanywestcentral.azmk8s.io \
    -d postgres.database.azure.com \
    -d database.windows.net \
    -d privatelink.azurecr.io \
    -d acrniintdevgwc01.azurecr.io \
    -d crninpaksgwc.azurecr.io \
    -d crnipaksgwc.azurecr.io \
    -d privatelink.blob.core.windows.net \
    -d stninppubgwc.blob.core.windows.net \
    -d stnippubgwc.blob.core.windows.net \
    172.16.0.0/12 \
    172.25.41.0/24" &

VPN_PID=$!
echo "Čekám, až se vytvoří tun0..."
while ! ip link show tun0 &>/dev/null; do
  if ! kill -0 "$VPN_PID" 2>/dev/null; then
    wait "$VPN_PID"
    rc=$?
    echo "❌ openconnect exited (status $rc) before tun0 came up" >&2
    exit 1
  fi
  sleep 1
done
echo "tun0 existuje, čekám na inicializaci vpn-slice..."
sleep 3

echo "Nastavujeme DNS..."
# Nastavení firemních DNS a search domén
resolvectl dns tun0 172.29.128.11 172.29.128.10
resolvectl domain tun0 cetin ad.cetin \
  privatelink.germanywestcentral.azmk8s.io \
  postgres.database.azure.com \
  database.windows.net \
  privatelink.azurecr.io \
  acrniintdevgwc01.azurecr.io \
  crninpaksgwc.azurecr.io \
  crnipaksgwc.azurecr.io \
  privatelink.blob.core.windows.net \
  stninppubgwc.blob.core.windows.net \
  stnippubgwc.blob.core.windows.net

echo "VPN připojena a DNS nastavena."

# DNS a domény visí na tun0, takže s odpojením VPN zmizí samy — není co obnovovat.
wait "$VPN_PID"
echo "VPN odpojena."
