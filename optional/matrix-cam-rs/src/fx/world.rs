//! The world in the picture: the news ticker along the bottom (the weather in Prague and
//! Brno, CETIN and PPF headlines), live webcams behind the person, and the room on fire
//! ("To je v pohodě."): Ticker, LiveBackground and OnFire of the Python filter.
//!
//! The network never runs in the frame loop: curl, yt-dlp and ffmpeg run as subprocesses
//! of background threads (each in a process group of its own, killed with everything it
//! started when its owner stops or is dropped), and the frame loop only picks up what they
//! have brought.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::Value;

use crate::canvas::{Gray, Image, Lut, Rgb, Rgba, mul255};
use crate::draw;
use crate::fx::{outlined_mask, soft_disc};
use crate::img::Lerp;
use crate::rng::Rng;
use crate::text::{Font, TextMask};

const GREEN: [u8; 3] = [40, 255, 90];

/// Python's round(): halves to even.
fn pround(x: f64) -> i64 {
  x.round_ties_even() as i64
}


fn unix_now() -> f64 {
  SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
  m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------- subprocesses

/// The subprocesses of a background worker, which its owner in the frame loop can end at
/// once: each child in a process group of its own (whatever it starts goes with it), the
/// groups killed when the worker stops, and a child forgotten only once it is reaped, so
/// that a kill never hits a recycled PID.
struct Procs {
  ctl: Mutex<ProcCtl>,
  wake: Condvar,
}

#[derive(Default)]
struct ProcCtl {
  stopped: bool,
  pids: Vec<i32>,
}

fn kill_group(pid: i32) {
  // SAFETY: kill(2) touches no memory; pid is a child of ours that has not been reaped
  unsafe {
    libc::kill(-pid, libc::SIGKILL);
  }
}

impl Procs {
  fn new() -> Procs {
    Procs { ctl: Mutex::new(ProcCtl::default()), wake: Condvar::new() }
  }

  fn stopped(&self) -> bool {
    lock(&self.ctl).stopped
  }

  /// No new children from now on, the running ones killed, a waiting worker woken.
  fn stop(&self) {
    let mut c = lock(&self.ctl);
    c.stopped = true;
    for &p in &c.pids {
      kill_group(p);
    }
    drop(c);
    self.wake.notify_all();
  }

  /// Sleeps up to d unless stopped meanwhile (Python's stop.wait(d)); true when stopped.
  fn wait(&self, d: Duration) -> bool {
    let c = lock(&self.ctl);
    let (c, _) = self.wake.wait_timeout_while(c, d, |c| !c.stopped).unwrap_or_else(|e| e.into_inner());
    c.stopped
  }

  fn spawn(&self, cmd: &mut Command) -> Result<Child, String> {
    if self.stopped() {
      return Err("stopped".into());
    }
    cmd.process_group(0);
    // SAFETY: between fork and exec only prctl(2), which is async-signal-safe
    unsafe {
      cmd.pre_exec(|| {
        // gone too if the thread that started it dies without stopping it (a crash)
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong);
        Ok(())
      });
    }
    let name = cmd.get_program().to_string_lossy().into_owned();
    let child = cmd.spawn().map_err(|e| format!("{name}: {e}"))?;
    let pid = child.id() as i32;
    let mut c = lock(&self.ctl);
    c.pids.push(pid);
    if c.stopped {
      kill_group(pid); // stopped while it was starting
    }
    Ok(child)
  }

  /// Kills child (and its group) unless it has been reaped already.
  fn kill(&self, child: &Child) {
    let c = lock(&self.ctl);
    let pid = child.id() as i32;
    if c.pids.contains(&pid) {
      kill_group(pid);
    }
  }

  /// Waits for child to end (killing it at the deadline), reaps it and forgets it.
  fn reap(&self, child: &mut Child, deadline: Option<Instant>) -> Result<ExitStatus, String> {
    let pid = child.id() as i32;
    let mut timed_out = false;
    loop {
      {
        // reaped and forgotten under the lock: a stop() meanwhile cannot hit a recycled pid
        let mut c = lock(&self.ctl);
        let r = child.try_wait();
        if !matches!(r, Ok(None)) {
          c.pids.retain(|&p| p != pid);
        }
        match r {
          Ok(Some(_)) if timed_out => return Err("timed out".into()),
          Ok(Some(st)) => return Ok(st),
          Ok(None) => {}
          Err(e) => return Err(e.to_string()),
        }
        if !timed_out && deadline.is_some_and(|d| Instant::now() >= d) {
          kill_group(pid);
          timed_out = true;
        }
      }
      std::thread::sleep(Duration::from_millis(20));
    }
  }

  /// Most of a child's stdout that is read (a news page, yt-dlp's few lines): what is
  /// fetched from the network must not grow without bound. Past it the pipe is closed,
  /// the child dies on it (or at the timeout) and the run is an error.
  const MAX_STDOUT: u64 = 8 << 20;
  /// Most of its stderr kept (only the last line is ever shown).
  const MAX_STDERR: u64 = 64 << 10;

  /// subprocess.run(cmd, capture_output=True, timeout=...): the exit status, stdout and
  /// stderr; Err when it cannot start, times out, says too much or the worker stops.
  fn run(&self, mut cmd: Command, timeout: Duration) -> Result<(ExitStatus, Vec<u8>, String), String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = self.spawn(&mut cmd)?;
    let (Some(mut so), Some(mut se)) = (child.stdout.take(), child.stderr.take()) else {
      self.kill(&child);
      let _ = self.reap(&mut child, None);
      return Err("no pipes".into());
    };
    let deadline = Instant::now() + timeout;
    let (st, out, err) = std::thread::scope(|s| {
      // the pipes are dropped (closed) when the limit is reached, not drained further
      let o = s.spawn(move || {
        let mut v = Vec::new();
        let _ = (&mut so).take(Self::MAX_STDOUT + 1).read_to_end(&mut v);
        v
      });
      let e = s.spawn(move || {
        let mut v = Vec::new();
        let _ = (&mut se).take(Self::MAX_STDERR).read_to_end(&mut v);
        v
      });
      let st = self.reap(&mut child, Some(deadline));
      (st, o.join().unwrap_or_default(), e.join().unwrap_or_default())
    });
    let name = cmd.get_program().to_string_lossy().into_owned();
    if out.len() as u64 > Self::MAX_STDOUT {
      return Err(format!("{name}: output over {} MiB", Self::MAX_STDOUT >> 20));
    }
    match st {
      Err(e) if self.stopped() => Err(format!("{name}: stopped ({e})")),
      Err(e) => Err(format!("{name}: {e} after {} s", timeout.as_secs())),
      Ok(st) => Ok((st, out, String::from_utf8_lossy(&err).into_owned())),
    }
  }
}

/// The body of url, fetched by curl as urllib did it (User-Agent matrix-cam/1.0, redirects
/// followed, an HTTP error is an error), giving up when nothing comes for `timeout` s.
fn curl(procs: &Procs, url: &str, timeout: u64) -> Result<Vec<u8>, String> {
  let t = timeout.to_string();
  let total = (4 * timeout).to_string();
  let mut cmd = Command::new("curl");
  cmd.args(["-sS", "-f", "-L", "-A", "matrix-cam/1.0", "--connect-timeout", &t, "--speed-limit", "1"]);
  cmd.args(["--speed-time", &t, "--max-time", &total, url]);
  let (st, out, err) = procs.run(cmd, Duration::from_secs(4 * timeout + 5))?;
  if !st.success() {
    return Err(err.trim().lines().last().map_or_else(|| format!("curl: {st}"), str::to_string));
  }
  Ok(out)
}

// ---------------------------------------------------------------- news ticker

/// Open-Meteo weather codes, in Czech for the ticker.
fn wmo(code: i64) -> &'static str {
  match code {
    0 => "jasno",
    1 => "skoro jasno",
    2 => "polojasno",
    3 => "zataženo",
    45 => "mlha",
    48 => "námraza",
    51 | 53 | 55 => "mrholení",
    56 | 57 => "mrznoucí mrholení",
    61 => "slabý déšť",
    63 => "déšť",
    65 => "silný déšť",
    66 | 67 => "mrznoucí déšť",
    71 => "slabé sněžení",
    73 => "sněžení",
    75 => "silné sněžení",
    77 => "sněhová zrna",
    80 | 81 => "přeháňky",
    82 => "silné přeháňky",
    85 | 86 => "sněhové přeháňky",
    95 => "bouřka",
    96 | 99 => "bouřka s kroupami",
    _ => "",
  }
}

const CITIES: [(&str, f64, f64); 2] = [("Praha", 50.088, 14.42), ("Brno", 49.195, 16.608)];
const CETIN_NEWS: &str = "https://www.cetin.cz/o-nas/pro-media/tiskove-zpravy";
const PPF_NEWS: &str = "https://www.ppf.eu/cs/pro-media/tiskove-zpravy";

