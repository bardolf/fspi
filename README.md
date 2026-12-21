# fspi — Fedora Sway Post-Install

Idempotent shell scripts that take a fresh Fedora Sway Spin install and bring
it up to the daily-driver state I actually use: repos, packages, dotfiles,
fonts, login-time tweaks, scripts, and a handful of optional add-ons.

The install pipeline itself (`install.sh`, `steps/`, `lib/`) is plain Bash with
no package managers beyond `dnf`/`flatpak`. Some payload is Python (a few
`scripts/` and optional helpers), and one optional component is Rust
(`optional/matrix-cam-rs`, built with `cargo` by `optional/matrix-cam/setup.sh`).
Every step is safe to re-run; check-then-act is the rule throughout
(`lib/utils.sh`).

## Quick start

```bash
./install.sh            # run all steps in order
DEBUG=1 ./install.sh    # same, with verbose "already done, skipping" lines
bash steps/02_packages.sh   # run a single step on its own
```

`install.sh` glob-sorts `steps/*.sh` and runs them sequentially; any step can
also be run directly. Re-running the whole thing is the supported way to
reconcile drift.

## Layout

```
fspi/
├── install.sh          Entry point — runs every steps/*.sh in order
├── optional.sh         Menu of optional/* components (install.sh shows it at the end)
├── diff-check.sh       Compare repo files against deployed system files
├── secrets.list        Inventory of passwords/tokens/keys kept outside the repo
├── secrets.sh          status / pull <host> / scan for the entries in secrets.list
├── lib/
│   ├── logging.sh      log_info, log_warn, log_error, log_debug
│   └── utils.sh        ensure_package, ensure_symlink, ensure_file_copy, …
├── steps/              Numbered scripts (00–32) executed sequentially
├── config/             Dotfiles deployed to ~/.config/ by steps/20_config.sh
├── scripts/            User scripts deployed to ~/scripts/ by steps/30_scripts.sh
├── files/              Static files (desktop entries, icons, systemd units)
├── optional/           Opt-in components (e.g. Dropbox/rclone sync)
├── docs/archive/       Superseded hardware notes (kept for reference)
├── lc0-amd-setup.md    Leela Chess Zero with ROCm on AMD (by hand)
├── chess-relay-setup.md  Stockfish + Lc0 exposed over TCP for remote play
├── fingerprint-swaylock-setup.md   PAM setup for fingerprint unlock on swaylock
├── audio-mic-setup.md  Webcam mic + BT earbuds; the dead-HFP-mic traps
├── luks-tang-setup.md  Network-bound LUKS unlock (clevis + tang on the NAS)
├── vmware-win11-setup.md   Windows 11 + Fusion in VMware Workstation (optional/vmware)
├── fusion-wine-attempt.md  Autodesk Fusion under Wine on Sway — tried, unusable; the traps
└── laptop-suspend-drain.md  ThinkPad battery loss in sleep: measured, options, nothing applied
```

Numbering convention for `steps/`: `00–09` base system, `10–19` tools built or
fetched out of band, `20–29` config deployment, `30+` scripts and finishing
touches.

## What each step group does

- **00–09** — sudoers, CETIN CA certs (before the upgrade, so dnf works behind
  TLS-inspecting corporate networks), env vars, system upgrade, repos (RPM Fusion, Flathub,
  Vivaldi, Google Chrome, git-secret, Terra), package install, SELinux off, flatpaks,
  aliases, sysrq, swap off, earlyoom, sshd, firewall ports, iscsi.service masked,
  timezone, VS Code, fonts, a larger TTY console font (Terminus 16×32).
