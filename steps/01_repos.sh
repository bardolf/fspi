#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source "$SCRIPT_DIR/lib/logging.sh"
source "$SCRIPT_DIR/lib/utils.sh"

log_info "Adding essential repositories (RPM Fusion, Flathub, Vivaldi, Google Chrome, git-secret, Terra)"

# --- RPM Fusion ---
FREE_URL="https://download1.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm"
NONFREE_URL="https://download1.rpmfusion.org/nonfree/fedora/rpmfusion-nonfree-release-$(rpm -E %fedora).noarch.rpm"

if ! dnf repolist --enabled | grep -q rpmfusion-free; then
  log_info "Adding RPM Fusion Free"
  sudo dnf install -y "$FREE_URL"
else
  log_debug "RPM Fusion Free already enabled"
fi

if ! dnf repolist --enabled | grep -q rpmfusion-nonfree; then
  log_info "Adding RPM Fusion Nonfree"
  sudo dnf install -y "$NONFREE_URL"
else
  log_debug "RPM Fusion Nonfree already enabled"
fi

# --- Flathub ---
if ! flatpak remotes | grep -q flathub; then
  log_info "Adding Flathub remote"
  sudo flatpak remote-add --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
else
  log_debug "Flathub already added"
fi

# --- Vivaldi ---
# The vivaldi-stable RPM drops its own /etc/yum.repos.d/vivaldi-fedora.repo
# with the same [vivaldi] id; once that exists ours is a duplicate.
VIVALDI_REPO="/etc/yum.repos.d/vivaldi.repo"
VIVALDI_PKG_REPO="/etc/yum.repos.d/vivaldi-fedora.repo"
if [[ -f "$VIVALDI_PKG_REPO" ]]; then
  if [[ -f "$VIVALDI_REPO" ]]; then
    log_info "Removing duplicate $VIVALDI_REPO ($VIVALDI_PKG_REPO from the vivaldi package defines the same [vivaldi] repo)"
    run_sudo rm -f "$VIVALDI_REPO"
  else
    log_debug "Vivaldi repository provided by $VIVALDI_PKG_REPO"
  fi
elif [[ ! -f "$VIVALDI_REPO" ]]; then
  log_info "Adding Vivaldi repository"
  sudo tee "$VIVALDI_REPO" >/dev/null <<'EOF'
[vivaldi]
name=Vivaldi browser stable repository
baseurl=https://repo.vivaldi.com/stable/rpm/x86_64
enabled=1
gpgcheck=1
gpgkey=https://repo.vivaldi.com/stable/linux_signing_key.pub
EOF
  sudo dnf makecache -y || sudo dnf5 makecache -y
else
  log_debug "Vivaldi repository already present"
fi

# --- Google Chrome ---
# Claude in Chrome (MCP) umí snímky obrazovky spolehlivě jen v Chrome; ve Vivaldi
# Page.captureScreenshot visí.
CHROME_REPO="/etc/yum.repos.d/google-chrome.repo"
if [[ ! -f "$CHROME_REPO" ]]; then
  log_info "Adding Google Chrome repository"
  sudo tee "$CHROME_REPO" >/dev/null <<'EOF'
[google-chrome]
name=google-chrome
baseurl=https://dl.google.com/linux/chrome/rpm/stable/x86_64
enabled=1
gpgcheck=1
gpgkey=https://dl.google.com/linux/linux_signing_key.pub
EOF
  sudo dnf makecache -y || sudo dnf5 makecache -y
else
  log_debug "Google Chrome repository already present"
fi

# --- git-secret ---
# Stanza inline (as upstream's utils/rpm/git-secret.repo) instead of wget from
# GitHub master: a failed or intercepted download used to leave a broken file
# whose mere existence counted as done. A file without the baseurl is rewritten.
GIT_SECRET_REPO="/etc/yum.repos.d/git-secret-rpm.repo"
GIT_SECRET_BASEURL="https://gitsecret.jfrog.io/artifactory/git-secret-rpm"
if ! grep -qx "baseurl=$GIT_SECRET_BASEURL" "$GIT_SECRET_REPO" 2>/dev/null; then
  log_info "Adding git-secret repository"
  sudo tee "$GIT_SECRET_REPO" >/dev/null <<EOF
[git-secret-rpm]
name=git-secret-rpm
baseurl=$GIT_SECRET_BASEURL
enabled=1
gpgcheck=0
EOF
  sudo dnf makecache -y || sudo dnf5 makecache -y
else
  log_debug "git-secret repository already present"
fi

# --- Terra ---
if ! dnf repolist --enabled | grep -q terra; then
  log_info "Adding Terra repository"
  sudo dnf install -y --nogpgcheck --repofrompath 'terra,https://repos.fyralabs.com/terra$releasever' terra-release
  # terra-release ships the GPG keys but --nogpgcheck skips importing them into
  # dnf's keyring, so the next dnf run fails repo_gpgcheck with "repomd.xml GPG
  # signature verification error: Signing key not found" and prompts to import.
  # A -y makecache confirms the import up front so dnf stays non-interactive.
  log_info "Importing Terra repo signing key"
  sudo dnf -y makecache --repo=terra
else
  log_debug "Terra repository already enabled"
fi

log_info "Repository setup complete."
