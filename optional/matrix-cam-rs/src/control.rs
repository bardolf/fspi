//! Runtime control, the same as the Python filter's, so that `matrix-cam menu|fx|clear`
//! (~/.local/bin/matrix-cam, optional/matrix-cam/matrix-cam-ctl.sh) drives either filter:
//! files in $XDG_RUNTIME_DIR —
//!   matrix-cam.pid   PID of the running filter
//!   matrix-cam.cmd   FIFO; every line written to it is an effect id from MENU
//!   matrix-cam.menu  MENU as TSV with which modes are on, for the rofi menu
//! MENU is the Python filter's, entry for entry (ids, numbers, kinds, labels, keywords), plus
//! the effects added since it was frozen (fx::pulp, fx::bush, fx::clock).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
  /// an effect that ends by itself
  Once,
  /// stays on until picked again (the menu shows on/off)
  Mode,
  /// like a mode, but part of the base picture: "clear" leaves it alone
  Filter,
  /// just acts
  Action,
}

impl Kind {
  fn name(self) -> &'static str {
    match self {
      Kind::Once => "once",
      Kind::Mode => "mode",
      Kind::Filter => "filter",
      Kind::Action => "action",
    }
  }
}

use Kind::*;

/// (id, key, kind, emoji, label, keywords), as MENU in matrix-cam.py. key: the number typed
/// in the menu (and `matrix-cam fx <key>`), fixed per entry so the fingers learn it: 0 is
/// "clear", the effects that end by themselves take 1-19, everything switched on and off
/// 20-33; a new entry takes the next free number of its block, and once that is full the
/// next free number from 34 on (the menu sorts by kind first, so either way it lands in
/// its own section).
pub const MENU: &[(&str, &str, Kind, &str, &str, &str)] = &[
  ("clear", "0", Action, "🧹", "Clear all", "vše pryč vypnout čisto stop panika"),
  ("downpour", "1", Once, "⛈️", "Downpour", "liják průtrž burst"),
  ("code", "2", Once, "👁️", "Code vision", "kód neo vidění"),
  ("fireworks", "3", Once, "🎆", "Fireworks", "ohňostroj oslava nadšení hurá juchů party"),
  ("approved", "4", Once, "✅", "Stamp: SCHVÁLENO", "razítko schváleno souhlas ano ok approved lgtm"),
  ("rejected", "5", Once, "❌", "Stamp: ZAMÍTNUTO", "razítko zamítnuto nesouhlas ne nope rejected"),
  ("dejavu", "6", Once, "🐈", "Déjà vu", "dejavu kočka opakování znovu glitch chyba matrix"),
  ("fw_crisp", "7", Once, "🎇", "Fireworks: CRISP", "ohňostroj nápis crisp"),
  ("fw_cetin", "8", Once, "🎇", "Fireworks: CETIN", "ohňostroj nápis cetin"),
  ("confetti", "9", Once, "🎊", "Confetti", "konfety oslava hurá party gratulace"),
  ("halo", "10", Once, "😇", "Hallelujah", "aleluja svatozář paprsky konečně funguje"),
  ("mind", "11", Once, "🤯", "Mind blown", "mind blown atomovka atomový hřib bomba výbuch hlava wow"),
  ("nametag", "12", Once, "🪪", "Name tag", "jmenovka jméno představení name"),
  ("clones", "13", Once, "👥", "Clones", "klonování klony kopie dvojníci"),
  ("shades", "14", Once, "🕶️", "Deal with it", "brýle sluneční deal with it cool meme"),
  ("onfire", "15", Once, "🔥", "On fire: To je v pohodě", "hoří oheň požár pohoda v pohodě meme"),
  ("caption", "16", Once, "💬", "Meme caption", "nápis meme meeting email e-mail text"),
  ("hyper", "17", Once, "🚀", "Hyperspace jump", "hyperprostor skok vesmír hvězdy warp star wars hvězdné války"),
  ("crawl", "18", Once, "📜", "Opening titles", "titulky úvod intro epizoda crisp makalu star wars hvězdné války"),
  ("rain", "20", Mode, "🌧️", "Digital rain", "déšť matrix znaky"),
  ("brb", "21", Mode, "☕", "BRB: Hned jsem zpátky", "brb pryč hned jsem zpátky přestávka pauza káva away"),
  ("ship", "22", Mode, "🖥️", "Ship computer (Holly)", "palubní počítač holly hlava obrazovka monitor crt retro loď"),
  ("winter", "23", Mode, "❄️", "Winter: snow + hat", "zima sníh čepice vánoce prosinec"),
  ("witness", "24", Mode, "🕵️", "Secret witness", "utajený svědek pixely anonym rozpixelovat"),
  ("ticker", "25", Mode, "📰", "News ticker", "zprávy zpravodajství počasí ticker cetin ppf praha brno"),
  ("blur", "26", Filter, "🌫️", "Background blur", "rozmazání pozadí rozostření"),
  ("privacy", "27", Filter, "🔒", "Privacy blur", "soukromí rozmazat skrýt schovat privacy"),
  ("vhs", "28", Mode, "📼", "VHS look", "vhs kazeta video retro osmdesátky stará kamera"),
  ("bg_iss", "29", Mode, "🛰️", "Live behind me: ISS", "živě pozadí vesmír stanice země iss nasa"),
  ("bg_shibuya", "30", Mode, "🚦", "Live behind me: Shibuya", "živě pozadí tokio japonsko křižovatka shibuya"),
  ("bg_abbey", "31", Mode, "🚶", "Live behind me: Abbey Road", "živě pozadí londýn přechod abbey road"),
  ("pulp", "32", Mode, "📕", "Pulp magazine cover", "pulp obálka časopis brak sešit rodokaps tisk retro čtyřicátky pulp fiction tarantino"),
  ("holo", "33", Mode, "💠", "Hologram", "hologram projekce modrý přenos star wars hvězdné války"),
  ("chapter", "34", Once, "🎬", "Chapter title card", "kapitola titulek předěl střih deploy pátek pulp fiction tarantino"),
  ("bush", "35", Mode, "🌳", "Into the bushes", "keře křoví keř živý plot schovat zmizet couvat nejsem tu pryč homer simpsons meme"),
  ("clock", "36", Mode, "🕰️", "Flip clock on the wall", "hodiny čas překlápěcí lamely flip clock nádraží zeď roh mechanické"),
  // You and the room flipped left to right, as in a mirror (the effects are drawn after,
  // so they read the right way round either way). Off: others see you as the camera does.
  // Teams mirrors your own preview (and on Linux that cannot be switched off): what you
  // see there is the other way round from what others see.
  ("mirror", "37", Filter, "🪞", "Mirror the camera", "zrcadlení zrcadlo zrcadlit otočit převrátit stranově mirror flip teams"),
];

