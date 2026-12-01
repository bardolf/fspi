//! A small xoshiro256** generator with what the rain needs (numpy's Generator in the
//! Python filter): uniform floats, integers below n, Poisson counts.

pub struct Rng([u64; 4]);

impl Rng {
  pub fn new(seed: u64) -> Rng {
    let mut z = seed;
    let mut next = || {
      z = z.wrapping_add(0x9E37_79B9_7F4A_7C15); // splitmix64 to spread the seed
      let mut x = z;
      x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
      x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
      x ^ (x >> 31)
    };
    Rng([next(), next(), next(), next()])
  }

  pub fn from_time() -> Rng {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    Rng::new(t.as_nanos() as u64 ^ u64::from(std::process::id()))
  }

  pub fn next_u64(&mut self) -> u64 {
    let s = &mut self.0;
    let r = s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
    let t = s[1] << 17;
    s[2] ^= s[0];
    s[3] ^= s[1];
    s[1] ^= s[2];
    s[0] ^= s[3];
    s[2] ^= t;
    s[3] = s[3].rotate_left(45);
    r
  }

  /// Uniform in [0, 1).
  pub fn f32(&mut self) -> f32 {
    (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
  }

  pub fn uniform(&mut self, a: f32, b: f32) -> f32 {
    a + (b - a) * self.f32()
  }

  /// Uniform in [0, n).
  pub fn below(&mut self, n: usize) -> usize {
    (((self.next_u64() >> 32) * n as u64) >> 32) as usize
  }

  /// Uniform in [lo, hi).
  pub fn range(&mut self, lo: usize, hi: usize) -> usize {
    lo + self.below(hi - lo)
  }

  /// numpy's rng.random(): uniform in [0, 1).
  pub fn random(&mut self) -> f32 {
    self.f32()
  }

  /// Standard normal (Box-Muller); rng.normal(mu, sigma) is mu + sigma * this.
  pub fn normal(&mut self) -> f32 {
    let u1 = (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64;
    let u2 = (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64;
    ((-2.0 * (1.0 - u1).ln()).sqrt() * (std::f64::consts::TAU * u2).cos()) as f32
  }

  /// numpy's rng.integers(lo, hi): uniform in [lo, hi) (hi > lo), signed.
  pub fn integers(&mut self, lo: i32, hi: i32) -> i32 {
    lo + self.below((hi - lo).max(1) as usize) as i32
  }

  /// One of the items (rng.choice).
  pub fn choice<'a, T>(&mut self, items: &'a [T]) -> &'a T {
    &items[self.below(items.len())]
  }

  /// Another generator from this one (each effect gets its own stream).
  pub fn fork(&mut self) -> Rng {
    Rng::new(self.next_u64())
  }

  /// Poisson-distributed count with mean lam (Knuth; lam stays around 1 here).
  pub fn poisson(&mut self, lam: f32) -> u32 {
    if lam <= 0.0 {
      return 0;
    }
    let l = (-lam).exp();
    let (mut k, mut p) = (0, 1.0);
    loop {
      p *= self.f32();
      if p <= l {
        return k;
      }
      k += 1;
    }
  }
}
