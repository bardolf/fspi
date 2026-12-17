#!/usr/bin/env bash
# Záloha genealogie na NAS (fspi: optional/zaloha-genealogie, nasazuje setup.sh; unit spouští skript přímo z repa)
# (ssh `server`, /media/disk3/zaloha-genealogie):
# stromy nemec + kohakova + kniha-ukazka + knihy (vč. snímků mimo git), workbench (.env, CLAUDE.local.md)
# a dump Gramps Web (databáze + uživatelé). Snímky podle data přes rsync --link-dest
# (nezměněné soubory = hardlink na předchozí zálohu). Drží posledních KEEP záloh.
# Cache archivů (~/.cache/genealogy-workbench) se nezálohuje — dá se stáhnout znovu.
#
# Každé selhání ukončí skript nenulově (systemd ho pak vidí jako failed).
# Snímek se plní do snimky/.partial-STAMP a na snimky/STAMP se přejmenuje až
# po úspěchu, takže rotace i „posledni“ vidí jen dokončené zálohy.
set -euo pipefail

HOST=server
DEST=/media/disk3/zaloha-genealogie
KEEP=10
TREES=/home/milan/projects/genealogy-trees
WB=/home/milan/projects/genealogy-tools
STAGE=$HOME/.cache/zaloha-genealogie
STAMP=$(date +%Y-%m-%d_%H%M)
LOG=$STAGE/zaloha.log

# Jedno SSH spojení pro všechna volání (ssh i rsync). Router banuje IP, která
# přes veřejný forward otevře víc než 4 nová SSH spojení za minutu, a skript
# jich dřív otevíral ~7. BatchMode: z timeru se nikdo na heslo neptá.
CTL_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
SSH_OPTS=(-o BatchMode=yes -o ControlMaster=auto -o "ControlPath=$CTL_DIR/zaloha-genealogie-%C" -o ControlPersist=60)
RSH="ssh ${SSH_OPTS[*]}"   # pro rsync -e; ControlPath neobsahuje mezery
# shellcheck disable=SC2029  # remote commands are built locally on purpose
rssh() { ssh "${SSH_OPTS[@]}" "$HOST" "$@"; }

mkdir -p "$STAGE"
exec > >(tee -a "$LOG") 2>&1
echo "=== $(date '+%F %T') záloha $STAMP"

on_exit() {
  local rc=$?
  ssh "${SSH_OPTS[@]}" -O exit "$HOST" >/dev/null 2>&1 || true
  if [[ $rc -ne 0 ]]; then
    echo "=== $(date '+%F %T') FAILED (exit $rc) — backup $STAMP is incomplete"
  fi
  exit "$rc"
}
trap on_exit EXIT

die() { echo "ERROR: $*" >&2; exit 1; }

# 1) Dump Gramps Web (jen čtení volume; kontejnery běží dál)
# Dumpuje se do gramps.new; předchozí ověřené dumpy v gramps/ se nahradí až
# po ověření nových, takže selhaný dump nikdy nesmaže poslední dobrý.
IMG=$(docker inspect gramps-web-grampsweb-1 --format '{{.Config.Image}}' 2>/dev/null || echo ghcr.io/gramps-project/grampsweb:26.10.1)
NEWDUMP=$STAGE/gramps.new
rm -rf "$NEWDUMP"
mkdir -p "$NEWDUMP"
for v in gramps_db gramps_users gramps_secret; do
  vol="gramps-web_${v}"
  # Bez kontroly by `-v jméno:/data` neexistující volume tiše založil prázdný
  # a tar by „úspěšně“ zabalil nic.
  docker volume inspect "$vol" >/dev/null 2>&1 \
    || die "Docker volume $vol does not exist — is Gramps Web set up on this machine?"
  docker run --rm --entrypoint tar -v "${vol}:/data:ro" -v "$NEWDUMP:/out" "$IMG" \
    czf "/out/${v}.tar.gz" -C /data . \
    || die "dump of $vol failed"
  archive="$NEWDUMP/${v}.tar.gz"
  [[ -s "$archive" ]] || die "dump of $vol is empty: $archive"
  listing=$(tar tzf "$archive") || die "dump of $vol is not a valid tar.gz: $archive"
  entries=$(grep -cv '^\./$' <<<"$listing" || true)
  [[ "$entries" -gt 0 ]] || die "dump of $vol contains no files (empty volume?)"
  echo "dump $v ok ($entries entries)"
