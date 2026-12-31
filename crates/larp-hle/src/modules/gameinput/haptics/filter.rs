// VODKA Continued, 2026-12-27. Share Normal's DualSense filter and timing with Native.
// Chris346logo/dualsense-ps5-parity 1.3 (GPL-3.0-or-later) via skuzadev.
// https://git.gtahub.st/ClemEsBot1/vodka-continued/commit/fb5e9039b0ba4ff4da8501c2b15316e16f7d60b0
/// Filter length: a Kaiser-windowed sinc (beta 5) cut at 1.3 kHz, 385 taps
/// at 48 kHz (4 ms delay). Flat to 1.1 kHz (-1.2 dB at 1.2 kHz), and at
/// least 53 dB down from 1.5 kHz on, where the pad's 3 kHz would fold it.
const TAPS: usize = 385;
const CUTOFF_HZ: f64 = 1300.0;
const BETA: f64 = 5.0;
/// 48 kHz to the pad's 3 kHz.
#[cfg(test)]
const STEP: usize = 16;

static FILTER: LazyLock<[f32; TAPS]> = LazyLock::new(|| {
    // The zeroth-order modified Bessel function of the first kind.
    let i0 = |x: f64| {
        let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
        while term > 1e-12 * sum {
            term *= (x / (2.0 * k)).powi(2);
            sum += term;
            k += 1.0;
        }
        sum
    };
    let middle = (TAPS - 1) as f64 / 2.0;
    let cut = 2.0 * CUTOFF_HZ / f64::from(RATE);
    let taps: Vec<f64> = (0..TAPS)
        .map(|n| {
            let m = n as f64 - middle;
            let sinc = if m == 0.0 { 1.0 } else { (std::f64::consts::PI * cut * m).sin() / (std::f64::consts::PI * cut * m) };
            let r = m / middle;
            sinc * i0(BETA * (1.0 - r * r).sqrt()) / i0(BETA)
        })
        .collect();
    let sum: f64 = taps.iter().sum();
    std::array::from_fn(|n| (taps[n] / sum) as f32)
});

/// One stream's way to the pad: per channel, low-passed ([`FILTER`]), played
/// as the pad's actuators are felt and not heard ([`Felt`]), and held below
/// full without cutting the waves' tops off ([`Limit`]).
struct Band {
    /// Each channel's last [`TAPS`] samples, twice over (a window is then
    /// one slice, oldest first).
    history: Box<[[f32; 2 * TAPS]; 2]>,
    at: usize,
    felt: Box<[Felt; 2]>,
    limit: Box<[Limit<3>; 2]>,
    /// Holds what the low part, made fuller, and a hit come to together.
    last: Box<[Limit<1>; 2]>,
    rumble: rumble::Rumble,
}

impl Band {
    fn new() -> Band {
        Band {
            history: Box::new([[0.0; 2 * TAPS]; 2]),
            at: 0,
            felt: Box::new([Felt::new(), Felt::new()]),
            limit: Box::new([Limit::new(LIMIT), Limit::new(LIMIT)]),
            last: Box::new([Limit::new(LAST_LIMIT), Limit::new(LAST_LIMIT)]),
            rumble: Default::default(),
        }
    }

    /// The pad's sample for the next stream frame.
    fn push(&mut self, frame: [f32; 2]) -> [f32; 2] {
        for (history, x) in self.history.iter_mut().zip(frame) {
            // Louder than this is held at full all the same.
            let x = if x.is_finite() { x.clamp(-1000.0, 1000.0) } else { 0.0 };
            history[self.at] = x;
            history[self.at + TAPS] = x;
        }
        self.at = (self.at + 1) % TAPS;
        let at = self.at;
        let motors = self.rumble.next();
        let mut out = [0.0; 2];
        for (channel, out) in out.iter_mut().enumerate() {
            let below = dot(&self.history[channel][at..at + TAPS], &FILTER[..]);
            let [low, engine, hit] = self.felt[channel].push(below);
            let ([low, engine, hit], gain) = self.limit[channel].push([low + motors[channel], engine, hit]);
            let ([sum], _) = self.last[channel].push([fuller(low, gain) + engine + hit]);
            // The limits keep it below full; this only for their last rounding.
            *out = sum.clamp(-1.0, 1.0);
        }
        out
    }

    fn reset(&mut self) {
        *self = Band::new();
    }

    /// Whether the motors are to be heard of, with or without haptics.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn rumbling(&self) -> bool {
        self.rumble.playing()
    }
}