- **10–19** — LazyVim, gsettings, Docker, vpn-slice, wayfreeze, Satty, yazi,
  swaylock-effects (source build), Claude Code (native installer, self-updating; wires
  `scripts/claude-status-line-command.sh` into `~/.claude/settings.json` →
  `statusLine`; a second account runs as `claude-private` with its own login in
  `~/.claude-private`, settings / projects / history linked to `~/.claude`),
  IntelliJ IDEA Ultimate (JetBrains tar.gz into `~/opt/idea/idea`, installed
  once, then updated by the IDE itself; licence = JetBrains Account login),
  CETIN CA in mise JDKs (`scripts/jdk-cetin-certs.sh`; new JDKs get it from a
  mise `postinstall` hook in `config/mise/config.toml`, since Temurin ships its
  own `cacerts` and ignores the system trust store).
- **20–29** — config files into `~/.config/` (nvim options included), color
  schemes, desktop icons, zsh, the oo7 Secret Service (keyring) for the sway
  session.
- **30+** — user scripts into `~/scripts/`, the audio card profile guard and
  the Teams presence watcher (systemd user units).

## Drift check

```bash
./diff-check.sh           # list configs/scripts that differ from the repo
./diff-check.sh -d        # also show unified diffs
DEBUG=1 ./diff-check.sh   # also list files that already match
```

Useful before committing local tweaks back upstream, or after running
`install.sh` to confirm the deployment matches the tree.

## Secrets (not in the repo)

```bash
./secrets.sh status        # which secrets.list entries this machine has / lacks
./secrets.sh pull desktop  # copy the missing ones from another machine over ssh
./secrets.sh scan          # secret-looking files secrets.list does not mention yet
```