pub fn kind(id: &str) -> Option<Kind> {
  MENU.iter().find(|m| m.0 == id).map(|m| m.2)
}

pub fn runtime_path(name: &str) -> PathBuf {
  let dir = std::env::var_os("XDG_RUNTIME_DIR")
    .map(PathBuf::from)
    // SAFETY: getuid cannot fail
    .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() })));
  dir.join(name)
}

/// PID of another live matrix-cam filter (Python or Rust) recorded in pidf, else None.
pub fn running_pid(pidf: &Path) -> Option<u32> {
  let pid: u32 = std::fs::read_to_string(pidf).ok()?.trim().parse().ok()?;
  let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
  (pid != std::process::id() && is_filter_cmdline(&cmdline)).then_some(pid)
}

/// Whether a /proc/PID/cmdline is a matrix-cam filter: the program itself is matrix-cam-rs,
/// or a python runs matrix-cam.py (its first argument that is not an option). Exact on the
/// file name, not a substring anywhere: a PID reused by, say, `journalctl -u matrix-cam-rs`
/// is not the filter.
pub(crate) fn is_filter_cmdline(cmdline: &[u8]) -> bool {
  let mut args = cmdline.split(|&b| b == 0).filter(|a| !a.is_empty());
  let base = |a: &[u8]| -> Vec<u8> { a.rsplit(|&b| b == b'/').next().unwrap_or(a).to_vec() };
  let Some(prog) = args.next().map(base) else { return false };
  if prog == b"matrix-cam-rs" {
    return true;
  }
  prog.starts_with(b"python") && args.find(|a| !a.starts_with(b"-")).is_some_and(|a| base(a) == b"matrix-cam.py")
}