/// Where the haptics split in two. Below, what the actuators play is felt
/// more than heard, and goes as it is. Above, a steady sound (an engine, as
/// the title's engine haptics are its sound) makes the actuators sound like a
/// small speaker: it is played as a rumble ([`RUMBLE_HZ`]) as strong as it
/// was, its level and pitch followed. A hit (a crash, a shot, a curb) above
/// the split goes as it is, sharp.
const SPLIT_HZ: f64 = 200.0;
/// The rumble's frequency, from the low end to the high end of [`PITCH_HZ`],
/// the pitch of the sound above the split.
const RUMBLE_HZ: [f64; 2] = [55.0, 110.0];
const PITCH_HZ: [f64; 2] = [200.0, 1300.0];
/// Above the split, a hit: the level over [`FAST_S`] this many times the
/// level over [`SLOW_S`]: from the first on, wholly from the second.
const HIT_RATIO: [f64; 2] = [1.6, 3.0];
const FAST_S: f64 = 0.003;
const SLOW_S: f64 = 0.12;
/// The rumble's level follows over this long, its pitch over the second.
const LEVEL_S: f64 = 0.015;
const PITCH_S: f64 = 0.04;
/// A hit passes for this long after it is no longer told (its body).
const HIT_S: f64 = 0.06;
/// The sound is this far behind its measure (2 ms), so that a hit passes
/// from its very start.
const AHEAD: usize = 96;

/// The part of the way to a new value a one-pole filter goes each sample, for
/// a time constant of `seconds`.
fn pole(seconds: f64) -> f64 {
    1.0 - (-1.0 / (f64::from(RATE) * seconds)).exp()
}

/// A first- or second-order filter section (transposed direct form II).
#[derive(Clone, Copy)]
struct Section {
    b: [f64; 3],
    a: [f64; 2],
    s: [f64; 2],
}

impl Section {
    /// The halves of a fifth-order Butterworth split at [`SPLIT_HZ`]
    /// (bilinear, prewarped): the low and the high part. Together they are
    /// all-pass (a hit passes whole), and their powers add up to the input's
    /// at every frequency (the rumble is as strong as what it replaces).
    /// 30 dB an octave: an octave below, a tenth of a percent is the rumble's.
    fn split() -> ([Section; 3], [Section; 3]) {
        let k = (std::f64::consts::PI * SPLIT_HZ / f64::from(RATE)).tan();
        let section = |b: [f64; 3], a: [f64; 2]| Section { b, a, s: [0.0; 2] };
        let one = 1.0 / (1.0 + k);
        let first = |b: [f64; 3]| section(b, [(k - 1.0) * one, 0.0]);
        // The pole pairs at 36 and 72 degrees from the real axis.
        let pair = |q: f64, high: bool| {
            let n = 1.0 / (1.0 + k / q + k * k);
            let b = if high { [n, -2.0 * n, n] } else { [k * k * n, 2.0 * k * k * n, k * k * n] };
            section(b, [2.0 * (k * k - 1.0) * n, (1.0 - k / q + k * k) * n])
        };
        let q = [1.0 / (2.0 * 36f64.to_radians().cos()), 1.0 / (2.0 * 72f64.to_radians().cos())];
        (
            [first([k * one, k * one, 0.0]), pair(q[0], false), pair(q[1], false)],
            [first([one, -one, 0.0]), pair(q[0], true), pair(q[1], true)],
        )
    }

    /// `x` through both sections of a half.
    fn both(half: &mut [Section; 3], x: f64) -> f64 {
        half.iter_mut().fold(x, |x, section| section.run(x))
    }

    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.s[0];
        self.s[0] = self.b[1] * x - self.a[0] * y + self.s[1];
        self.s[1] = self.b[2] * x - self.a[1] * y;
        // No denormals once the sound is over.
        if y.abs() < 1e-30 && self.s[0].abs() < 1e-30 {
            self.s = [0.0; 2];
        }
        y
    }
}

/// One channel's haptics, as the actuators are felt and not heard: see
/// [`SPLIT_HZ`].
struct Felt {
    low: [Section; 3],
    high: [Section; 3],
    /// The upper part's power over [`FAST_S`], [`SLOW_S`] and [`LEVEL_S`],
    /// and how often it crosses zero.
    fast: f64,
    slow: f64,
    level: f64,
    crossings: f64,
    last: f64,
    /// How much of the upper part is a hit, 0 to 1.
    hit: f64,
    /// The rumble's phase, in turns.
    phase: f64,
    /// The low and the high part, [`AHEAD`] samples late.
    late: [[f64; 2]; AHEAD],
    at: usize,
}