done
# .env je tajemství — jen se kopíruje, nikdy nevypisuje.
if [[ -f "$WB/infra/gramps-web/.env" ]]; then
  cp "$WB/infra/gramps-web/.env" "$NEWDUMP/gramps-web.env"
else
  echo "WARNING: $WB/infra/gramps-web/.env not found — Gramps Web secrets are NOT in this backup"
fi
if [[ -f "$WB/infra/gramps-web/docker-compose.yml" ]]; then
  cp "$WB/infra/gramps-web/docker-compose.yml" "$NEWDUMP/"
else
  echo "WARNING: $WB/infra/gramps-web/docker-compose.yml not found — not in this backup"
fi
rm -rf "$STAGE/gramps"
mv "$NEWDUMP" "$STAGE/gramps"

# 2) Nová záloha vedle předchozí (hardlinky na nezměněné soubory)
# DEST musí na NASu už existovat: když disk3 není připojený, mkdir -p by celý
# strom založil na systémovém disku NASu.
if rssh "[ -d '$DEST' ]"; then
  :
else
  rc=$?
  [[ $rc -eq 1 ]] && die "$DEST missing on $HOST — is disk3 mounted?"
  die "ssh to $HOST failed (exit $rc)"
fi
# Úklid rozpracovaných snímků z dřívějších selhaných běhů
rssh "mkdir -p '$DEST/snimky' && rm -rf '$DEST'/snimky/.partial-*"
PREV=$(rssh "[ -L '$DEST/posledni' ] && readlink -f '$DEST/posledni' || true")
# --link-dest musí ukazovat na stejnou podsložku jako cíl (genealogy-trees), jinak se nic nepropojí
LINK=()
if [[ -n "$PREV" ]]; then
  LINK=(--link-dest="$PREV/genealogy-trees")
fi
NEW="$DEST/snimky/.partial-$STAMP"
FINAL="$DEST/snimky/$STAMP"
rssh "mkdir -p '$NEW/genealogy-trees' '$NEW/gramps-web' '$NEW/workbench'"

RS=(rsync -aH -e "$RSH" --info=stats1 --exclude='__pycache__/' --exclude='.venv/' --exclude='node_modules/' "${LINK[@]}")
"${RS[@]}" "$TREES/nemec" "$TREES/kohakova" "$TREES/kniha-ukazka" "$TREES/knihy" "$HOST:$NEW/genealogy-trees/"
rsync -a -e "$RSH" "$STAGE/gramps/" "$HOST:$NEW/gramps-web/"
wb_files=()
for f in "$WB/CLAUDE.local.md" "$WB/genealogy.toml"; do
  if [[ -f "$f" ]]; then
    wb_files+=("$f")
  else
    echo "WARNING: $f not found — not in this backup"
  fi
done
if [[ ${#wb_files[@]} -gt 0 ]]; then
  rsync -a -e "$RSH" "${wb_files[@]}" "$HOST:$NEW/workbench/"
fi

# 3) Dokončit snímek, přepnout „posledni“ a smazat staré zálohy (drží KEEP nejnovějších)
# snimky/*/ nezahrnuje .partial-* (glob bez dotglob tečkové složky vynechá).
rssh "cd '$DEST' && mv -T 'snimky/.partial-$STAMP' 'snimky/$STAMP' && ln -sfn 'snimky/$STAMP' posledni && ls -1d snimky/*/ | sort | head -n -$KEEP | xargs -r rm -rf"
rssh "du -sh '$FINAL' '$DEST' 2>/dev/null; ls -1 '$DEST/snimky'"
echo "=== $(date '+%F %T') hotovo"