fn fetch(procs: &Procs, url: &str) -> Result<String, String> {
  curl(procs, url, 10).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// The crawl: the weather now in Prague and Brno, then the latest press release headlines
/// of CETIN and PPF (titles only). Whatever fails is left out.
fn ticker_items(procs: &Procs) -> Vec<String> {
  let mut items = Vec::new();
  for (city, lat, lon) in CITIES {
    let url = format!(
      "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}\
       &current=temperature_2m,weather_code,wind_speed_10m&timezone=Europe%2FPrague"
    );
    match fetch(procs, &url).and_then(|j| weather_item(city, &j)) {
      Ok(i) => items.push(i),
      Err(e) => eprintln!("matrix-cam: ticker: weather for {city} failed ({e})"),
    }
  }
  match fetch(procs, CETIN_NEWS) {
    Ok(page) => items.extend(cetin_items(&page)),
    Err(e) => eprintln!("matrix-cam: ticker: CETIN news failed ({e})"),
  }
  match fetch(procs, PPF_NEWS) {
    Ok(page) => items.extend(ppf_items(&page)),
    Err(e) => eprintln!("matrix-cam: ticker: PPF news failed ({e})"),
  }
  bounded(items)
}

/// At most this many crawl items, each at most this many characters: the strip is one
/// picture as wide as all the text, and the text comes from pages out of our hands.
const MAX_ITEMS: usize = 12;
const MAX_ITEM_CHARS: usize = 200;

/// The items cut to MAX_ITEMS of at most MAX_ITEM_CHARS characters (… marks a cut).
fn bounded(items: Vec<String>) -> Vec<String> {
  items
    .into_iter()
    .take(MAX_ITEMS)
    .map(|i| match i.char_indices().nth(MAX_ITEM_CHARS - 1) {
      Some((at, _)) if i.chars().count() > MAX_ITEM_CHARS => format!("{}…", &i[..at]),
      _ => i,
    })
    .collect()
}

fn weather_item(city: &str, json: &str) -> Result<String, String> {
  let v: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
  let cur = v.get("current").ok_or("'current'")?;
  let num = |k: &str| cur.get(k).and_then(Value::as_f64).ok_or_else(|| format!("'{k}'"));
  let (temp, code, wind) = (num("temperature_2m")?, num("weather_code")?, num("wind_speed_10m")?);
  let desc = if code.fract() == 0.0 { wmo(code as i64) } else { "" };
  Ok(format!("{city} {} °C, {desc}, vítr {} km/h", pround(temp), pround(wind)))
}

/// " ".join(s.split())
fn collapse(s: &str) -> String {
  s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Liferay fragments: an articleDate span, then the articleHeading.
fn cetin_items(page: &str) -> Vec<String> {
  let re = Regex::new(
    r#"(?s)data-lfr-editable-id="articleDate"[^>]*>\s*([^<]+?)\s*<.*?data-lfr-editable-id="articleHeading"[^>]*>\s*([^<]+?)\s*<"#,
  )
  .expect("CETIN regex");
  re.captures_iter(page).take(4).map(|c| format!("CETIN {}: {}", &c[1], collapse(&html_unescape(&c[2])))).collect()
}

/// Links to /tiskova-zprava/<slug>, the headline as their text.
fn ppf_items(page: &str) -> Vec<String> {
  let re = Regex::new(r#"(?s)<a[^>]+href="(/(?:cs/)?tiskova-zprava/[^"]+)"[^>]*>(.*?)</a>"#).expect("PPF regex");
  let tag = Regex::new(r"<[^>]+>").expect("tag regex");
  let mut seen: Vec<(String, String)> = Vec::new();
  for c in re.captures_iter(page) {
    let text = collapse(&html_unescape(&tag.replace_all(&c[2], " ")));
    if text.chars().count() > 15 && !seen.iter().any(|s| s.0 == c[1]) {
      seen.push((c[1].to_string(), text));
    }
  }
  seen.into_iter().take(4).map(|(_, t)| format!("PPF: {t}")).collect()
}

/// html.unescape for what news pages use: numeric references (with Python's fixes for
/// the Windows-1252 range) and the common named ones; an unknown name stays as it is.
fn html_unescape(s: &str) -> String {
  if !s.contains('&') {
    return s.to_string();
  }
  let mut out = String::with_capacity(s.len());
  let mut rest = s;
  while let Some(i) = rest.find('&') {
    out.push_str(&rest[..i]);
    rest = &rest[i..];
    match entity(rest) {
      Some((text, len)) => {
        out.push_str(&text);
        rest = &rest[len..];
      }
      None => {
        out.push('&');
        rest = &rest[1..];
      }
    }
  }
  out.push_str(rest);
  out
}

/// The reference at the start of s ('&...'): its text and length.
fn entity(s: &str) -> Option<(String, usize)> {
  let b = s.as_bytes();
  if b.get(1) == Some(&b'#') {
    let hex = matches!(b.get(2), Some(b'x' | b'X'));
    let start = if hex { 3 } else { 2 };
    let mut end = start;
    while end < b.len() && (if hex { b[end].is_ascii_hexdigit() } else { b[end].is_ascii_digit() }) {
      end += 1;
    }
    if end == start {
      return None;
    }
    let n = u32::from_str_radix(&s[start..end], if hex { 16 } else { 10 }).unwrap_or(u32::MAX);
    let len = if b.get(end) == Some(&b';') { end + 1 } else { end };
    return Some((charref(n), len));
  }
  let end = s[1..].find(|c: char| !c.is_ascii_alphanumeric()).map_or(s.len(), |e| e + 1);
  let name = &s[1..end];
  if b.get(end) == Some(&b';')
    && let Some(v) = named_entity(name)
  {
    return Some((v.to_string(), end + 1));
  }
  // the old ones work without the semicolon too
  ["amp", "lt", "gt", "quot", "nbsp"]
    .iter()
    .find(|l| name.starts_with(**l))
    .map(|l| (named_entity(l).unwrap_or_default().to_string(), 1 + l.len()))
}

fn charref(n: u32) -> String {
  const CP1252: [u32; 32] = [
    0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039, 0x152, 0x8d, 0x17d,
    0x8f, 0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014, 0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0x9d,
    0x17e, 0x178,
  ];
  let c = match n {
    0 => 0xfffd,
    0x80..=0x9f => CP1252[(n - 0x80) as usize],
    0x1..=0x8 | 0xb | 0xe..=0x1f | 0x7f => return String::new(),
    _ => n,
  };
  char::from_u32(c).unwrap_or('\u{fffd}').to_string()
}

fn named_entity(name: &str) -> Option<&'static str> {
  Some(match name {
    "amp" => "&",
    "lt" => "<",
    "gt" => ">",
    "quot" => "\"",
    "apos" => "'",
    "nbsp" => "\u{a0}",
    "shy" => "\u{ad}",
    "ndash" => "–",
    "mdash" => "—",
    "hellip" => "…",
    "bull" => "•",
    "middot" => "·",
    "laquo" => "«",
    "raquo" => "»",
    "lsquo" => "‘",
    "rsquo" => "’",
    "sbquo" => "‚",
    "ldquo" => "“",
    "rdquo" => "”",
    "bdquo" => "„",
    "copy" => "©",
    "reg" => "®",
    "trade" => "™",
    "euro" => "€",
    "deg" => "°",
    "times" => "×",
    "percnt" => "%",
    "sect" => "§",
    "aacute" => "á",
    "Aacute" => "Á",
    "eacute" => "é",
    "Eacute" => "É",
    "iacute" => "í",
    "Iacute" => "Í",
    "oacute" => "ó",
    "Oacute" => "Ó",
    "uacute" => "ú",
    "Uacute" => "Ú",
    "yacute" => "ý",
    "Yacute" => "Ý",
    "ecaron" => "ě",
    "Ecaron" => "Ě",
    "scaron" => "š",
    "Scaron" => "Š",
    "ccaron" => "č",
    "Ccaron" => "Č",
    "rcaron" => "ř",
    "Rcaron" => "Ř",
    "zcaron" => "ž",
    "Zcaron" => "Ž",
    "dcaron" => "ď",
    "Dcaron" => "Ď",
    "tcaron" => "ť",
    "Tcaron" => "Ť",
    "ncaron" => "ň",
    "Ncaron" => "Ň",
    "uring" => "ů",
    "Uring" => "Ů",
    "auml" => "ä",
    "Auml" => "Ä",
    "ouml" => "ö",
    "Ouml" => "Ö",
    "uuml" => "ü",
    "Uuml" => "Ü",
    "szlig" => "ß",
    _ => return None,
  })
}

/// The cache file as Python's json.dumps({"time": ..., "items": ...}, ensure_ascii=False)
/// writes it, so that the Python and the Rust filter share it.
fn cache_json(time: f64, items: &[String]) -> String {
  let mut t = format!("{time}");
  if !t.contains(['.', 'e', 'E', 'n', 'N']) {
    t.push_str(".0"); // a float, as Python writes it
  }
  let items: Vec<String> = items.iter().map(|i| serde_json::to_string(i).unwrap_or_else(|_| "\"\"".into())).collect();
  format!("{{\"time\": {t}, \"items\": [{}]}}", items.join(", "))
}

fn read_cache(path: &Path) -> Option<(Vec<String>, f64)> {
  let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
  let time = v.get("time")?.as_f64()?;
  let items = v.get("items")?.as_array()?.iter().filter_map(|i| i.as_str().map(str::to_string)).collect();
  Some((bounded(items), time))
}

fn write_cache(path: &Path, time: f64, items: &[String]) -> std::io::Result<()> {
  if let Some(dir) = path.parent() {
    std::fs::create_dir_all(dir)?;
  }
  let tmp = path.with_extension("json.tmp");
  std::fs::write(&tmp, cache_json(time, items))?;
  std::fs::rename(&tmp, path)
}

/// The crawl as one picture: the colour premultiplied by the coverage, and the coverage.
struct Strip {
  rgb: Rgb,
  a: Gray,
}

/// News ticker: a band across the bottom, with a label and the clock on the left and a
/// crawl running right to left: the weather in Prague and Brno, then the latest headlines
/// from the CETIN and PPF press release pages. A background thread fetches them (every
/// REFRESH s, cached in ~/.cache/matrix-cam/ticker.json), so the picture never waits for
/// the network, and offline it shows what it had last. Stays on until picked again.
pub struct Ticker {
  w: usize,
  h: usize,
  dt: f64,
  pub on: bool,
  font: Font,
  bold: Font,
  items: Vec<String>,
  fetched: f64,
  fetching: bool,
  retry_at: f64,
  retry: f64,
  cache: PathBuf,
  procs: Arc<Procs>,
  done_tx: Sender<Option<(Vec<String>, f64)>>,
  done_rx: Receiver<Option<(Vec<String>, f64)>>,
  /// bumped whenever items change: the strip is built again
  items_gen: u64,
  strip: Option<(Strip, u64)>,
  x: f64,
  /// the label with the clock: its minute, mask and bbox
  label: Option<(i64, TextMask, [f32; 4])>,
  bh: i32,
  y0: i32,
  band_lut: Lut<3>,
}

impl Ticker {
  pub const REFRESH: f64 = 15.0 * 60.0;
  /// s after a failed fetch, doubling up to REFRESH
  pub const RETRY: f64 = 60.0;
  /// of the frame width per second
  pub const SPEED: f64 = 0.09;
  pub const PLACEHOLDER: &str = "Načítám zprávy a počasí…";

  pub fn new(w: usize, h: usize, fps: f32) -> Ticker {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    Ticker::with_cache(w, h, fps, home.join(".cache/matrix-cam/ticker.json"))
  }

  fn with_cache(w: usize, h: usize, fps: f32, cache: PathBuf) -> Ticker {
    let size = pround(0.042 * h as f64) as f32;
    let (items, fetched) = read_cache(&cache).unwrap_or_default();
    let (done_tx, done_rx) = mpsc::channel();
    let bh = pround(0.07 * h as f64) as i32;
    // the band: (6, 14, 9) at alpha 215 over the picture, as PIL pastes it
    let mut band_lut = [[0u8; 256]; 3];
    for (c, col) in [6u32, 14, 9].into_iter().enumerate() {
      for v in 0..256u32 {
        let t = v * (255 - 215) + col * 215 + 128;
        band_lut[c][v as usize] = ((t + (t >> 8)) >> 8) as u8;
      }
    }
    Ticker {
      w,
      h,
      dt: 1.0 / f64::from(fps),
      on: false,
      font: Font::load(size, &["Red Hat Display:medium", "Noto Sans", "DejaVu Sans"]),
      bold: Font::load(size, &["Red Hat Display:black", "Noto Sans:bold", "DejaVu Sans:bold"]),
      items,
      fetched,
      fetching: false,
      retry_at: 0.0,
      retry: Self::RETRY,
      cache,
      procs: Arc::new(Procs::new()),
      done_tx,
      done_rx,
      items_gen: 0,
      strip: None,
      x: 0.0,
      label: None,
      bh,
      y0: (0.935 * h as f64) as i32 - bh, // above the very bottom, where the apps put their own labels
      band_lut,
    }
  }

  pub fn active(&self) -> bool {
    self.on
  }

  /// What a finished fetch brought (switched on or not).
  fn collect(&mut self) {
    while let Ok(r) = self.done_rx.try_recv() {
      self.fetching = false;
      match r {
        Some((items, time)) => {
          self.items = items;
          self.fetched = time;
          self.items_gen += 1;
          self.retry = Self::RETRY;
        }
        None => {
          // offline: not again on the very next frame (a fetch and its errors 30x a
          // second), but in a minute, then two, four, ... up to REFRESH
          self.retry_at = unix_now() + self.retry;
          self.retry = (2.0 * self.retry).min(Self::REFRESH);
        }
      }
    }
  }

  pub fn step(&mut self) {
    self.collect();
    let now = unix_now();
    if self.on && !self.fetching && now - self.fetched > Self::REFRESH && now >= self.retry_at {
      self.fetching = true;
      let (procs, tx, cache) = (self.procs.clone(), self.done_tx.clone(), self.cache.clone());
      let spawned = std::thread::Builder::new().name("ticker".into()).spawn(move || {
        let items = ticker_items(&procs);
        let r = (!items.is_empty()).then(|| {
          let time = unix_now();
          if let Err(e) = write_cache(&cache, time, &items) {
            eprintln!("matrix-cam: ticker: {}: {e}", cache.display());
          }
          (items, time)
        });
        let _ = tx.send(r);
      });
      if let Err(e) = spawned {
        eprintln!("matrix-cam: ticker: {e}");
        let _ = self.done_tx.send(None);
      }
    }
    if self.on {
      self.x += Self::SPEED * self.w as f64 * self.dt;
    }
  }

  /// The whole crawl as one picture, a separator after every item, so it can loop.
  fn make_strip(&self, items: &[String]) -> Strip {
    let f = &self.font;
    let sep = "   •   "; // (◆ is not in the font)
    let text = items.join(sep) + sep;
    let width = f.length(&text) as usize + 2;
    let [_, t, _, b] = f.bbox("ÁÉgjy");
    let sh = (b - t) as usize + 4;
    let mut s = Strip { rgb: Rgb::new(width, sh), a: Gray::new(width, sh) };
    let sep_mask = f.mask(sep, 0);
    let put = |s: &mut Strip, m: &TextMask, x: f32, c: [u8; 3]| {
      m.draw(&mut s.rgb, x, 2.0 - t, c, c); // on black: the colour times the coverage
      m.draw(&mut s.a, x, 2.0 - t, [255], [255]);
    };
    let mut x = 0.0;
    for item in items {
      put(&mut s, &f.mask(item, 0), x, [245, 248, 245]);
      x += f.length(item);
      put(&mut s, &sep_mask, x, GREEN);
      x += f.length(sep);
    }
    s
  }

  /// The label with the clock, rendered again when the minute changes.
  fn label(&mut self) -> (&TextMask, [f32; 4]) {
    let now = unix_now() as i64;
    if self.label.as_ref().is_none_or(|l| l.0 != now / 60) {
      let text = format!("ZPRÁVY  {}", local_hh_mm(now));
      self.label = Some((now / 60, self.bold.mask(&text, 0), self.bold.bbox(&text)));
    }
    let l = self.label.as_ref().unwrap();
    (&l.1, l.2)
  }

  pub fn render(&mut self, img: &mut Rgb) {
    let (w, h) = (self.w as i32, self.h as i32);
    if self.strip.as_ref().is_none_or(|s| s.1 != self.items_gen) {
      // the same items until a fetch brings new ones: the strip is built once
      let s = if self.items.is_empty() { self.make_strip(&[Self::PLACEHOLDER.into()]) } else { self.make_strip(&self.items) };
      self.strip = Some((s, self.items_gen));
    }
    let (bh, y0) = (self.bh, self.y0);
    let (r0, r1) = (y0.clamp(0, h), (y0 + bh).clamp(0, h));
    for p in img.px[r0 as usize * self.w * 3..r1 as usize * self.w * 3].chunks_exact_mut(3) {
      for c in 0..3 {
        p[c] = self.band_lut[c][p[c] as usize];
      }
    }
    // the label and the clock, in a green box on the left
    let gap = pround(0.03 * f64::from(h)) as i32;
    let x_text = pround(0.015 * f64::from(h)) as f32;
    let (mask, [l, t, r, b]) = self.label();
    let lw = (r - l) as i32 + gap;
    img.fill_rect(0, r0, lw + 1, r1, GREEN);
    mask.draw(img, x_text - l, y0 as f32 + (bh as f32 - (b - t)) / 2.0 - t, [0, 20, 6], [0, 20, 6]);
    img.fill_rect(0, r0, w, (y0 + 3).clamp(r0, r1), GREEN);
    // the crawl, looping, only the part between the label and the right edge
    let s = &self.strip.as_ref().unwrap().0;
    let (sw, sh, left) = (s.a.w as i64, s.a.h as i32, i64::from(lw) + 10);
    let ty = (bh - sh).div_euclid(2);
    let mut x = left - (self.x as i64).rem_euclid(sw);
    while x < i64::from(w) {
      let (a, b) = ((left - x).max(0), sw.min(i64::from(w) - x));
      if b > a {
        over_premul(img, s, a as usize, b as usize, x as i32, y0 + ty, (r0, r1));
      }
      x += sw;
    }
  }
}

impl Drop for Ticker {
  fn drop(&mut self) {
    self.procs.stop(); // a curl still running
  }
}

/// "%H:%M" of the local time.
fn local_hh_mm(t: i64) -> String {
  let t = t as libc::time_t;
  // SAFETY: localtime_r writes only into tm
  let mut tm: libc::tm = unsafe { std::mem::zeroed() };
  unsafe {
    libc::localtime_r(&t, &mut tm);
  }
  format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

/// Columns [sx0, sx1) of the strip over img, strip column sx at dx + sx and its row 0 at
/// dy, only within the rows [rows.0, rows.1).
fn over_premul(img: &mut Rgb, s: &Strip, sx0: usize, sx1: usize, dx: i32, dy: i32, rows: (i32, i32)) {
  let sx0 = sx0.max((-dx).max(0) as usize);
  let sx1 = sx1.min((img.w as i32 - dx).max(0) as usize);
  if sx0 >= sx1 {
    return;
  }
  let sw = s.a.w;
  for r in 0..s.a.h {
    let y = dy + r as i32;
    if y < rows.0 || y >= rows.1 {
      continue;
    }
    let arow = &s.a.px[r * sw + sx0..r * sw + sx1];
    let srow = &s.rgb.px[(r * sw + sx0) * 3..(r * sw + sx1) * 3];
    let d0 = (y as usize * img.w + (dx + sx0 as i32) as usize) * 3;
    let drow = &mut img.px[d0..d0 + (sx1 - sx0) * 3];
    for ((d, sp), &m) in drow.chunks_exact_mut(3).zip(srow.chunks_exact(3)).zip(arow) {
      if m != 0 {
        let k = 255 - u32::from(m);
        for c in 0..3 {
          d[c] = (u32::from(sp[c]) + mul255(u32::from(d[c]), k)).min(255) as u8;
        }
      }
    }
  }
}

// ---------------------------------------------------------------- meme: on fire

/// Heat 0..36 -> RGBA: transparent black, dark red, orange, yellow, white-hot.
fn fire_palette() -> [[u8; 4]; 37] {
  let stops: [(usize, [f64; 3]); 6] = [
    (0, [0.0, 0.0, 0.0]),
    (8, [120.0, 10.0, 0.0]),
    (16, [215.0, 60.0, 5.0]),
    (24, [250.0, 150.0, 20.0]),
    (31, [255.0, 220.0, 90.0]),
    (36, [255.0, 250.0, 220.0]),
  ];
  let mut pal = [[0u8; 4]; 37];
  for (i, p) in pal.iter_mut().enumerate() {
    for pair in stops.windows(2) {
      let ((a, ca), (b, cb)) = (pair[0], pair[1]);
      if a <= i && i <= b {
        let u = (i - a) as f64 / (b - a) as f64;
        for c in 0..3 {
          p[c] = (ca[c] + (cb[c] - ca[c]) * u) as u8;
        }
        p[3] = ((i as f64 / 12.0).min(1.0) * 255.0) as u8;
        break;
      }
    }
  }
  pal
}

/// PIL's resize(BILINEAR) of a small picture up to the frame width, fused with what is
/// done with the result (a blend, a screen): the source rows scaled across once, then each
/// output row blended from two of them and handed over as floats. Rows between two black
/// source rows are skipped, as those operations would leave the picture as it is there.
struct Up {
  xl: Lerp,
  rows: Vec<f32>,
  nz: Vec<bool>,
  line: Vec<f32>,
}

impl Up {
  fn new(src_w: usize, out_w: usize) -> Up {
    Up { xl: Lerp::new(src_w, out_w), rows: Vec::new(), nz: Vec::new(), line: Vec::new() }
  }

  fn run<const CH: usize>(&mut self, src: &Image<CH>, out_h: usize, mut f: impl FnMut(usize, &[f32])) {
    let (sw, sh) = (src.w, src.h);
    let n = self.xl.i0.len() * CH;
    if sh == 0 || out_h == 0 {
      return;
    }
    self.rows.resize(sh * n, 0.0);
    self.nz.clear();
    for y in 0..sh {
      let s = &src.px[y * sw * CH..(y + 1) * sw * CH];
      let row = &mut self.rows[y * n..(y + 1) * n];
      let any = s.iter().any(|&v| v != 0);
      if any {
        self.xl.row::<CH>(s, row);
      } else {
        row.fill(0.0);
      }
      self.nz.push(any);
    }
    self.line.resize(n, 0.0);
    let scale = sh as f32 / out_h as f32;
    for y in 0..out_h {
      let s = ((y as f32 + 0.5) * scale - 0.5).clamp(0.0, (sh - 1) as f32);
      let i0 = s as usize;
      let (i1, fy) = ((i0 + 1).min(sh - 1), s - i0 as f32);
      if !self.nz[i0] && !self.nz[i1] {
        continue;
      }
      let (a, b) = (&self.rows[i0 * n..(i0 + 1) * n], &self.rows[i1 * n..(i1 + 1) * n]);
      for ((o, &p), &q) in self.line.iter_mut().zip(a).zip(b) {
        *o = p + (q - p) * fy;
      }
      f(y, &self.line);
    }
  }
}

/// "To je v pohodě.": the room catches fire behind you, a few separate fires that flare up
/// one after another and lick up in uneven tongues, glowing (added as light, with a halo),
/// dark smoke rising off them, embers drifting up (a few in front of you too); the fire's
/// flickering orange light is on you, and you sit there calmly while the subtitle says it
/// is all fine. The flames are the classic cellular fire (heat rising and cooling on a
/// small grid), fed only where the fires are. ~8 s.
pub struct OnFire {
  w: usize,
  h: usize,
  dt: f32,
  rng: Rng,
  pal: [[u8; 4]; 37],
  text: TextMask,
  text_w: f32,
  glow_lut: [u8; 256],
  t: Option<f32>,
  /// GH x GW cells, 0..36
  heat: Vec<u8>,
  /// [x, y, r, age, life]
  smoke: Vec<[f32; 5]>,
  /// [x, y, vx, vy, age, life]
  embers: Vec<[f32; 6]>,
  /// [x, width, strength, start, phase] (x and width of the frame width)
  fires: [[f32; 5]; 5],
  /// the smoke's alpha at quarter resolution
  alpha: Gray,
  up_smoke: Up,
  up_fire: Up,
}

const GW: usize = 192;
const GH: usize = 108;

impl OnFire {
  pub const GW: usize = GW;
  pub const GH: usize = GH;
  /// s of fuel, then it dies down
  pub const BURN: f32 = 6.6;
  pub const OUT: f32 = 1.6;
  pub const TEXT: &str = "To je v pohodě.";

  pub fn new(w: usize, h: usize, fps: f32, rng: Rng) -> OnFire {
    let font = Font::load(pround(0.07 * h as f64) as f32, &["Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold"]);
    let mut glow_lut = [0u8; 256];
    for (v, o) in glow_lut.iter_mut().enumerate() {
      *o = (v as f64 * 0.7) as u8;
    }
    let mut f = OnFire {
      w,
      h,
      dt: 1.0 / fps,
      rng,
      pal: fire_palette(),
      text: outlined_mask(Self::TEXT, &font, None),
      text_w: font.length(Self::TEXT),
      glow_lut,
      t: None,
      heat: vec![0; GH * GW],
      smoke: Vec::new(),
      embers: Vec::new(),
      fires: [[0.0; 5]; 5],
      alpha: Gray::new(w / 4, h / 4),
      up_smoke: Up::new(w / 4, w),
      up_fire: Up::new(GW, w),
    };
    f.stop();
    f
  }

  pub fn active(&self) -> bool {
    self.t.is_some()
  }

  pub fn stop(&mut self) {
    self.t = None;
    self.heat.fill(0);
    self.smoke.clear();
    self.embers.clear();
  }

  pub fn trigger(&mut self) {
    self.stop();
    self.t = Some(0.0);
    // the fires: both sides and behind you, flaring up one after another
    let rng = &mut self.rng;
    let mut order = [0, 1, 2, 3, 4];
    for i in (1..5).rev() {
      order.swap(i, rng.below(i + 1));
    }
    for (i, x) in [0.07, 0.24, 0.5, 0.76, 0.93].into_iter().enumerate() {
      self.fires[i] = [
        x + rng.normal() * 0.03,
        rng.uniform(0.06, 0.11),
        rng.uniform(0.75, 1.0),
        order[i] as f32 * 0.25,
        rng.uniform(0.0, std::f32::consts::TAU),
      ];
    }
  }

  /// Fuel along the bottom row: a bump per fire that has started, each flickering.
  fn fuel(&self, t: f32) -> [f32; GW] {
    let level = if t < Self::BURN { 1.0 } else { (1.0 - (t - Self::BURN) / Self::OUT).max(0.0) };
    let mut fuel = [0f32; GW];
    for &[fx, fw, st, t0, ph] in &self.fires {
      let grow = ((t - t0) / 0.8).clamp(0.0, 1.0);
      let flick = 0.8 + 0.2 * (t * 7.0 + ph).sin() * (t * 3.1 + 2.0 * ph).sin();
      for (i, f) in fuel.iter_mut().enumerate() {
        let x = i as f32 / (GW - 1) as f32;
        *f = f.max(st * grow * flick * (-((x - fx) / fw).powi(2)).exp());
      }
    }
    fuel.map(|f| 36.0 * level * f)
  }

  pub fn step(&mut self) {
    let Some(t) = self.t else { return };
    let (dt, w, h) = (self.dt, self.w as f32, self.h as f32);
    let t = t + dt;
    self.t = Some(t);
    let fuel = self.fuel(t);
    let rng = &mut self.rng;
    for (x, &f) in fuel.iter().enumerate() {
      self.heat[(GH - 1) * GW + x] = (f * rng.uniform(0.75, 1.0)) as u8;
    }
    // every cell takes the heat from the one below (a little to the side: flicker),
    // cooling ~0.45 a row on the way up: the tallest tongues reach past the middle. Top
    // down, so that each row still reads the one below as it was. One random number per
    // cell: its top half picks the side, two 16-bit pieces the cooling (p 0.4 and 0.05).
    for y in 0..GH - 1 {
      for x in 0..GW {
        let r = rng.next_u64();
        let side = (((r >> 32) * 3) >> 32) as usize; // 0, 1, 2: from the left, below, right
        let below = self.heat[(y + 1) * GW + (x + side).saturating_sub(1).min(GW - 1)];
        let cool = u8::from((r & 0xffff) < 26214) + u8::from((r >> 16) & 0xffff < 3277);
        self.heat[y * GW + x] = below.saturating_sub(cool);
      }
    }
    // where the flames are tallest over each fire, smoke and embers leave
    let burning = t < Self::BURN + 0.5;
    for [fx, fw, st, t0, _] in self.fires {
      if t < t0 + 0.4 {
        continue;
      }
      let col = (fx.clamp(0.0, 0.999) * GW as f32) as usize;
      let top_y = (0..GH).find(|&y| self.heat[y * GW + col] > 6).map_or(h, |y| y as f32 / GH as f32 * h);
      if burning && rng.random() < 6.0 * dt {
        self.smoke.push([fx * w + rng.normal() * fw * w * 0.3, top_y, 0.03 * h, 0.0, rng.uniform(2.5, 3.5)]);
      }
      if burning {
        for _ in 0..rng.poisson(12.0 * dt * st) {
          let x = fx * w + rng.normal() * fw * w * 0.4;
          let vx = rng.normal() * 0.03 * h;
          let vy = -rng.uniform(0.12, 0.3) * h;
          self.embers.push([x, top_y + 0.05 * h, vx, vy, 0.0, rng.uniform(1.0, 2.2)]);
        }
      }
    }
    for p in &mut self.smoke {
      // puffs rise, swell and thin out
      p[1] -= 0.1 * h * dt;
      p[0] += (p[3] * 1.3 + p[0]).sin() * 0.01 * h * dt;
      p[2] += 0.035 * h * dt;
      p[3] += dt;
    }
    self.smoke.retain(|p| p[3] < p[4] && p[1] + p[2] > 0.0);
    for e in &mut self.embers {
      e[2] += rng.normal() * 0.15 * h * dt; // wandering in the hot air
      e[0] += e[2] * dt;
      e[1] += e[3] * dt;
      e[4] += dt;
    }
    self.embers.retain(|e| e[4] < e[5] && e[1] > 0.0);
    if t >= Self::BURN + Self::OUT && self.heat.iter().all(|&v| v == 0) && self.smoke.is_empty() && self.embers.is_empty() {
      self.t = None;
    }
  }

  fn level(&self) -> f32 {
    let t = self.t.unwrap_or(0.0);
    if t < Self::BURN { (t / 1.2).min(1.0) } else { (1.0 - (t - Self::BURN) / Self::OUT).max(0.0) }
  }

  /// Embers [from, to) as small hot dots.
  fn draw_embers(&mut self, img: &mut Rgb, from: usize, to: usize) {
    for e in &self.embers[from..to] {
      let (x, y, age, life) = (e[0], e[1], e[4], e[5]);
      let k = (1.0 - age / life) * self.rng.uniform(0.6, 1.0);
      let r = 1.2 + 1.8 * k;
      // (PIL takes the ellipse's box as whole pixels)
      let b = [x - r, y - r, x + r, y + r].map(f32::trunc);
      draw::ellipse(img, b, [255, (150.0 + 90.0 * k) as u8, (40.0 + 60.0 * k) as u8]);
    }
  }

  /// Smoke, flames and most embers on the background (behind the person), in place.
  pub fn behind(&mut self, bg: &mut Rgb) {
    let (w, h) = (self.w, self.h);
    // the room sinks into a warm dusk, so that the fire is the light in it (on a light
    // wall, light added on top would just wash out to white)
    let f = 1.0 - 0.55 * f64::from(self.level());
    let mut dusk = [[0u8; 256]; 3];
    for (t, c) in dusk.iter_mut().zip([1.05, 0.93, 0.8]) {
      for (v, o) in t.iter_mut().enumerate() {
        *o = (v as f64 * f * c).min(255.0) as u8;
      }
    }
    bg.point(&dusk);
    // smoke: soft dark puffs, accumulated at quarter resolution
    if !self.smoke.is_empty() {
      let q = 4.0;
      self.alpha.fill([0]);
      for &[x, y, r, age, life] in &self.smoke {
        let rq = 2.max((r / q) as i32);
        let a = (170.0 * (1.0 - age / life) * (age / 0.4).min(1.0)) as u8;
        self.alpha.paste_color([a], (x / q) as i32 - rq, (y / q) as i32 - rq, &soft_disc(rq as f32));
      }
      const SMOKE: [u32; 3] = [24, 21, 20];
      self.up_smoke.run::<1>(&self.alpha, h, |y, line| {
        for (p, &a) in bg.px[y * w * 3..(y + 1) * w * 3].chunks_exact_mut(3).zip(line) {
          let m = (a + 0.5) as u32;
          if m != 0 {
            for c in 0..3 {
              p[c] = (mul255(SMOKE[c], m) + mul255(u32::from(p[c]), 255 - m)).min(255) as u8;
            }
          }
        }
      });
    }
    // flames: light, added with a glow around them (only the rows that burn)
    if let Some(r0) = (0..GH).find(|&y| self.heat[y * GW..(y + 1) * GW].iter().any(|&v| v > 2)) {
      let mut small = Rgba::new(GW, GH - r0);
      for (p, &v) in small.px.chunks_exact_mut(4).zip(&self.heat[r0 * GW..]) {
        p.copy_from_slice(&self.pal[usize::from(v.min(36))]);
      }
      small.blur(1.0);
      let mut lit = Rgb::new(GW, GH - r0); // premultiplied: light
      for (o, p) in lit.px.chunks_exact_mut(3).zip(small.px.chunks_exact(4)) {
        for c in 0..3 {
          o[c] = mul255(u32::from(p[c]), u32::from(p[3])) as u8;
        }
      }
      let mut glow = lit.clone();
      glow.blur(5.0);
      glow.point1(&self.glow_lut);
      lit.add(&glow);
      let y0 = r0 * h / GH;
      // screen: 255 - (255 - a)(255 - b)/255 = a + b - ab/255 (b = 0 leaves a as it is)
      self.up_fire.run::<3>(&lit, h - y0, |y, line| {
        let row = &mut bg.px[(y0 + y) * w * 3..(y0 + y + 1) * w * 3];
        for (p, &b) in row.iter_mut().zip(line) {
          let a = f32::from(*p);
          *p = (a + b - a * b * (1.0 / 255.0) + 0.5) as u8;
        }
      });
    }
    let n = self.embers.len();
    if n > 0 {
      self.draw_embers(bg, n / 3, n);
    }
  }

  /// The flickering firelight on the person, a few embers in front, the subtitle.
  pub fn in_front(&mut self, img: &mut Rgb) {
    let (w, h) = (self.w as f32, self.h as f32);
    let glow = f64::from(self.level() * self.rng.uniform(0.12, 0.22));
    let mut lut = [[0u8; 256]; 3];
    for (t, c) in lut.iter_mut().zip([255.0 * glow, 120.0 * glow, 30.0 * glow]) {
      // screen-blended orange
      for (v, o) in t.iter_mut().enumerate() {
        let v = v as f64;
        *o = (v + c - v * c / 255.0) as u8;
      }
    }
    img.point(&lut);
    let n = self.embers.len();
    if n > 0 {
      self.draw_embers(img, 0, n / 3);
    }
    let t = self.t.unwrap_or(0.0);
    if (1.0..Self::BURN + 0.6).contains(&t) {
      self.text.draw(img, (w - self.text_w) / 2.0, 0.86 * h, [255, 255, 255], [0, 0, 0]);
    }
  }
}

// ---------------------------------------------------------------- live backgrounds

/// Live backgrounds: menu id -> (badge, source, search for the stream when the address
/// no longer works). YouTube live streams go through yt-dlp (their ids change when a stream
/// restarts, hence the search).
pub const LIVE_BACKGROUNDS: [(&str, &str, &str, Option<&str>); 3] = [
  (
    "bg_iss",
    "ISS · NASA",
    "https://www.youtube.com/watch?v=ROboUHfPUrU",
    Some("ytsearch8:Live High-Definition Views from the International Space Station Official NASA Stream"),
  ),
  ("bg_shibuya", "Shibuya · FNN", "https://www.youtube.com/watch?v=dfVK7ld38Ys", Some("ytsearch8:FNN いまの渋谷 スクランブル交差点 ライブカメラ")),
  ("bg_abbey", "Abbey Road · EarthCam", "https://www.youtube.com/watch?v=zMCea32gpmg", Some("ytsearch8:EarthCam Live Abbey Road Crossing London")),
];

/// What a source's worker thread shares with the frame loop.
struct Feed {
  procs: Procs,
  /// the newest frame and whether the frame loop has not taken it yet; buffers are swapped
  /// in and out, never copied
  slot: Mutex<(Rgb, bool)>,
  /// a frame has come (the badge says ŽIVĚ)
  got: AtomicBool,
}

impl Feed {
  /// Hands frame over (getting an older buffer back in it), unless the source has been
  /// switched off since; false then.
  fn keep(&self, frame: &mut Rgb) -> bool {
    if self.procs.stopped() {
      return false;
    }
    let mut s = lock(&self.slot);
    std::mem::swap(&mut s.0, frame);
    s.1 = true;
    self.got.store(true, Ordering::Release);
    true
  }
}

/// A live webcam behind you instead of the room (the person mask keeps you in front):
/// the ISS, the Shibuya crossing or Abbey Road. A worker thread brings the frames: yt-dlp
/// finds the HLS address of the YouTube live stream and ffmpeg decodes it, 10 frames a
/// second, already scaled and cropped to the picture.
/// When the stream drops it tries again; until the first frame arrives your own background
/// stays. A small badge in the corner names the source. One at a time; on/off modes.
pub struct LiveBackground {
  w: usize,
  h: usize,
  source: Option<&'static str>,
  feed: Option<Arc<Feed>>,
  /// the newest frame taken from the feed
  front: Rgb,
  have: bool,
  /// frames taken so far (for the tests)
  taken: u64,
  font: Font,
  /// the badge texts of the source, connecting and live: mask and bbox
  texts: Option<[(TextMask, [f32; 4]); 2]>,
}

impl LiveBackground {
  pub const FPS: u32 = 10;

  pub fn new(w: usize, h: usize) -> LiveBackground {
    LiveBackground {
      w,
      h,
      source: None,
      feed: None,
      front: Rgb::new(w, h),
      have: false,
      taken: 0,
      font: Font::load(pround(0.03 * h as f64) as f32, &["Red Hat Display:bold", "Noto Sans:bold", "DejaVu Sans:bold"]),
      texts: None,
    }
  }

  pub fn active(&self) -> bool {
    self.source.is_some()
  }

  /// Switches to source (a LIVE_BACKGROUNDS id), or off with None. Never waits: the old
  /// source's subprocesses are killed and its thread ends by itself.
  pub fn set(&mut self, source: Option<&str>) {
    if source == self.source {
      return;
    }
    if let Some(f) = self.feed.take() {
      f.procs.stop();
    }
    (self.source, self.texts, self.have) = (None, None, false);
    let Some(want) = source else { return };
    let Some(&(id, badge, url, search)) = LIVE_BACKGROUNDS.iter().find(|b| b.0 == want) else {
      eprintln!("matrix-cam: no live background {want}");
      return;
    };
    let (w, h) = (self.w, self.h);
    let feed = Arc::new(Feed { procs: Procs::new(), slot: Mutex::new((Rgb::new(w, h), false)), got: AtomicBool::new(false) });
    let f = feed.clone();
    let spawned = std::thread::Builder::new().name("live".into()).spawn(move || run_feed(&f, id, url, search, w, h));
    if let Err(e) = spawned {
      eprintln!("matrix-cam: live background {id}: {e}");
    }
    let text = |s: String| {
      let b = self.font.bbox(&s);
      (self.font.mask(&s, 0), b)
    };
    self.texts = Some([text(format!("PŘIPOJUJI  {badge}")), text(format!("ŽIVĚ  {badge}"))]);
    self.source = Some(id);
    self.feed = Some(feed);
  }

  pub fn stop(&mut self) {
    self.set(None);
  }

  /// The newest frame of the source (w x h), None until the first one has come.
  pub fn frame(&mut self) -> Option<&Rgb> {
    if let Some(f) = &self.feed {
      let mut s = lock(&f.slot);
      if s.1 {
        std::mem::swap(&mut s.0, &mut self.front);
        s.1 = false;
        self.have = true;
        self.taken += 1;
      }
    }
    self.have.then_some(&self.front)
  }

  /// ● LIVE and the source in the top right corner; img in place.
  pub fn badge(&self, img: &mut Rgb) {
    let (Some(feed), Some(texts)) = (&self.feed, &self.texts) else { return };
    let live = feed.got.load(Ordering::Acquire);
    let (mask, [l, t, r, b]) = &texts[usize::from(live)];
    let pad = pround(0.012 * self.h as f64) as f32;
    let dot = b - t;
    let (x1, y0) = ((0.97 * self.w as f64) as i32 as f32, (0.04 * self.h as f64) as i32 as f32);
    let x0 = x1 - (r - l) - dot - 3.0 * pad;
    draw::rounded_rectangle(img, [x0, y0, x1, y0 + (b - t) + 2.0 * pad], pad, [0, 0, 0]);
    let e = [x0 + pad, y0 + pad + dot * 0.15, x0 + pad + dot * 0.7, y0 + pad + dot * 0.85].map(f32::trunc);
    draw::ellipse(img, e, if live { [230, 30, 40] } else { [150, 150, 150] });
    mask.draw(img, x0 + 2.0 * pad + dot * 0.7 - l, y0 + pad - t, [245, 245, 245], [245, 245, 245]);
  }
}

impl Drop for LiveBackground {
  fn drop(&mut self) {
    self.set(None); // its ffmpeg and yt-dlp killed
  }
}

/// A source's worker thread: frames into the feed until the source is switched off. When
/// the stream fails or drops it tries again, after 10 s, and after each failure in a row
/// twice as long (up to 5 min), so that a stream that is gone does not run yt-dlp every
/// few seconds for as long as the mode is on.
fn run_feed(feed: &Feed, id: &str, url: &str, search: Option<&str>, w: usize, h: usize) {
  const RETRY: Duration = Duration::from_secs(10);
  const MAX: Duration = Duration::from_secs(300);
  let procs = &feed.procs;
  // the video the search found when the address in LIVE_BACKGROUNDS no longer worked
  let mut found: Option<String> = None;
  let mut pause = RETRY;
  while !procs.stopped() {
    let r = stream(procs, url, search, &mut found).and_then(|addr| play(feed, &addr, w, h));
    feed.got.store(false, Ordering::Release); // the badge: connecting again
    match r {
      Ok(true) => pause = RETRY, // it played: a drop, try again soon
      Ok(false) => pause = (pause * 2).min(MAX),
      Err(e) => {
        if !procs.stopped() {
          eprintln!("matrix-cam: live background {id}: {e} (again in {} s)", pause.as_secs());
        }
        pause = (pause * 2).min(MAX);
      }
    }
    if procs.wait(pause) {
      return;
    }
  }
}

/// ffmpeg decoding the stream into raw frames, 10 a second, scaled and cropped to the
/// picture, each handed to the feed; returns when the stream ends, stalls or the source is
/// off: Ok(whether frames came).
fn play(feed: &Feed, addr: &str, w: usize, h: usize) -> Result<bool, String> {
  // No frame for this long and ffmpeg is killed: a connection that dies without an error
  // (a network change, a resume from suspend) would otherwise hold the last frame for good.
  const STALL: Duration = Duration::from_secs(30);
  let vf = format!("fps={},scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}", LiveBackground::FPS);
  // -re: frames at the stream's own pace, not each HLS segment decoded in one burst
  // (a jumpy background and CPU spikes) followed by a wait for the next one
  let mut cmd = Command::new("ffmpeg");
  cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-re", "-i", addr, "-an", "-vf", &vf]);
  cmd.args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"]).stdin(Stdio::null()).stdout(Stdio::piped());
  let mut child = feed.procs.spawn(&mut cmd)?;
  let out = child.stdout.take();
  let t0 = Instant::now();
  let last = AtomicU64::new(0); // ms after t0 of the latest frame (or the start)
  let (done, got) = (AtomicBool::new(false), AtomicBool::new(false));
  std::thread::scope(|s| {
    s.spawn(|| {
      while !done.load(Ordering::Acquire) {
        if feed.procs.wait(Duration::from_secs(1)) {
          return; // switched off: killed by stop()
        }
        let since = t0.elapsed().saturating_sub(Duration::from_millis(last.load(Ordering::Acquire)));
        if since >= STALL {
          eprintln!("matrix-cam: live background: no frame for {} s, reconnecting", since.as_secs());
          feed.procs.kill(&child);
          return;
        }
      }
    });
    if let Some(mut out) = out {
      let mut buf = Rgb::new(w, h);
      while out.read_exact(&mut buf.px).is_ok() && feed.keep(&mut buf) {
        last.store(t0.elapsed().as_millis() as u64, Ordering::Release);
        got.store(true, Ordering::Relaxed);
      }
    }
    done.store(true, Ordering::Release);
  });
  feed.procs.kill(&child);
  feed.procs.reap(&mut child, None).map(|_| got.load(Ordering::Relaxed))
}

/// The HLS address of a YouTube live stream: of the video the search found last time, if
/// there is one; of url; else of the first live result of the search (remembered in found).
fn stream(procs: &Procs, url: &str, search: Option<&str>, found: &mut Option<String>) -> Result<String, String> {
  let hls = |u: &str| {
    let mut cmd = Command::new("yt-dlp");
    cmd.args(["-q", "--no-warnings", "-g", "-f", "bv*[height<=480]/b", u]);
    let (st, out, err) = procs.run(cmd, Duration::from_secs(45))?;
    match String::from_utf8_lossy(&out).split_whitespace().next() {
      Some(a) if st.success() => Ok(a.to_string()),
      _ => Err(err.trim().lines().last().unwrap_or("no stream").to_string()),
    }
  };
  if let Some(f) = found.as_deref() {
    match hls(f) {
      Ok(a) => return Ok(a),
      Err(_) => *found = None, // gone too: start over
    }
  }
  hls(url).or_else(|e| {
    let Some(search) = search else { return Err(e) };
    let mut cmd = Command::new("yt-dlp");
    cmd.args(["--no-warnings", "--flat-playlist", "--print", "%(id)s %(live_status)s", search]);
    let (_, list, _) = procs.run(cmd, Duration::from_secs(60))?;
    for line in String::from_utf8_lossy(&list).split('\n') {
      let (vid, status) = line.split_once(' ').unwrap_or((line, ""));
      if status.trim() == "is_live" {
        let video = format!("https://www.youtube.com/watch?v={vid}");
        let a = hls(&video)?;
        *found = Some(video);
        return Ok(a);
      }
    }
    Err(e)
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::canvas::Filter;
  use crate::testkit;

  #[test]
  fn ticker_items_are_bounded() {
    let long = "é".repeat(5000);
    let items = bounded(vec![long.clone(); 50]);
    assert_eq!(items.len(), MAX_ITEMS);
    assert!(items.iter().all(|i| i.chars().count() == MAX_ITEM_CHARS && i.ends_with('…')));
    let short = "x".repeat(MAX_ITEM_CHARS);
    assert_eq!(bounded(vec![short.clone()]), [short]);
  }

  /// The Python filter's blurred background (blur_image, radius 12).
  fn blurred(img: &Rgb) -> Rgb {
    let mut s = img.reduce(4);
    s.blur(3.0);
    s.resize(img.w, img.h, Filter::Bilinear)
  }

  #[derive(Default)]
  struct Ms {
    sum: f64,
    worst: f64,
    n: u32,
  }

  impl Ms {
    fn add(&mut self, ms: f64) {
      self.sum += ms;
      self.worst = self.worst.max(ms);
      self.n += 1;
    }

    /// f() timed; its ms counted here and returned.
    fn time(&mut self, f: impl FnOnce()) -> f64 {
      let t = Instant::now();
      f();
      let ms = t.elapsed().as_secs_f64() * 1e3;
      self.add(ms);
      ms
    }

    fn report(&self, what: &str) {
      eprintln!("{what}: {:.2} ms avg, {:.2} ms worst over {} frames", self.sum / f64::from(self.n.max(1)), self.worst, self.n);
    }
  }

  #[test]
  fn unescape_and_cache_format() {
    assert_eq!(html_unescape("A&amp;R &#8211; x&nbsp;y &#x161; &bogus; &lt"), "A&R – x\u{a0}y š &bogus; <");
    assert_eq!(collapse(&html_unescape(" a&nbsp; b\n c ")), "a b c");
    assert_eq!(cache_json(1796109702.419309, &["Praha 0 °C".into(), "a \"b\"".into()]), r#"{"time": 1796109702.419309, "items": ["Praha 0 °C", "a \"b\""]}"#);
    assert_eq!(cache_json(5.0, &[]), r#"{"time": 5.0, "items": []}"#);
    assert_eq!((pround(2.5), pround(-0.4), pround(50.4), pround(21.6)), (2, 0, 50, 22));
    let pal = fire_palette();
    assert_eq!(pal[8], [120, 10, 0, 170]);
    assert_eq!(pal[36], [255, 250, 220, 255]);
  }

  /// Offline: the next try in a minute, then two, four, ... up to REFRESH; a fetch that
  /// brings items resets it (the fetch thread's results fed in by hand, no network).
  #[test]
  fn ticker_backoff() {
    let dir = std::env::temp_dir().join(format!("world-backoff-{}", std::process::id()));
    let mut t = Ticker::with_cache(320, 180, 30.0, dir.join("ticker.json"));
    assert!(t.items.is_empty() && t.fetched == 0.0);
    let mut waits = Vec::new();
    for _ in 0..6 {
      t.fetching = true;
      t.done_tx.send(None).unwrap();
      t.collect();
      assert!(!t.fetching);
      waits.push((t.retry_at - unix_now()).round());
    }
    assert_eq!(waits, [60.0, 120.0, 240.0, 480.0, 900.0, 900.0]);
    t.done_tx.send(Some((vec!["a".into()], 5.0))).unwrap();
    t.collect();
    assert_eq!((t.items.len(), t.fetched, t.retry, t.items_gen), (1, 5.0, Ticker::RETRY, 1));
  }

  /// The regexes on pages saved by curl: MATRIX_CAM_NEWS=dir with cetin.html and ppf.html.
  #[test]
  #[ignore]
  fn world_news_pages() {
    let Some(dir) = std::env::var_os("MATRIX_CAM_NEWS").map(PathBuf::from) else { return };
    let read = |f: &str| String::from_utf8_lossy(&std::fs::read(dir.join(f)).unwrap()).into_owned();
    for i in cetin_items(&read("cetin.html")).into_iter().chain(ppf_items(&read("ppf.html"))) {
      println!("{i}");
    }
  }

  /// With MATRIX_CAM_TEST_VIDEO set, every frame also into out/<name>.mp4, encoded as the
  /// Python filter's sink does (libx264, yuv420p): compared with its videos, the same
  /// artefacts on both sides.
  struct Video(Option<Child>);

  impl Video {
    fn new(name: &str, w: usize, h: usize) -> Video {
      if std::env::var_os("MATRIX_CAM_TEST_VIDEO").is_none() {
        return Video(None);
      }
      let out = testkit::out_dir(name).with_extension("mp4");
      let mut cmd = Command::new("ffmpeg");
      cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-f", "rawvideo", "-pixel_format", "rgb24"]);
      cmd.args(["-video_size", &format!("{w}x{h}"), "-framerate", "30", "-i", "-", "-pix_fmt", "yuv420p"]);
      Video(cmd.arg(&out).stdin(Stdio::piped()).spawn().ok())
    }

    fn add(&mut self, img: &Rgb) {
      if let Some(c) = &mut self.0 {
        use std::io::Write;
        c.stdin.as_mut().unwrap().write_all(&img.px).unwrap();
      }
    }
  }

  impl Drop for Video {
    fn drop(&mut self) {
      if let Some(mut c) = self.0.take() {
        drop(c.stdin.take());
        let _ = c.wait();
      }
    }
  }

  /// On fire over its whole duration on the test scene, the person over the blurred room.
  #[test]
  #[ignore]
  fn world_fire() {
    let Some(sc) = testkit::scene() else { return };
    let out = testkit::out_dir("world_fire");
    let (w, h) = sc.img.size();
    let mut video = Video::new("world_fire_video", w, h);
    let bg0 = blurred(&sc.img);
    let mut fire = OnFire::new(w, h, 30.0, Rng::new(15));
    let mut i = 0;
    let (mut all, mut step, mut behind, mut front) = (Ms::default(), Ms::default(), Ms::default(), Ms::default());
    let mut frame = Rgb::new(w, h);
    let mut bg = Rgb::new(w, h);
    // a second of the room first, as in the Python video
    for _ in 0..28 {
      bg.px.copy_from_slice(&bg0.px);
      bg.composite(&sc.img, &sc.person);
      video.add(&bg);
    }
    fire.trigger();
    while fire.active() {
      bg.px.copy_from_slice(&bg0.px);
      frame.px.copy_from_slice(&sc.img.px);
      let mut ms = step.time(|| fire.step());
      if fire.active() {
        ms += behind.time(|| fire.behind(&mut bg));
        bg.composite(&frame, &sc.person); // (the main loop's work, not the effect's)
        ms += front.time(|| fire.in_front(&mut bg));
        all.add(ms);
      } else {
        bg.composite(&frame, &sc.person);
      }
      if i % 15 == 0 {
        testkit::save(&out, i, &bg);
      }
      video.add(&bg);
      i += 1;
      assert!(i < 30 * 15, "still burning after 15 s");
    }
    eprintln!("on fire: {i} frames ({:.1} s)", i as f32 / 30.0);
    step.report("  step");
    behind.report("  behind");
    front.report("  in_front");
    all.report("on fire (step + behind + in_front)");
  }

  /// The ticker switched on for 8 s and off again, from the cache (no fetch).
  #[test]
  #[ignore]
  fn world_ticker() {
    let Some(sc) = testkit::scene() else { return };
    let out = testkit::out_dir("world_ticker");
    let (w, h) = sc.img.size();
    let real = Ticker::new(w, h, 30.0).cache.clone();
    let cache = out.join("ticker.json");
    let _ = std::fs::copy(&real, &cache);
    let mut t = Ticker::with_cache(w, h, 30.0, cache);
    t.fetched = unix_now(); // no network in this test
    eprintln!("{} items from the cache", t.items.len());
    let mut bg0 = blurred(&sc.img);
    bg0.composite(&sc.img, &sc.person);
    let (mut ms, mut first) = (Ms::default(), Ms::default());
    let mut img = Rgb::new(w, h);
    for i in 0..330 {
      t.on = (15..255).contains(&i);
      t.step();
      img.px.copy_from_slice(&bg0.px);
      if t.active() {
        let ms_now = if i == 15 { &mut first } else { &mut ms };
        ms_now.time(|| t.render(&mut img));
      }
      if i % 30 == 0 || i == 16 {
        testkit::save(&out, i, &img);
      }
    }
    first.report("ticker, first frame (strip built)");
    ms.report("ticker render");
  }

  /// The fetch thread for real: the items fetched once, the cache written as Python does.
  #[test]
  #[ignore]
  fn world_ticker_fetch() {
    let out = testkit::out_dir("world_ticker_fetch");
    let cache = out.join("ticker.json");
    let mut t = Ticker::with_cache(1280, 720, 30.0, cache.clone());
    assert!(t.items.is_empty());
    t.on = true;
    let t0 = Instant::now();
    while t.items.is_empty() && t0.elapsed() < Duration::from_secs(120) {
      t.step();
      assert!(t.fetching || !t.items.is_empty(), "the fetch failed");
      std::thread::sleep(Duration::from_millis(33));
    }
    eprintln!("fetched in {:.1} s:", t0.elapsed().as_secs_f32());
    for i in &t.items {
      eprintln!("  {i}");
    }
    assert!(t.items.len() >= 3, "{:?}", t.items);
    let (items, time) = read_cache(&cache).expect("the cache");
    assert_eq!(items, t.items);
    assert!((time - t.fetched).abs() < 1e-6);
    let raw = std::fs::read_to_string(&cache).unwrap();
    eprintln!("cache: {}...", raw.chars().take(120).collect::<String>());
    if let Some(sc) = testkit::scene() {
      let mut img = sc.img.clone();
      t.render(&mut img);
      testkit::save(&out, 0, &img);
    }
  }

  /// Processes of these process groups (pid, name) that still exist, zombies included.
  fn alive(groups: &[i32]) -> Vec<(i32, String)> {
    let mut v = Vec::new();
    for e in std::fs::read_dir("/proc").unwrap().flatten() {
      let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else { continue };
      let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else { continue };
      let (Some(a), Some(b)) = (stat.find('('), stat.rfind(')')) else { continue };
      let pgrp: i32 = stat[b + 2..].split(' ').nth(2).and_then(|s| s.parse().ok()).unwrap_or(0);
      if groups.contains(&pgrp) || groups.contains(&pid) {
        v.push((pid, stat[a + 1..b].to_string()));
      }
    }
    v
  }

  /// The ISS (a YouTube stream) for real: frames come, the badge changes, and switching
  /// off ends every process the source started.
  #[test]
  #[ignore]
  fn world_live() {
    let Some(sc) = testkit::scene() else { return };
    let out = testkit::out_dir("world_live");
    let (w, h) = sc.img.size();
    let mut live = LiveBackground::new(w, h);
    let mut groups: Vec<i32> = Vec::new();
    let note = |live: &LiveBackground, groups: &mut Vec<i32>| {
      if let Some(f) = &live.feed {
        for &p in &lock(&f.procs.ctl).pids {
          if !groups.contains(&p) {
            groups.push(p);
          }
        }
      }
    };
    let (mut ms_frame, mut ms_badge) = (Ms::default(), Ms::default());
    let mut bg = Rgb::new(w, h);
    // what the main loop does: the frame (copied) behind the person, the badge on top
    let mut poll = |live: &mut LiveBackground, ms: &mut Ms| {
      ms.time(|| {
        if let Some(f) = live.frame() {
          bg.px.copy_from_slice(&f.px);
        }
      })
    };
    let shot = |live: &LiveBackground, i: usize, ms: &mut Ms| {
      let mut img = sc.img.clone();
      if live.have {
        img.px.copy_from_slice(&live.front.px);
        img.composite(&sc.img, &sc.person);
      }
      ms.time(|| live.badge(&mut img));
      testkit::save(&out, i, &img);
    };
    // the ISS
    let t0 = Instant::now();
    live.set(Some("bg_iss"));
    let set_ms = t0.elapsed().as_secs_f64() * 1e3;
    assert!(live.active());
    shot(&live, 0, &mut ms_badge); // still connecting
    let (mut n, mut last_shot, taken0) = (0, Instant::now(), live.taken);
    while n < 3 {
      note(&live, &mut groups);
      assert!(t0.elapsed() < Duration::from_secs(150), "no ISS frames");
      std::thread::sleep(Duration::from_millis(33));
      let before = live.taken;
      poll(&mut live, &mut ms_frame);
      if before == taken0 && live.taken == taken0 + 1 {
        eprintln!("ISS after {:.1} s (set took {set_ms:.2} ms)", t0.elapsed().as_secs_f32());
      }
      if live.taken > before && last_shot.elapsed() > Duration::from_secs(1) {
        shot(&live, 2 + n, &mut ms_badge);
        (n, last_shot) = (n + 1, Instant::now());
      }
    }
    eprintln!("ISS: {} frames taken in {:.1} s", live.taken - taken0, t0.elapsed().as_secs_f32());
    note(&live, &mut groups);
    let running = alive(&groups);
    eprintln!("processes before switching off: {running:?}");
    assert!(running.iter().any(|p| p.1 == "ffmpeg"), "no ffmpeg?");
    let t1 = Instant::now();
    live.set(None);
    let off_ms = t1.elapsed().as_secs_f64() * 1e3;
    assert!(!live.active());
    while !alive(&groups).is_empty() {
      assert!(t1.elapsed() < Duration::from_secs(3), "still there: {:?}", alive(&groups));
      std::thread::sleep(Duration::from_millis(10));
    }
    eprintln!(
      "switched off in {off_ms:.2} ms; all {} process groups gone (reaped) after {:.0} ms",
      groups.len(),
      t1.elapsed().as_secs_f64() * 1e3
    );
    ms_frame.report("live frame() + copy");
    ms_badge.report("live badge");
  }
}
