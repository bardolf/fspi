//! What the main loop of the Python filter does per frame (main() in matrix-cam.py): the
//! menu commands, the modes, every effect stepped and drawn in the same order, the rain,
//! the blurred or swapped background behind the person.

use std::collections::HashMap;

use crate::canvas::{Filter, Gray, Rgb};
use crate::control::{self, Kind};
use crate::face::{FaceTrack, Head};
use crate::fx::cards::{Away, Caption, CodeState, CodeVision, DejaVu, NameTag, STAMPS, Shades, Stamp};
use crate::fx::particles::{Confetti, Fireworks, MindBlown, WORDS, WordFireworks};
use crate::fx::bush::Bush;
use crate::fx::clock::FlipClock;
use crate::fx::people::{Clones, Hallelujah, Privacy, ShipComputer, VHS, Winter, Witness};
use crate::fx::pulp::{Chapter, Pulp};
use crate::fx::space::{Crawl, Hologram, Hyperspace};
use crate::fx::world::{LIVE_BACKGROUNDS, LiveBackground, OnFire, Ticker};
use crate::fx::{Shake, tint};
use crate::rain;
use crate::rng::Rng;

/// One frame as the reader thread hands it over.
pub struct Input<'a> {
  /// the camera picture (mirrored when the mirror is on), drawn on in place: the output
  pub img: &'a mut Rgb,
  /// the person mask at model size (seg::MW x seg::MH)
  pub mask: &'a [u8],
  /// the blurred background at quarter size, when the blur is on
  pub bg: Option<&'a [u8]>,
  pub face: Option<[f32; 4]>,
}

pub struct Effects {
  w: usize,
  h: usize,
  pub modes: HashMap<&'static str, bool>,
  pub hidden: Vec<&'static str>,
  rain_behind: bool,
  params: rain::Params,
  pub st: rain::State,
  ren: rain::Renderer,
  composer: crate::img::Composer,
  track: FaceTrack,
  /// the latest person mask (model size), for commands that need the head
  last_mask: Vec<u8>,
  shake: Shake,
  code: CodeVision,
  fw: Fireworks,
  wfw: WordFireworks,
  confetti: Confetti,
  mind: MindBlown,
  stamp: Stamp,
  dejavu: DejaVu,
  away: Away,
  ship: ShipComputer,
  halo: Hallelujah,
  privacy: Privacy,
  winter: Winter,
  nametag: NameTag,
  clones: Clones,
  witness: Witness,
  vhs: VHS,
  shades: Shades,
  caption: Caption,
  ticker: Ticker,
  onfire: OnFire,
  live: LiveBackground,
  hyper: Hyperspace,
  crawl: Crawl,
  holo: Hologram,
  chapter: Chapter,
  pulp: Pulp,
  bush: Bush,
  clock: FlipClock,
}

impl Effects {
  #[allow(clippy::too_many_arguments)]
  pub fn new(w: usize, h: usize, fps: f32, font_size: usize, mut rng: Rng, blur: bool, rain_on: bool, rain_behind: bool, face: bool) -> anyhow::Result<Effects> {
    let params = rain::Params::default();
    let ren = rain::Renderer::new(w, h, font_size, &params)?;
    let st = rain::State::new(ren.rows, ren.cols, ren.n_glyphs, fps, rng.fork());
    let mut modes: HashMap<&'static str, bool> = control::MENU
      .iter()
      .filter(|m| matches!(m.2, Kind::Mode | Kind::Filter))
      .map(|m| (m.0, false))
      .collect();
    modes.insert("rain", rain_on);
    modes.insert("blur", blur);
    let hidden = if face { vec![] } else { vec!["ship"] };
    Ok(Effects {
      w,
      h,
      modes,
      hidden,
      rain_behind,
      params,
      st,
      ren,
      composer: crate::img::Composer::new(w, h, w / 4, h / 4, crate::seg::MW, crate::seg::MH),
      track: FaceTrack::new(w, h),
      last_mask: Vec::new(),
      shake: Shake::new(rng.fork()),
      code: CodeVision::new(w, h, fps, rng.fork(), 9, 4.0),
      fw: Fireworks::new(w, h, fps, rng.fork()),
      wfw: WordFireworks::new(w, h, fps, rng.fork()),
      confetti: Confetti::new(w, h, fps, rng.fork()),
      mind: MindBlown::new(w, h, fps, rng.fork()),
      stamp: Stamp::new(w, h, fps, rng.fork()),
      dejavu: DejaVu::new(w, h, fps, rng.fork()),
      away: Away::new(w, h, fps),
      ship: ShipComputer::new(w, h, fps, rng.fork()),
      halo: Hallelujah::new(w, h, fps, rng.fork()),
      privacy: Privacy::new(w, h, fps),
      winter: Winter::new(w, h, fps, rng.fork()),
      nametag: NameTag::new(w, h, fps, rng.fork()),
      clones: Clones::new(w, h, fps, rng.fork()),
      witness: Witness::new(w, h),
      vhs: VHS::new(w, h, fps, rng.fork()),
      shades: Shades::new(w, h, fps),
      caption: Caption::new(w, h, fps),
      ticker: Ticker::new(w, h, fps),
      onfire: OnFire::new(w, h, fps, rng.fork()),
      live: LiveBackground::new(w, h),
      hyper: Hyperspace::new(w, h, fps, rng.fork()),
      crawl: Crawl::new(w, h, fps, rng.fork()),
      holo: Hologram::new(w, h, fps, rng.fork()),
      chapter: Chapter::new(w, h, fps, rng.fork()),
      pulp: Pulp::new(w, h, rng.fork()),
      bush: Bush::new(w, h, fps, rng.fork()),
      clock: FlipClock::new(w, h, fps, rng.fork()),
    })
  }