impl Felt {
    fn new() -> Felt {
        let (low, high) = Section::split();
        Felt {
            low,
            high,
            fast: 0.0,
            slow: 0.0,
            level: 0.0,
            crossings: 0.0,
            last: 0.0,
            hit: 0.0,
            phase: 0.0,
            late: [[0.0; 2]; AHEAD],
            at: 0,
        }
    }

    /// The low part, the steady upper part as a rumble, and the hits.
    fn push(&mut self, x: f32) -> [f32; 3] {
        static POLES: LazyLock<[f64; 5]> =
            LazyLock::new(|| [pole(FAST_S), pole(SLOW_S), pole(LEVEL_S), pole(PITCH_S), 1.0 - pole(HIT_S)]);
        let [fast, slow, level, pitch, hold] = *POLES;
        let x = f64::from(x);
        let (low, high) = (Section::both(&mut self.low, x), Section::both(&mut self.high, x));
        let power = high * high;
        self.fast += (power - self.fast) * fast;
        self.slow += (power - self.slow) * slow;
        self.level += (power - self.level) * level;
        let crossed = (high > 0.0) != (self.last > 0.0) && high != 0.0;
        self.crossings += (f64::from(u8::from(crossed)) - self.crossings) * pitch;
        self.last = high;
        let ratio = if self.slow > 1e-18 { (self.fast / self.slow).sqrt() } else { 0.0 };
        let t = ((ratio - HIT_RATIO[0]) / (HIT_RATIO[1] - HIT_RATIO[0])).clamp(0.0, 1.0);
        self.hit = (t * t * (3.0 - 2.0 * t)).max(self.hit * hold);
        if self.hit < 1e-9 {
            self.hit = 0.0;
        }
        if self.fast < 1e-30 && self.slow < 1e-30 && self.level < 1e-30 {
            (self.fast, self.slow, self.level) = (0.0, 0.0, 0.0);
        }
        let [low, high] = std::mem::replace(&mut self.late[self.at], [low, high]);
        self.at = (self.at + 1) % AHEAD;
        // Two crossings a wave.
        let heard = self.crossings * f64::from(RATE) / 2.0;
        let along = ((heard - PITCH_HZ[0]) / (PITCH_HZ[1] - PITCH_HZ[0])).clamp(0.0, 1.0);
        self.phase = (self.phase + (RUMBLE_HZ[0] + along * (RUMBLE_HZ[1] - RUMBLE_HZ[0])) / f64::from(RATE)).fract();
        // A sine's power is half its peak's square.
        let rumble = (2.0 * self.level).sqrt() * (std::f64::consts::TAU * self.phase).sin();
        // The hit and the rumble are apart: their powers add up.
        [low as f32, ((1.0 - self.hit).sqrt() * rumble) as f32, (self.hit.sqrt() * high) as f32]
    }
}

/// Up to the first the haptics go as they are; above, the limit bends them
/// towards the second, just below full, which they never pass.
const LIMIT: [f32; 2] = [0.8, 0.98];
/// The same after [`fuller`], whose waves are at full already.
const LAST_LIMIT: [f32; 2] = [0.95, 0.995];
/// The limit's gain at which [`fuller`] is wholly on: 3 dB past full.
const FULL_FROM: f32 = 0.7;
/// The limit sees this far ahead (1 ms) and turns down within it. It keeps
/// its level for the second time (a slow wave's whole period, so that it
/// does not turn up and down within one), then turns up over the third.
const LOOK: usize = 48;
const LIMIT_HOLD_S: f64 = 0.03;
const LIMIT_UP_S: f64 = 0.08;

/// Holds a channel below full by turning it down as a whole, as far as its
/// loudest part ahead needs: the waves keep their shape, where cutting off
/// their tops (the title's +20 dB often goes past full) made a buzz the
/// actuators played out loud.
struct Limit<const N: usize> {
    knee: f32,
    top: f32,
    /// The parts of the sound, turned down together by what their sum needs.
    late: [[f32; N]; LOOK],
    needs: [f32; LOOK],
    at: usize,
    gain: f32,
    /// Samples left before it may turn up.
    held: u32,
}

impl<const N: usize> Limit<N> {
    fn new([knee, top]: [f32; 2]) -> Self {
        Limit { knee, top, late: [[0.0; N]; LOOK], needs: [1.0; LOOK], at: 0, gain: 1.0, held: 0 }
    }

    /// `level` bent above the knee: the same slope there, and below 1.
    fn bent(&self, level: f32) -> f32 {
        if level <= self.knee {
            return level;
        }
        self.knee + (self.top - self.knee) * ((level - self.knee) / (self.top - self.knee)).tanh()
    }