`secrets.list` is the inventory of passwords, tokens and keys that `install.sh`
cannot deploy — path and purpose only, never the content. `copy` entries move
between machines: `pull` never overwrites, a local file that differs is only
reported (placeholder templates seeded by the steps, e.g. optional/calendar-sync's
`PASTE_…_HERE`, do get replaced). `local` entries belong to one machine (ssh
key, WireGuard peer, Claude login, Strava's rotating token) and say how to
recreate them; `ignore` silences scan noise. The GPG key that
`~/projects/passwords` (git-secret) needs is imported, not copied, so the local
keybox and trustdb stay intact.

Keep the list alive: whenever a step, optional component, script or project
starts reading a secret from outside the repo, add a line. `scan` catches what
was forgotten.

## Adding a step

Drop `steps/NN_name.sh` using the project skeleton (`set -euo pipefail`,
source `logging.sh` and `utils.sh`, log start/end, prefer the `ensure_*`
helpers). Conventions and code style are documented in `AGENTS.md`.

## Notes

- **Graphics**: AMD Radeon RX 6600 on the in-tree `amdgpu` driver — nothing to
  install or configure. The machine's previous NVIDIA GTX 950 setup is archived
  at `docs/archive/nvidia-setup.md` (historical only; no longer applied).
- **Lc0 na AMD GPU**: see `lc0-amd-setup.md` — the Leela Chess Zero engine
  with ROCm acceleration (`onnx-rocm` backend over Fedora's
  `onnxruntime-rocm`). Records the two non-obvious traps: lc0's OpenCL backend
  cannot run any modern network, and consumer RDNA2 cards need
  `HSA_OVERRIDE_GFX_VERSION=10.3.0` or the backend segfaults. Not run by
  `install.sh` (one-off, machine-specific).
- **Vzdálené šachové enginy**: see `chess-relay-setup.md` — Stockfish (3456,
  CPU) and Lc0 (3457, GPU) exposed over TCP via systemd socket activation, so a
  weak laptop can drive them through the NAS. Firewalled to the NAS address
  only. Deployed by `optional/chess-relay/setup.sh`; the NAS half lives in the
  `fspi-server` repo.
- **Fingerprint unlock for swaylock**: see `fingerprint-swaylock-setup.md`
  for the standalone `/etc/pam.d/swaylock` setup (password first, fingerprint
  on empty Enter — does not require `authselect with-fingerprint`).
- **Lock screen with effects**: `steps/18_swaylock_effects.sh` source-builds
  the `jirutka/swaylock-effects` fork (blur, screenshot, clock, fade-in) into
  `~/.local/bin/swaylock-effects`, kept distinct from the stock Fedora
  `swaylock` package so `sway-config-fedora`'s hard `Requires: swaylock` stays
  satisfied. The effects-specific config lives at
  `~/.config/swaylock/effects.conf` (separate filename so it can't break
  stock swaylock if the build is ever absent). All lock paths — `Mod+L`,
  rofi shutdown menu, swayidle (auto-lock, before-sleep, `loginctl
  lock-session`) — go through `swaylock-effects -C ~/.config/swaylock/effects.conf`
  via a user-side `~/.config/sway/config.d/90-swayidle.conf` override.
  PAM service name stays `swaylock`, so the fingerprint setup above applies
  unchanged.
- **Teams presence follows the lock screen**: `teams-for-linux` asks Electron's
  `powerMonitor` whether the session is idle, and under sway that answer is
  always "active" — Chromium's Linux idle query needs either X11's XScreenSaver
  extension (we run the Wayland ozone backend) or an
  `org.freedesktop.ScreenSaver` owner on the session bus, and this session has
  neither. `idleDetection.setAwayOnIdle` on its own therefore never fires and Teams shows
  you green all night. The fix is upstream's `idleDetection.forceState`
  (`config/teams-for-linux/config.json`), where the app polls a state file
  instead. `teams-presence-watcher.service` (step 32) writes that file every
  30s from `~/scripts/teams-idle-state.sh`, deciding on one question: is
  `swaylock` running? Locked means `inactive` and Teams goes Away, unlocked
  means `active` and the pre-idle status comes back. Two things make this a
  poller rather than a pair of swayidle hooks: the state file is an override
  that wins over everything, so a stale `inactive` pins you to Away with
  nothing able to correct it (swayidle's `resume` only fires once its own
  `timeout` has), and polling re-derives the answer every cycle so any drift —
  a hand-edit, or the file surviving a `flatpak kill` — heals on its own. Idle
  time itself is not pollable here: `ext-idle-notify-v1` is subscribe-only and
  sway never populates logind's `IdleHint`. The state file has to live under
  `$HOME`; the flatpak gets a private `/tmp`, which makes upstream's
  `/tmp/teams-for-linux-idle-state-$USER` default invisible to the app. Config
  changes need a `flatpak kill` + relaunch to take effect, and `Away` is as far
  as this goes — the file only speaks `active`/`inactive`, so showing Offline
  would mean killing the app.
- **Optional components** under `optional/` are not run by `install.sh`; each
  carries its own `setup.sh` to opt in. `install.sh` ends with `./optional.sh`, a
  menu listing them with an `[installed]` mark — pick by number or name, Enter
  skips (it can also run on its own, e.g. `./optional.sh fingerprint`).
  `optional/calendar-sync/` syncs Google Calendar into khal (vdirsyncer +
  systemd timer every 15 min); it needs your own Google OAuth client
  (Desktop app, CalDAV API) in `~/.config/vdirsyncer/.client_id` /
  `.client_secret`, then `vdirsyncer discover google_calendar` once.
  `optional/fingerprint/` sets up fingerprint unlock for swaylock (see
  `fingerprint-swaylock-setup.md`); fingers are enrolled by hand. `optional/samba/` adds CIFS mounts for
  the `192.168.1.11` NAS to `/etc/fstab` (only run it on machines that need
  them); passwords are not in the repo — they go in `/etc/cifs-credentials/*.cred`
  and live in Bitwarden (search "NAS 192.168.1.11"). `optional/printer-cetin/`
  adds the CETIN office printer as a CUPS SMB queue (`cetin`); needs the CETIN
  VPN up, and the AD password goes in `/etc/cetin-printer.cred` (not in the repo).
  `optional/gaming/` installs Steam, gamemode, mangohud and vulkan-tools — only
  worth it on the Radeon desktop, since Steam drags in ~190 packages including
  the whole i686 stack. It also excludes `falcond` from Terra: Terra's Steam
  recommends it and it conflicts with `gamemode`, which otherwise breaks the
  gamemode install in that same `optional/gaming/setup.sh`.
  `optional/zaloha-genealogie/` backs up the genealogy trees, books and the
  Gramps Web dump to the NAS (`server:/media/disk3/zaloha-genealogie`) every
  3 days via a systemd user timer — only on the machine where
  `~/projects/genealogy-*` and the Gramps Web containers live.
  `optional/vmware/` installs VMware Workstation Pro from the bundle you
  download into `~/Downloads` (Broadcom login), builds `vmmon`/`vmnet` (re-run
  after a kernel update) and stops KVM from holding AMD-V/VT-x
  (`enable_virt_at_load=0`). `optional/vmware/new-win11-vm.sh` then creates a
  Windows 11 VM with 3D acceleration that installs itself unattended, VMware
  Tools and Autodesk Fusion included. Why VMware and not Wine/KVM, and the
  traps (btrfs NOCOW, `.vmem` without swap, host RAM): `vmware-win11-setup.md`.
  `optional/matrix-cam/` adds a "Matrix Cam" virtual
  camera: v4l2loopback (akmod) fed by a filter in Rust (`optional/matrix-cam-rs`,
  one binary) that takes the real webcam (mirroring is off by default: opt in
  with `--mirror`, or 🪞 37 in the menu), blurs the background (MediaPipe selfie
  segmentation via onnxruntime) and overlays occasional Matrix digital rain.
  Start/stop is a deliberate `matrix-cam on|off` (apps must then pick "Matrix Cam"; the filter takes the
  real camera and the CPU only while one of them shows it). The effects (rain
  on/off, a downpour, code vision that turns
  the whole picture into flowing code, fireworks behind you, fireworks that
  write CRISP / CETIN, SCHVÁLENO / ZAMÍTNUTO rubber stamps, a déjà vu that
  replays the last 1.5 s, a BRB card, a "ship computer" with just your head on an
  old CRT, found by a face detector, confetti, a hallelujah
  halo, a mind-blown mushroom cloud out of your head, winter snow with a hat on
  your head, a Matrix-style name tag, delayed clones of you, a pixelated secret
  witness, a news ticker with the weather in Prague and Brno and CETIN / PPF
  press release headlines, meme-inspired pixel shades, a room on fire with "To
  je v pohodě.", a top/bottom meme caption, a jump to hyperspace behind you and
  opening titles scrolling into the stars, about CRISP and Makalu unless
  `~/.config/matrix-cam/crawl.txt` says otherwise, ...) and on/off modes (rain,
  BRB, a VHS tape look, you as a flickering blue hologram, the background blur, a
  full privacy blur, a live webcam behind you instead of the room: the ISS, the
  Shibuya crossing or Abbey Road, via yt-dlp + ffmpeg, ...) are in a
  rofi menu on `$mod+Shift+m`, each with a fixed number (type it + Enter);
  `$mod+Ctrl+m` clears everything at once except the two blurs and the mirror
  (a panic must not reveal the room), and `matrix-cam fx <id|number>` runs one from a terminal.
  Installing the akmod pulls `kernel-devel-matched`, which drags in only the
  core of the newest kernel when the running one is behind; `setup.sh`
  completes such a kernel, otherwise it would boot without most drivers.
  The filter began in Python (PIL, numpy, two ffmpegs); the Rust rewrite (V4L2
  by hand, zune-jpeg, onnxruntime via `ort`, the effects on a small PIL-like
  toolkit) needs a third of the CPU and a ninth of the memory (measurements and
  why in `optional/matrix-cam-rs/README.md`), so the Python filter is frozen in
  `optional/matrix-cam/python/` and no longer installed. New effects go to Rust
  alone: chapter title cards, a pulp magazine cover mode (halftone print on
  yellowed paper), backing slowly into a hedge until its leaves close over you
  (on/off: off brings you back), and a split-flap clock on the wall behind you.
- **RustDesk**: `steps/19b_rustdesk.sh` installs the upstream RPM but keeps the
  machine outgoing-only — it disables `rustdesk.service` from boot and sets
  RustDesk's own `stop-service` flag, so just opening the GUI does not register
  this machine on the public rendezvous server. Opening the client on both sides
  is **not** enough to be controlled: with no `rustdesk --server` process
  RustDesk sends both screen and input through the RemoteDesktop portal, which
  `xdg-desktop-portal-wlr` does not implement (ScreenCast and Screenshot only),
  so an inbound session dies before the first frame. Let someone in for a single
  session with `~/scripts/rustdesk-inbound.sh on` (and `off` afterwards); the
  unit is never re-enabled at boot.
- **Remote graphical login (for VNC)**: VNC (`scripts/vnc-desktop.sh`) attaches
  wayvnc to a running sway session, so after a reboot — SDDM greeter only — it has
  nothing to show. `ssh desktop ~/scripts/remote-login.sh` starts the sway session
  on seat0 through a one-time SDDM autologin (the drop-in is removed as soon as the
  session is up, the next boot ends at the greeter again) and locks the screen;
  unlock it in VNC with your password. Does nothing if you are already logged in
  there, refuses if someone else is.
- **VPN home (WireGuard on the router)**: `~/scripts/vpn-home.sh split|full|down|status`.
  `split` sends only home through the tunnel (router, desktop, NAS incl. samba
  and ssh, Home Assistant, `*.skybit.cz` resolved to the LAN) and runs next to
  `vpn-cetin.sh`; `full` sends everything (home IP, AdGuard on the go, capped by
  the home upload, ~70 Mbit/s). One-time `vpn-home.sh setup <client.conf>` creates
  both NetworkManager profiles from the config made on the NAS
  (`~/projects/home_network/vpn/<machine>-wg.secret`, not in git). Refuses to
  connect on the home LAN. Router side and the reasoning: `home_network/vpn/README.md`.
- **Audio — webcam mic, not the earbuds' mic**: see `audio-mic-setup.md`. Output
  goes to the soundcore Liberty 5 over A2DP/AAC, but their microphone returns
  **digital silence** (peak 0) in both HFP codecs, so the LifeCam webcam's mic is
  the machine's only working one. Three traps recorded there: apps still offer the
  earbuds as a mic (WirePlumber keeps a loopback node present in A2DP), and
  switching them to a headset profile tears down the A2DP endpoint until a
  `bluetoothctl` reconnect. A third one: the LifeCam card intermittently comes up
  at boot with an **empty profile list**, which both takes the mic away and
  segfaults Steam on the resulting NULL `active_profile` pointer.
  `steps/31_audio_guard.sh` installs a login-time guard that spots any card in
  that state and restarts WirePlumber; by hand the cure is the same restart.
- **Disk unlocks itself from the NAS**: see `luks-tang-setup.md`. The LUKS2
  volume is bound with clevis to a tang server at `192.168.1.11:7500`, so the
  passphrase prompt normally never appears; keyslot 0 stays as the manual
  fallback. The initrd therefore needs networking (`rd.neednet=1 ip=dhcp`). Two
  things recorded there: `clevis-luks-askpass` never times out, so a prompt means
  the network is late rather than clevis giving up — waiting half a minute at it
  is worth a try; and a static `ip=` on the cmdline is **not** the fix, because
  NetworkManager assumes the initrd-generated profile in the real root and that
  profile carries no DNS servers. Set up by hand; not deployed by `install.sh`.
- **Laptop battery drain in sleep**: see `laptop-suspend-drain.md`. The ThinkPad
  P14s Gen 6 AMD loses ~1.6 %/h (~0.9 W) with the lid closed. Sleep itself is
  fine: the platform only has s2idle and reaches s0i3 for ~100 % of the time.
  The only real fix is `suspend-then-hibernate`, which needs active swap
  (against `steps/06_disable_swap.sh`) and an earlyoom change. Deliberately
  not applied; the doc has the measurements and what applying it would take.
- **Firewall zone is `public`, not `FedoraWorkstation`**: the `firewalld` package
  picks its config at install time from `VARIANT_ID` in `/etc/os-release`, and
  only `workstation`, `silverblue`, `kde` and `kinoite` get
  `firewalld-workstation.conf` (zone `FedoraWorkstation`, every port 1025–65535
  open). The Sway spin (`VARIANT_ID=sway`) falls through to
  `firewalld-standard.conf` — default zone `public`, which lets in only ssh, mdns
  and dhcpv6-client. So anything expecting inbound traffic is dropped without a
  word: the packets show up in `tcpdump` (it sees them before netfilter) but never
  reach the app. That is how WinBox → Neighbors stayed empty while both MikroTiks
  were announcing themselves fine. Kept on purpose; ports are opened one at a
  time. `steps/06d_firewall.sh` opens MNDP `5678/udp` for the Neighbors list.
  Connecting over MAC needs a different kind of rule: WinBox sends from a random
  port to `255.255.255.255:20561` and the MikroTik answers from `0.0.0.0:20561`
  to `255.255.255.255:<that port>`, which conntrack cannot pair with the request.
  Opening `20561/udp` as a destination port does nothing (tried); the step adds a
  rich rule for *source* port 20561, limited to broadcast so it is not a hole
  into every UDP port. Without it WinBox fails with "MacConnection syn timeout".
  It also opens qBittorrent `7881/tcp+udp`, which the home router forwards from the
  internet to `192.168.1.10` (`home_network` repo). qBittorrent picks a random
  listening port on first start, so the step warns when its `Session\Port` is not
  7881. The same `VARIANT_ID` switch hands Sway the server polkit policy, which is
  why `firewall-cmd` without sudo fails with "Authorization failed". The chess
  relay's rich rules (`optional/chess-relay`) are the only other opening.
- **Login screen ~40 s late — iSCSI**: `udisks2-iscsi` pulls in
  `iscsi-initiator-utils`, whose NetworkManager hook
  (`dispatcher.d/04-iscsi`) runs `systemctl reload iscsi.service` whenever an
  interface comes up. That reload job is ordered after `network-online.target`,
  `remote-fs.target` is ordered after `iscsi.service`, and sddm waits for
  `remote-fs.target` (via `systemd-user-sessions` → `plymouth-quit`). So the
  login screen waits until the wired NIC has a DHCP lease, although
  `iscsi.service` never runs (the reload of an inactive unit just fails).
  `systemd-analyze critical-chain` hides the cause: it shows
  `remote-fs-pre.target` long before `remote-fs.target` with nothing between.
  `steps/06e_iscsi_mask.sh` masks the unit, so the reload is refused at once
  and no job is queued; it leaves a machine with targets in
  `/var/lib/iscsi/nodes` alone.
- **Keyring after the Fedora 45 upgrade — oo7, not gnome-keyring**: the upgrade
  replaces gnome-keyring with oo7, which nothing starts under sway:
  `oo7-daemon.service` comes disabled, and unlike gnome-keyring it ships no
  D-Bus activation file for `org.freedesktop.secrets`. libsecret then finds no
  Secret Service and Vivaldi warns that it has no keystore and may lose data
  (its passwords and cookies are encrypted with a key kept in the login
  keyring). The sway package also still sends the Secret portal to the
  `gnome-keyring` backend, so Flatpaks lose theirs. `steps/25_secret_service.sh`
  enables and starts the daemon, and step 20 deploys
  `config/xdg-desktop-portal/sway-portals.conf` with `Secret=oo7-portal`. The
  keyring unlocks at the next sddm login (`pam_oo7` passes the password over
  `$XDG_RUNTIME_DIR/oo7-pam.sock`); that first unlock migrates
  `~/.local/share/keyrings/login.keyring` into `~/.local/share/keyrings/v1/`.
  Until then the daemon logs "Failed to migrate v0 keyring 'login'" and keeps a
  locked placeholder, which is expected.
- No tests, no CI — validation is "run it on a Fedora Sway box."