  fn on(&self, id: &str) -> bool {
    self.modes.get(id).copied().unwrap_or(false)
  }

  /// Where the head is now (for a command): the face box, else the latest person mask.
  fn head_now(&self) -> Head {
    if self.last_mask.len() == crate::seg::MW * crate::seg::MH {
      let person = Gray::from_vec(crate::seg::MW, crate::seg::MH, self.last_mask.clone()).resize(self.w, self.h, Filter::Bilinear);
      self.track.head(Some(&person))
    } else {
      self.track.head(None)
    }
  }

  /// Whether the reader should detect the face in every frame (else every third): for the
  /// ship computer, the secret witness and the shades, which sit on the face.
  pub fn face_every_frame(&self) -> bool {
    self.on("ship") || self.ship.active() || self.on("witness") || self.shades.active()
  }

  /// Everything running gone at once (the modes stay switched as they are).
  pub fn stop_effects(&mut self) {
    self.st.clear();
    self.code.stop();
    self.fw.stop();
    self.wfw.stop();
    self.stamp.stop();
    self.shake.stop();
    self.dejavu.stop();
    self.away.stop(); // at once, no fade or collapse: it is the panic key
    self.ship.stop();
    self.confetti.stop();
    self.halo.stop();
    self.mind.stop();
    self.winter.stop(); // the snow and the hat gone at once
    self.nametag.stop();
    self.clones.stop();
    self.shades.stop();
    self.onfire.stop();
    self.caption.stop();
    self.hyper.stop();
    self.crawl.stop();
    self.holo.stop(); // at once, like the ship computer
    self.chapter.stop();
    self.bush.stop(); // at once: out of the hedge, the room back
  }

  /// Nobody watching (or the end): stop what runs on its own, the live background's
  /// stream; the next frame brings it back.
  pub fn idle(&mut self) {
    self.live.set(None);
  }

  /// The output frame (I420), last of all: déjà vu replays what was sent.
  pub fn output(&mut self, yuv: &mut [u8]) {
    self.dejavu.frame(yuv);
  }

  /// Applies one menu command; true when a mode changed (the menu file needs a rewrite).
  pub fn run(&mut self, cmd: &str) -> bool {
    let k = control::kind(cmd);
    if matches!(k, Some(Kind::Mode | Kind::Filter)) && !self.hidden.contains(&cmd) {
      let id = control::MENU.iter().find(|m| m.0 == cmd).unwrap().0;
      let now = !self.on(id);
      self.modes.insert(id, now);
      if id == "privacy" && now {
        self.dejavu.stop(); // it must not replay what was on screen before
      }
      if now && LIVE_BACKGROUNDS.iter().any(|b| b.0 == id) {
        // one live background at a time
        for b in LIVE_BACKGROUNDS {
          self.modes.insert(b.0, b.0 == id);
        }
      }
      return true;
    }
    match cmd {
      "downpour" => self.st.trigger_burst(),
      "code" => self.code.trigger(),
      "fireworks" => self.fw.trigger(),
      _ if WORDS.iter().any(|x| x.0 == cmd) => self.wfw.trigger(WORDS.iter().find(|x| x.0 == cmd).unwrap().1),
      _ if STAMPS.iter().any(|s| s.0 == cmd) => self.stamp.trigger(cmd),
      "dejavu" => {
        if !self.on("privacy") {
          self.dejavu.trigger();
        }
      }
      "confetti" => self.confetti.trigger(),
      "halo" => {
        let head = self.head_now();
        self.halo.trigger(head);
      }
      "clones" => self.clones.trigger(),
      "mind" => {
        let head = self.head_now();
        self.mind.trigger(head, &mut self.shake);
      }
      "nametag" => self.nametag.trigger(),
      "shades" => self.shades.trigger(),
      "caption" => self.caption.trigger(),
      "onfire" => self.onfire.trigger(),
      "hyper" => self.hyper.trigger(),
      "crawl" => self.crawl.trigger(),
      "chapter" => self.chapter.trigger(),
      "clear" => {
        self.stop_effects();
        let on: Vec<&'static str> = self.modes.iter().filter(|(id, on)| **on && control::kind(id) == Some(Kind::Mode)).map(|(id, _)| *id).collect();
        for id in &on {
          self.modes.insert(id, false); // filters stay as they are
        }
        return !on.is_empty();
      }
      _ => eprintln!("matrix-cam-rs: unknown command {cmd:?}"),
    }
    false
  }