/// The command FIFO, opened read-write: the filter itself then always counts as a writer,
/// so its read never hits EOF between commands, and as a reader, so a writer never blocks
/// while the filter runs. Each line read goes to tx (from a thread of its own).
pub fn read_commands(path: &Path, tx: Sender<String>) -> std::io::Result<()> {
  match std::fs::symlink_metadata(path) {
    Ok(m) if m.file_type().is_fifo() => {}
    Ok(_) => {
      std::fs::remove_file(path)?;
      mkfifo(path)?;
    }
    Err(_) => mkfifo(path)?,
  }
  let f = std::fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_CLOEXEC).open(path)?;
  std::thread::Builder::new().name("commands".into()).spawn(move || {
    for line in BufReader::new(f).lines() {
      let Ok(line) = line else { continue };
      let cmd = line.trim();
      if !cmd.is_empty() && tx.send(cmd.to_string()).is_err() {
        return;
      }
    }
  })?;
  Ok(())
}

fn mkfifo(path: &Path) -> std::io::Result<()> {
  let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).map_err(std::io::Error::other)?;
  // SAFETY: a valid NUL-terminated path
  if unsafe { libc::mkfifo(c.as_ptr(), 0o600) } != 0 {
    return Err(std::io::Error::last_os_error());
  }
  Ok(())
}

/// MENU as TSV for the rofi menu: id, key, kind, on (1/0), emoji, label, keywords. Entries
/// in hidden (unavailable in this filter) are left out, so the menu cannot offer them.
pub fn write_menu(path: &Path, modes: &HashMap<&'static str, bool>, hidden: &[&str]) -> std::io::Result<()> {
  let tmp = path.with_file_name(format!("{}.tmp", path.file_name().unwrap_or_default().to_string_lossy()));
  let mut f = std::fs::File::create(&tmp)?;
  for &(id, key, kind, emoji, label, kw) in MENU {
    if hidden.contains(&id) {
      continue;
    }
    let on = u8::from(modes.get(id).copied().unwrap_or(false));
    writeln!(f, "{id}\t{key}\t{}\t{on}\t{emoji}\t{label}\t{kw}", kind.name())?;
  }
  drop(f);
  std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn filter_cmdline_is_exact() {
    assert!(is_filter_cmdline(b"/home/u/.local/bin/matrix-cam-rs\0--rain\0"));
    assert!(is_filter_cmdline(b"matrix-cam-rs\0"));
    assert!(is_filter_cmdline(b"python3\0-u\0/home/u/scripts/matrix-cam.py\0--blur\0"));
    assert!(is_filter_cmdline(b"/usr/bin/python3.13\0./matrix-cam.py\0"));
    assert!(!is_filter_cmdline(b"journalctl\0--user\0-u\0matrix-cam-rs\0"));
    assert!(!is_filter_cmdline(b"vim\0matrix-cam.py\0"));
    assert!(!is_filter_cmdline(b"python3\0other.py\0matrix-cam.py\0"));
    assert!(!is_filter_cmdline(b"/tmp/matrix-cam-rs-old\0"));
    assert!(!is_filter_cmdline(b""));
  }
}