    /// The parts, held below full, and by how much.
    fn push(&mut self, x: [f32; N]) -> ([f32; N], f32) {
        static UP: LazyLock<f32> = LazyLock::new(|| pole(LIMIT_UP_S) as f32);
        const DOWN: f32 = 8.0 / LOOK as f32;
        const HOLD: u32 = (LIMIT_HOLD_S * RATE as f64) as u32;
        let level = x.iter().sum::<f32>().abs();
        let need = if level > self.knee { self.bent(level) / level } else { 1.0 };
        let want = self.needs.iter().fold(need, |a, &b| a.min(b));
        let out = std::mem::replace(&mut self.late[self.at], x);
        self.needs[self.at] = need;
        self.at = (self.at + 1) % LOOK;
        if want < self.gain {
            self.gain += (want - self.gain) * DOWN;
            self.held = HOLD;
        } else if want < self.gain * 1.02 {
            self.held = HOLD;
        } else if self.held > 0 {
            self.held -= 1;
        } else {
            self.gain += (want - self.gain) * *UP;
        }
        (out.map(|x| x * self.gain), self.gain)
    }
}

/// The low part `x`, which the limit turned down to `gain`, as strong as a
/// wave can be that stays below full: rounder at the top, which gives a tone
/// 15% more than its own full. The PS5 cuts the tops off there, which is as
/// much and a little more, and buzzes. Below full nothing is changed.
fn fuller(x: f32, gain: f32) -> f32 {
    let part = ((1.0 - gain) / (1.0 - FULL_FROM)).clamp(0.0, 1.0);
    let x = x.clamp(-1.0, 1.0);
    // The sine's third harmonic, a sixth of it, taken off its top.
    let round = 3f32.sqrt() * (x - 4.0 / 9.0 * x * x * x);
    x + (round - x) * part
}

/// `a . b`, in eight lanes (vectorised).
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut lanes = [0f32; 8];
    let (a8, b8) = (a.chunks_exact(8), b.chunks_exact(8));
    let tail: f32 = a8.remainder().iter().zip(b8.remainder()).map(|(x, y)| x * y).sum();
    for (x, y) in a8.zip(b8) {
        for i in 0..8 {
            lanes[i] += x[i] * y[i];
        }
    }
    lanes.iter().sum::<f32>() + tail
}

/// A sound starts playing once this much of it is queued (16 ms; the
/// mixer's frames come in bursts, and the endpoint's queue rides them
/// out), or its first frame has waited as long (a shorter sound).
const START: usize = 768;
const START_WAIT: Duration = Duration::from_millis(16);
/// The endpoint is kept at most this full (24 ms).
const TARGET: u32 = 1152;
/// More than this queued in all (60 ms: the mixer's clock well ahead of
/// the pad's) goes back to [`START`], the oldest frames dropped.
const MOST: usize = 2880;
/// Once the queue is empty, the endpoint is kept from running dry with
/// silence (above 3 ms, topped up by 2 ms), which also plays out the
/// filter's tail...
const LOW: u32 = 144;
const TOP_UP: u32 = 96;
/// ...until this much silence (50 ms): the sound is over.
const QUIET: usize = 2400;
/// One stream's way to the endpoint: a sound starts once [`START`] of it
/// is queued (or its first frame has waited [`START_WAIT`]) and ends after
/// [`QUIET`] frames with nothing from it.
#[derive(Default)]
struct Stream {
    playing: bool,
    waiting: Option<Instant>,
    quiet: usize,
}

impl Stream {
    /// Whether to take its frames now, with `queued` of them waiting.
    fn ready(&mut self, queued: usize) -> bool {
        if self.playing {
            return true;
        }
        if queued == 0 {
            self.waiting = None;
            return false;
        }
        let since = *self.waiting.get_or_insert_with(Instant::now);
        if queued < START && since.elapsed() < START_WAIT {
            return false;
        }
        *self = Stream { playing: true, waiting: None, quiet: 0 };
        true
    }

    /// After `n` frames went out, `real` of them its own: false once the
    /// sound is over.
    fn played(&mut self, n: usize, real: usize) -> bool {
        self.quiet = if real > 0 { 0 } else { self.quiet + n };
        if self.quiet >= QUIET {
            self.playing = false;
        }
        self.playing
    }
}

/// The oldest frames to drop from `queued` when it and the endpoint's
/// `padding` together pass [`MOST`] (the mixer's clock ahead of the
/// pad's): back to [`START`].
fn excess(queued: usize, padding: u32) -> usize {
    let total = queued + padding as usize;
    if total > MOST { (total - START).min(queued) } else { 0 }
}
