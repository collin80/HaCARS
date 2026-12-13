//! The engine's sound, made live from its revs and throttle instead of played
//! from a recording.
//!
//! Each firing is a pulse let into the exhaust. Revs change how often the pulses
//! come, but not what the pipes and the body ring at, which is what stretching a
//! recording gets wrong. More throttle makes the pulses sharper and louder.

use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use bevy::audio::{ChannelCount, Decodable, Sample, SampleRate, Source};
use bevy::prelude::*;

/// What most sound devices run at, so it's rarely converted.
const RATE: SampleRate = SampleRate::new(48_000).unwrap();
const DT: f32 = 1.0 / RATE.get() as f32;

/// How loud each cylinder is, and how late it fires, in cylinder turns. No two are
/// quite the same, which gives a real engine its burble below the firing note.
const CYLINDERS: [(f32, f32); 4] = [(1.0, 0.0), (0.84, 0.025), (0.95, -0.015), (0.78, 0.02)];

/// What rings in the exhaust and body: frequency, loudness and sharpness (Q).
const MODES: [(f32, f32, f32); 6] =
    [(92.0, 1.0, 2.0), (185.0, 1.1, 3.0), (340.0, 0.9, 3.5), (610.0, 1.0, 4.0), (1150.0, 1.0, 4.0), (2100.0, 0.8, 3.0)];

/// What the engine is doing: set by the game, read by the sound thread. The clones
/// share their values.
#[derive(Clone, Debug)]
pub struct Controls(Arc<[AtomicU32; 2]>);

impl Controls {
    pub fn new(rpm: f32, throttle: f32) -> Self {
        Self(Arc::new([AtomicU32::new(rpm.to_bits()), AtomicU32::new(throttle.to_bits())]))
    }

    /// `throttle` is 0 to 1.
    pub fn set(&self, rpm: f32, throttle: f32) {
        self.0[0].store(rpm.to_bits(), Relaxed);
        self.0[1].store(throttle.to_bits(), Relaxed);
    }

    fn get(&self) -> (f32, f32) {
        let [rpm, throttle] = &*self.0;
        (
            f32::from_bits(rpm.load(Relaxed)).clamp(100.0, 12_000.0),
            f32::from_bits(throttle.load(Relaxed)).clamp(0.0, 1.0),
        )
    }
}

/// A running engine, for an `AudioPlayer`. It never ends, so it must be played with
/// `PlaybackSettings::ONCE`: `LOOP` would first try to record it to the end.
#[derive(Asset, TypePath, Clone, Debug)]
pub struct EngineSound(pub Controls);

impl Decodable for EngineSound {
    type Decoder = Synth;

    fn decoder(&self) -> Synth {
        Synth::new(self.0.clone())
    }
}

/// A filter that lets one frequency through.
#[derive(Clone, Debug)]
struct Ring {
    b: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Ring {
    fn new(hz: f32, loud: f32, q: f32) -> Self {
        let w = TAU * hz * DT;
        let alpha = w.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self { b: loud * alpha / a0, a1: -2.0 * w.cos() / a0, a2: (1.0 - alpha) / a0, z1: 0.0, z2: 0.0 }
    }

    fn step(&mut self, x: f32) -> f32 {
        let y = self.b * x + self.z1;
        self.z1 = self.z2 - self.a1 * y;
        self.z2 = -self.b * x - self.a2 * y;
        y
    }
}

/// How far a one-pole filter goes towards its input in one sample.
fn toward(seconds: f32) -> f32 {
    1.0 - (-DT / seconds).exp()
}

/// Makes the samples, on the sound thread.
#[derive(Clone, Debug)]
pub struct Synth {
    controls: Controls,
    rpm: f32,
    throttle: f32,
    /// Where the engine is in its cycle, in firings. A new cycle starts just below 0.
    turn: f32,
    /// The cylinder that fires next.
    next: usize,
    /// The part of the last pulse that belongs to this sample, as it fell between two.
    carry: f32,
    /// Two filters that give a pulse its shape.
    pulse: [f32; 2],
    /// The gas rushing after a pulse.
    rush: f32,
    hiss: f32,
    rings: Vec<Ring>,
    low: [f32; 2],
    dice: u32,
}

impl Synth {
    fn new(controls: Controls) -> Self {
        let (rpm, throttle) = controls.get();
        Self {
            controls,
            rpm,
            throttle,
            turn: 0.0,
            next: 0,
            carry: 0.0,
            pulse: [0.0; 2],
            rush: 0.0,
            hiss: 0.0,
            rings: MODES.map(|(hz, loud, q)| Ring::new(hz, loud, q)).to_vec(),
            low: [0.0; 2],
            dice: 0x9E37_79B9,
        }
    }

    /// -1 to 1 (xorshift).
    fn roll(&mut self) -> f32 {
        self.dice ^= self.dice << 13;
        self.dice ^= self.dice >> 17;
        self.dice ^= self.dice << 5;
        self.dice as f32 / u32::MAX as f32 * 2.0 - 1.0
    }

    /// The pulse let out in this sample, if a cylinder fires.
    fn fire(&mut self) -> f32 {
        let step = self.rpm / 30.0 * DT; // two firings to a turn
        self.turn += step;
        let mut out = std::mem::take(&mut self.carry);
        let (loud, late) = CYLINDERS[self.next];
        let due = self.next as f32 + 0.5 + late;
        if self.turn >= due {
            // Idling is uneven; revs and load smooth it out.
            let uneven = 0.05 + 0.12 * (1.0 - self.throttle) * (900.0 / self.rpm).min(1.0);
            let size = loud * (1.0 + uneven * self.roll());
            // Split between two samples, or high revs would sound rough.
            let ago = ((self.turn - due) / step).clamp(0.0, 1.0);
            out += size * ago;
            self.carry = size * (1.0 - ago);
            self.rush += size;
            self.next += 1;
            if self.next == CYLINDERS.len() {
                self.next = 0;
                self.turn -= CYLINDERS.len() as f32;
            }
        }
        out
    }

