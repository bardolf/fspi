#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source "$SCRIPT_DIR/lib/logging.sh"
source "$SCRIPT_DIR/lib/utils.sh"

# Claude Code přes oficiální nativní instalátor (claude.ai/install.sh). Stáhne
# binárku do ~/.local/share/claude/versions/<verze> a ~/.local/bin/claude na ni
# ukazuje (~/.local/bin je na PATH přes zshrc). Dál se aktualizuje sám, takže
# step jen doinstaluje, když chybí — re-run nic nepřepisuje ani neupgraduje.
#
# Instalátor se nesmí pouštět přes sudo (sám to odmítne), všechno jde do $HOME.
# Stahuje se nejdřív do souboru, ne `curl | bash`, ať se při přerušeném
# stahování nespustí půlka skriptu.

CLAUDE_BIN="$HOME/.local/bin/claude"
INSTALLER_URL="https://claude.ai/install.sh"

log_info "Step 19c: Installing Claude Code (native installer)"

# -x jde přes symlink na cíl, takže rozbitý odkaz (smazaná verze) se reinstaluje.
if [[ -x "$CLAUDE_BIN" ]]; then
  log_debug "Claude Code already installed at $CLAUDE_BIN, skipping"
else
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT

  log_info "Downloading $INSTALLER_URL"
  curl -fsSL "$INSTALLER_URL" -o "$tmp/install.sh"
  bash "$tmp/install.sh"

  if [[ ! -x "$CLAUDE_BIN" ]]; then
    log_error "Installer finished but $CLAUDE_BIN is missing"
    exit 1
  fi
  log_info "Claude Code installed: $("$CLAUDE_BIN" --version)"
fi

# --- Status line ---
# Skript nasazuje step 30 do ~/scripts; tady se jen zapojí do settings.json.
# Soubor nekopírujeme celý — Claude si do něj sám zapisuje (model, theme,
# effort přes /config), takže se mění jen klíč statusLine a zbytek zůstane.
# Odkaz na ~/scripts dřív, než tam skript je, nevadí: řeší se až při běhu.
SETTINGS="$HOME/.claude/settings.json"
# shellcheck disable=SC2088 # tildu rozvine až shell, kterým Claude příkaz pouští
STATUS_CMD="~/scripts/claude-status-line-command.sh"

ensure_command jq
mkdir -p "$(dirname "$SETTINGS")"
[[ -s "$SETTINGS" ]] || echo '{}' >"$SETTINGS"

if ! jq -e . "$SETTINGS" >/dev/null 2>&1; then
  # Rozbitý JSON nepřepisovat — byl by to tichý konec všech ostatních nastavení.
  log_warn "$SETTINGS is not valid JSON, status line not configured"
elif [[ "$(jq -r '.statusLine.command // empty' "$SETTINGS")" == "$STATUS_CMD" ]]; then
  log_debug "Claude status line already configured, skipping"
else
  log_info "Configuring Claude status line → $STATUS_CMD"
  tmp_settings="$(mktemp "$SETTINGS.XXXXXX")"
  jq --arg cmd "$STATUS_CMD" '.statusLine = {type: "command", command: $cmd}' \
    "$SETTINGS" >"$tmp_settings"
  chmod --reference="$SETTINGS" "$tmp_settings"
  mv "$tmp_settings" "$SETTINGS"
fi

# --- Druhý účet: claude-private ---
# Přihlášení drží Claude v $CLAUDE_CONFIG_DIR/.credentials.json (výchozí
# ~/.claude) a čtou ho všechny sessions, takže /login v jedné přepne všechny.
# Alias claude-private (config/zsh/zshrc) pouští Claude s
# CLAUDE_CONFIG_DIR=~/.claude-private: vlastní login, vlastní .claude.json (účet,
# důvěra složek, MCP servery uživatele) a politiky organizace. S ~/.claude se
# symlinkem sdílí jen to, co patří uživateli, ne účtu: nastavení (hooky, status
# line, model), projekty (paměť, přepisy → --resume funguje pod oběma účty),
# historii promptů a checkpointy. Synced skills/pluginy organizace zůstávají
# každému účtu zvlášť.
# Seznam SHARED_ITEMS má kopii v diff-check.sh (sekce 7c).
PRIVATE_DIR="$HOME/.claude-private"
SHARED_ITEMS=(settings.json settings.local.json projects history.jsonl file-history paste-cache)

if [[ -d "$PRIVATE_DIR" ]]; then
  log_debug "$PRIVATE_DIR already exists"
else
  log_info "Creating $PRIVATE_DIR (second Claude account: claude-private)"
  mkdir -m 700 "$PRIVATE_DIR"
fi

for item in "${SHARED_ITEMS[@]}"; do
  target="$HOME/.claude/$item"
  dest="$PRIVATE_DIR/$item"
  if [[ ! -e "$target" ]]; then
    log_debug "$target does not exist yet, not linking"
    continue
  fi
  if [[ -L "$dest" && "$(readlink "$dest")" != "$target" ]]; then
    # ln -sf by do odkazu na složku založil odkaz uvnitř ní, ne místo něj.
    rm "$dest"
  elif [[ -e "$dest" && ! -L "$dest" ]]; then
    # Claude ho založil dřív než step (první spuštění claude-private), nebo
    # odkaz nahradil zápisem přes přejmenování. Prázdnou složku lze nahradit,
    # obsah ne — ten by se ztratil.
    if [[ -d "$dest" ]] && rmdir "$dest" 2>/dev/null; then
      log_info "Replacing empty $dest with a link"
    else
      log_warn "$dest is a real file/folder, not a link to $target — merge it by hand, remove it, re-run"
      continue
    fi
  fi
  ensure_symlink "$target" "$dest"
done

log_info "Step 19c done (login on first run: claude; second account: claude-private)"
