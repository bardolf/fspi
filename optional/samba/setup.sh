#!/usr/bin/env bash
# optional: NAS CIFS shares (//192.168.1.11) in /etc/fstab (password from Bitwarden)
# installed: grep -qF '# >>> fspi samba cifs mounts >>>' /etc/fstab
set -euo pipefail

STEP_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
PROJECT_ROOT=$(cd "$STEP_DIR/../.." && pwd)
source "$PROJECT_ROOT/lib/logging.sh"
source "$PROJECT_ROOT/lib/utils.sh"

log_info "Optional: Mount CIFS/Samba shares from //192.168.1.11 via /etc/fstab"

# cifs-utils provides the mount.cifs helper the kernel needs.
ensure_package cifs-utils

# --- Mount points ---
# x-systemd.automount needs the target directories to exist up front.
# Keep this list in sync with files/fstab-cifs.block.
MOUNT_POINTS=(/media/nas /media/disks/disk1 /media/disks/disk2 /media/disks/disk3)
for mp in "${MOUNT_POINTS[@]}"; do
  if [[ -d "$mp" ]]; then
    log_debug "Mount point already exists: $mp"
  else
    log_info "Creating mount point: $mp"
    run_sudo mkdir -p "$mp"
  fi
done

# --- Credential files (passwords NOT in the repo, they live in Bitwarden) ---
# Deploy the templates only when the target is absent so we never clobber a
# filled-in password on a re-run.
CRED_DIR=/etc/cifs-credentials
run_sudo install -d -m 700 -o root -g root "$CRED_DIR"

ensure_cred() {
  local src="$1" dest="$2"
  if run_sudo test -f "$dest"; then
    log_debug "Credentials file already present: $dest"
  else
    log_info "Installing credentials template: $dest"
    run_sudo install -m 600 -o root -g root "$src" "$dest"
  fi
  # Warn (don't fail) while the password is still blank.
  if ! run_sudo grep -Eq '^password=.+' "$dest"; then
    log_warn "Password not set in $dest"
    log_warn "  Paste it from Bitwarden (search \"NAS 192.168.1.11\"), keep file 0600 root-only."
  fi
}

ensure_cred "$STEP_DIR/files/nas.cred.example" "$CRED_DIR/nas.cred"

# --- /etc/fstab managed block ---
# We own a marker-delimited block in /etc/fstab and rewrite only that block,
# leaving the rest of the file untouched. Idempotent: re-running with an
# unchanged block file is a no-op.
FSTAB=/etc/fstab
MARKER_BEGIN="# >>> fspi samba cifs mounts >>>"
MARKER_END="# <<< fspi samba cifs mounts <<<"
BLOCK_SRC="$STEP_DIR/files/fstab-cifs.block"

# One-time backup before we ever touch fstab.
if run_sudo test -f "${FSTAB}.fspi-backup"; then
  log_debug "fstab backup already exists: ${FSTAB}.fspi-backup"
else
  log_info "Backing up $FSTAB -> ${FSTAB}.fspi-backup"
  run_sudo cp -a "$FSTAB" "${FSTAB}.fspi-backup"
fi

# Strip any existing managed block; $() drops trailing blank lines for us.
# A BEGIN without its END (or the other way round) means a hand-edited or
# truncated block: awk would otherwise drop everything after BEGIN, so refuse.
awk_rc=0
base=$(awk -v b="$MARKER_BEGIN" -v e="$MARKER_END" '
  $0==b { if (skip) bad=1; skip=1; next }
  $0==e { if (!skip) bad=1; skip=0; next }
  !skip {print}
  END { if (skip || bad) exit 3 }
' "$FSTAB") || awk_rc=$?
if [[ $awk_rc -ne 0 ]]; then
  log_error "$FSTAB has unbalanced fspi CIFS markers (BEGIN without END, or vice versa)."
  log_error "  Fix the block between '$MARKER_BEGIN' and '$MARKER_END' by hand, then re-run."
  exit 1
fi
block=$(cat "$BLOCK_SRC")
desired=$(printf '%s\n\n%s\n%s\n%s\n' "$base" "$MARKER_BEGIN" "$block" "$MARKER_END")

if [[ "$desired" == "$(cat "$FSTAB")" ]]; then
  log_debug "fstab CIFS block already up-to-date"
else
  log_info "Writing managed CIFS block into $FSTAB"
  # Write a temp file next to fstab (same filesystem), give it fstab's mode,
  # owner and SELinux label, keep the replaced version as .fspi-prev, then
  # rename over fstab — a crash or full disk never leaves a half-written fstab.
  fstab_tmp=$(run_sudo mktemp "${FSTAB}.fspi-new.XXXXXX")
  cleanup_fstab_tmp() {
    if [[ -n "${fstab_tmp:-}" ]]; then
      run_sudo rm -f "$fstab_tmp"
    fi
  }
  trap cleanup_fstab_tmp EXIT
  printf '%s\n' "$desired" | run_sudo tee "$fstab_tmp" >/dev/null
  run_sudo chmod --reference="$FSTAB" "$fstab_tmp"
  run_sudo chown --reference="$FSTAB" "$fstab_tmp"
  if selinuxenabled 2>/dev/null; then
    run_sudo chcon --reference="$FSTAB" "$fstab_tmp"
  fi
  run_sudo cp -a "$FSTAB" "${FSTAB}.fspi-prev"
  run_sudo mv -f "$fstab_tmp" "$FSTAB"
  fstab_tmp=
  trap - EXIT
fi

# --- Activate the automount units now ---
# daemon-reload (and every boot) only *generates* the .automount units from
# fstab; they stay inactive until started, so without this a fresh `ls` on a
# mount point would silently do nothing until the next reboot. Starting an
# already-active automount unit is a harmless no-op, so this is idempotent.
# systemd refuses to start an automount on a path that is already a mount point
# (e.g. mounted by hand), so those are skipped, and a unit that still fails to
# start only warns — the fstab entries are in place either way.
run_sudo systemctl daemon-reload
for mp in "${MOUNT_POINTS[@]}"; do
  unit=$(systemd-escape -p --suffix=automount "$mp")
  if systemctl is-active --quiet "$unit"; then
    log_debug "Automount already active: $unit"
  elif mountpoint -q "$mp"; then
    log_debug "$mp is already mounted, not starting $unit"
  else
    log_info "Activating automount unit: $unit"
    run_sudo systemctl start "$unit" \
      || log_warn "Could not start $unit — check: systemctl status $unit"
  fi
done

log_info "Optional Samba/CIFS mount setup complete"
log_info "  Fill password:   sudoedit $CRED_DIR/nas.cred  (from Bitwarden)"
log_info "  Test a share:    ls /media/nas   (automount mounts it on first access)"
log_info "  Inspect:         findmnt /media/nas ; systemctl list-units 'media-*.automount'"