    fn sample(&mut self) -> f32 {
        // Glide, as the game only says something new once a frame.
        let (rpm, throttle) = self.controls.get();
        self.rpm += (rpm - self.rpm) * toward(0.035);
        self.throttle += (throttle - self.throttle) * toward(0.05);
        let load = self.throttle;

        // Pulses, with the same energy a second however fast they come.
        let often = (1000.0 / self.rpm).sqrt();
        let fired = self.fire() * often;
        let k = toward(0.0005 - 0.00034 * load);
        self.pulse[0] += k * (fired / DT * 0.001 - self.pulse[0]);
        self.pulse[1] += k * (self.pulse[0] - self.pulse[1]);

        self.rush -= self.rush * toward(0.004);
        let noise = self.roll();
        self.hiss += (noise - self.hiss) * toward(0.00007);
        let hiss = self.hiss * self.rush * often * (0.10 + 0.25 * load);

        let x = self.pulse[1] + hiss;
        let rung: f32 = self.rings.iter_mut().map(|r| r.step(x)).sum();
        let mut y = rung + 0.25 * x;
        // Small speakers can't play the lowest part. It would only use up the loudness.
        for low in &mut self.low {
            *low += (y - *low) * toward(1.0 / (TAU * 70.0));
            y -= *low;
        }
        // Load also pushes it into a growl.
        let loud = 0.40 + 0.45 * load + 0.15 * (self.rpm / 6000.0).min(1.0);
        loud * (y * (3.2 + 0.8 * load)).tanh()
    }
}

impl Iterator for Synth {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        Some(self.sample())
    }
}

impl Source for Synth {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        ChannelCount::MIN
    }

    fn sample_rate(&self) -> SampleRate {
        RATE
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: usize = RATE.get() as usize;

    /// Two seconds of a steady engine, once it has settled.
    fn steady(rpm: f32, throttle: f32) -> Vec<f32> {
        Synth::new(Controls::new(rpm, throttle)).skip(SECOND / 2).take(2 * SECOND).collect()
    }

    fn loudness(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn never_silent_and_never_clipped() {
        for rpm in (750..=6500).step_by(250) {
            let [coasting, pulling] = [0.0, 1.0].map(|throttle| {
                let s = steady(rpm as f32, throttle);
                assert!(s.iter().all(|s| s.abs() <= 1.0), "clipped at {rpm}");
                loudness(&s)
            });
            assert!(coasting > 0.04, "{coasting} at {rpm}");
            assert!(pulling > 1.3 * coasting, "{pulling} under load, {coasting} without, at {rpm}");
        }
    }

    #[test]
    fn fires_twice_a_turn() {
        for rpm in [750.0, 1000.0, 3333.0, 6500.0] {
            let mut synth = Synth::new(Controls::new(rpm, 0.5));
            let mut fired = 0;
            for _ in 0..10 * SECOND {
                let before = synth.next;
                synth.sample();
                fired += usize::from(synth.next != before);
            }
            let expected = rpm / 30.0 * 10.0;
            assert!((fired as f32 - expected).abs() <= 3.0, "{fired} firings at {rpm}, not {expected}");
        }
    }

    /// A gear change or a new car on camera must not click.
    #[test]
    fn a_jump_in_revs_glides() {
        let biggest_step = |s: &[f32]| s.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        let usual = biggest_step(&steady(5000.0, 1.0)).max(biggest_step(&steady(1500.0, 1.0)));
        let controls = Controls::new(5000.0, 1.0);
        let mut synth = Synth::new(controls.clone());
        synth.by_ref().take(SECOND).for_each(drop);
        controls.set(1500.0, 0.0);
        let after: Vec<f32> = synth.take(SECOND).collect();
        assert!(biggest_step(&after) < 1.3 * usual);
    }

    /// For listening to and tuning it without driving. It writes idle, a pull through
    /// the gears to the redline, and coasting down to `HACARS_ENGINE_WAV`.
    #[test]
    #[ignore = "writes a file to listen to"]
    fn engine_wav() {
        let path = std::env::var("HACARS_ENGINE_WAV").expect("set HACARS_ENGINE_WAV to the file to write");
        // Seconds, then rpm and throttle at the start and end.
        let parts = [
            (2.0, (750.0, 0.0), (750.0, 0.0)),
            (6.0, (750.0, 1.0), (6500.0, 1.0)),
            (3.0, (4200.0, 1.0), (6500.0, 1.0)),
            (3.0, (4600.0, 0.3), (4600.0, 0.3)),
            (5.0, (4600.0, 0.0), (750.0, 0.0)),
            (2.0, (750.0, 0.0), (750.0, 0.0)),
        ];
        let controls = Controls::new(750.0, 0.0);
        let mut synth = Synth::new(controls.clone());
        let mut data = Vec::new();
        for (seconds, from, to) in parts {
            let frames = (seconds * 60.0) as usize;
            for frame in 0..frames {
                let t = frame as f32 / frames as f32;
                controls.set(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
                for s in synth.by_ref().take(SECOND / 60) {
                    data.extend(((s * 32767.0) as i16).to_le_bytes());
                }
            }
        }
        let rate = RATE.get();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1u16, 1].map(u16::to_le_bytes).concat());
        wav.extend([rate, rate * 2].map(u32::to_le_bytes).concat());
        wav.extend([2u16, 16].map(u16::to_le_bytes).concat());
        wav.extend(b"data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(data);
        std::fs::write(path, wav).unwrap();
    }
}