  /// One frame: steps everything and draws the output into inp.img.
  pub fn frame(&mut self, inp: Input) {
    let (w, h) = (self.w, self.h);
    let tint_k = self.st.advance(&self.params, self.on("rain"));
    self.last_mask.clear();
    self.last_mask.extend_from_slice(inp.mask);
    self.code.step();
    self.fw.step();
    self.wfw.step();
    self.stamp.step(&mut self.shake);
    self.away.on = self.on("brb");
    self.away.step();
    self.ship.on = self.on("ship");
    self.ship.step(inp.face);
    self.track.update(inp.face);
    self.confetti.step();
    self.halo.step();
    self.mind.step(&mut self.shake);
    self.privacy.on = self.on("privacy");
    self.privacy.step();
    self.winter.on = self.on("winter");
    self.winter.step();
    self.nametag.step();
    self.clones.step();
    self.witness.on = self.on("witness");
    self.shades.step();
    self.ticker.on = self.on("ticker");
    self.ticker.step();
    self.vhs.on = self.on("vhs");
    self.onfire.step();
    self.caption.step();
    self.hyper.step(&mut self.shake);
    self.crawl.step();
    self.holo.on = self.on("holo");
    self.holo.step();
    self.chapter.step();
    self.pulp.on = self.on("pulp");
    self.pulp.step();
    self.bush.on = self.on("bush");
    self.bush.step();
    self.clock.on = self.on("clock");
    self.clock.step();

    let live_id = LIVE_BACKGROUNDS.iter().map(|b| b.0).find(|id| self.on(id));
    self.live.set(live_id);
    let has_live = self.live.frame().is_some();

    let mut fx = tint_k > 0.01 || self.st.inten.iter().any(|&v| v >= 0.004);
    if self.code.state() == CodeState::On {
      fx = false; // the whole picture is code: skip the rain work
    }
    // something to draw behind the person (and a background to draw it on)
    let behind = self.fw.active()
      || self.wfw.active()
      || self.halo.active()
      || self.winter.active()
      || self.clones.active()
      || self.onfire.active() || has_live || self.hyper.active() || self.crawl.active() || self.pulp.active() || self.clock.active() || (fx && self.rain_behind);
    let blur = inp.bg.filter(|_| self.on("blur"));
    let any = self.code.active()
      || self.fw.active()
      || self.wfw.active()
      || self.stamp.active()
      || self.confetti.active()
      || self.mind.active()
      || self.shake.active()
      || self.away.active()
      || self.ship.active()
      || self.halo.active()
      || self.privacy.active()
      || self.winter.active()
      || self.nametag.active()
      || self.clones.active()
      || self.witness.active()
      || self.vhs.active()
      || self.shades.active()
      || self.caption.active()
      || self.ticker.active()
      || self.onfire.active()
      || self.live.active()
      || self.hyper.active()
      || self.crawl.active()
      || self.holo.active()
      || self.chapter.active()
      || self.pulp.active()
      || self.bush.active()
      || self.clock.active();
    if !(fx || blur.is_some() || behind || any) {
      return;
    }
    let img = inp.img;
    if !behind && !any {
      // the fast path of the plain filter: blur (+ tint) + rain, no full-size temporaries
      if let Some(bg) = blur {
        self.composer.compose(&mut img.px, inp.mask, bg);
      }
      tint(img, tint_k);
      if fx {
        self.ren.overlay(&mut img.px, &self.st);
      }
      return;
    }
    let person = Gray::from_vec(crate::seg::MW, crate::seg::MH, inp.mask.to_vec()).resize(w, h, Filter::Bilinear);
    let head = self.track.head(Some(&person));
    // the camera as it is, for the ship computer, the clones and the bush
    let raw = (self.ship.active() || self.clones.active() || self.bush.active()).then(|| img.clone());
    if fx {
      tint(img, tint_k);
    }
    if blur.is_some() || behind {
      let mut bg = match blur {
        _ if has_live => {
          // a live webcam instead of the room
          let mut bg = self.live.frame().unwrap().clone();
          tint(&mut bg, tint_k);
          bg
        }
        Some(b) => {
          let mut bg = Rgb::from_vec(w / 4, h / 4, b.to_vec()).resize(w, h, Filter::Bilinear);
          tint(&mut bg, tint_k); // tint and blur are both linear, so the order does not matter
          bg
        }
        None => img.clone(), // blur off: a sharp background, just to draw behind the person
      };
      if self.pulp.active() {
        // the cover's art instead of the room (the rest is drawn over it)
        self.pulp.behind(&mut bg);
      }
      if self.clock.active() {
        // on the wall, behind you
        self.clock.render(&mut bg);
      }
      if fx && self.rain_behind {
        self.ren.overlay(&mut bg.px, &self.st);
      }
      if self.fw.active() {
        self.fw.render(&mut bg, 1.0);
      }
      if self.wfw.active() {
        self.wfw.night(&mut bg, 1.0);
      }
      if self.halo.active() {
        self.halo.rays(&mut bg, head);
      }
      if self.winter.active() {
        self.winter.snow_behind(&mut bg);
      }
      if self.clones.active() {
        self.clones.render(&mut bg, raw.as_ref().unwrap(), &person, &mut self.st, &self.ren);
      }
      if self.onfire.active() {
        self.onfire.behind(&mut bg);
      }
      if self.hyper.active() {
        self.hyper.behind(&mut bg, 1.0);
      }
      if self.crawl.active() {
        self.crawl.behind(&mut bg, 1.0);
        self.crawl.dim(img);
      }
      bg.composite(img, &person);
      *img = bg;
    }
    if self.bush.active() {
      // the hedge instead of the room, you backing into it
      self.bush.render(img, raw.as_ref().unwrap(), &person, head, if fx { tint_k } else { 0.0 });
    }
    if self.holo.active() {
      // you as light, the room dark
      self.holo.render(img, &person);
    }
    if self.ship.active() {
      // the head alone on the old screen, instead of the picture
      self.ship.render(img, raw.as_ref().unwrap(), Some(&person));
    }
    if self.witness.active() {
      // not on a box the detector has lost: the face may have moved out of it since
      let at = if self.track.fresh() { head } else { self.track.guess(Some(&person)) };
      self.witness.render(img, at);
    }
    if self.wfw.active() {
      // the word in front of the person
      self.wfw.light(img);
    }
    if self.halo.active() {
      self.halo.halo(img, head);
    }
    if self.winter.active() {
      self.winter.front_and_hat(img, head);
    }
    if self.onfire.active() {
      self.onfire.in_front(img);
    }
    if self.shades.active() {
      self.shades.render(img, head);
    }
    if self.mind.active() {
      self.mind.render(img);
    }
    if self.confetti.active() {
      self.confetti.render(img);
    }
    if self.nametag.active() {
      self.nametag.render(img);
    }
    if self.crawl.active() {
      self.crawl.in_front(img);
    }
    if self.ticker.active() {
      self.ticker.render(img);
    }
    if self.caption.active() {
      self.caption.render(img);
    }
    if self.live.active() {
      self.live.badge(img);
    }
    if self.hyper.active() {
      // the flashes and the tunnel light, over everything
      self.hyper.in_front(img);
    }
    if self.code.active() {
      self.code.sample(img, Some(&person));
    }
    if fx && !self.rain_behind {
      self.ren.overlay(&mut img.px, &self.st);
    }
    if self.code.active() {
      self.code.render(img);
    }
    if self.away.active() {
      self.away.render(img);
    }
    if self.chapter.active() {
      // the title card instead of the picture
      self.chapter.render(img);
    }
    if self.pulp.active() {
      // printed: everything above
      self.pulp.render(img);
    }
    if self.vhs.active() {
      // the look of everything above
      self.vhs.render(img);
    }
    if self.privacy.active() {
      // last of the picture: hides everything above, ship computer included
      self.privacy.render(img);
    }
    if self.stamp.active() {
      // on top of everything, it is a stamp on the picture
      self.stamp.render(img);
    }
    self.shake.apply(img);
  }
}
