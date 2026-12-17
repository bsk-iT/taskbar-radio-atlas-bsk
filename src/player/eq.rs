//! Preset EQ (F12 spike conclusion in `docs/spikes/eq.md`): a short biquad chain applied to the
//! decoded PCM inside `Speaker::write`, before the WASAPI render buffer. Pure DSP — no COM —
//! so the whole chain is unit-testable in CI. Three presets only; no 15-band graph.

use super::output::Format;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EqPreset {
    Flat,
    Bass,
    Vocal,
}

impl EqPreset {
    pub fn id(self) -> u8 {
        match self {
            Self::Flat => 0,
            Self::Bass => 1,
            Self::Vocal => 2,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Bass,
            2 => Self::Vocal,
            _ => Self::Flat,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Flat => "flat",
            Self::Bass => "bass",
            Self::Vocal => "vocal",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "flat" => Some(Self::Flat),
            "bass" => Some(Self::Bass),
            "vocal" => Some(Self::Vocal),
            _ => None,
        }
    }

    fn sections(self, rate: f32) -> Vec<Biquad> {
        match self {
            Self::Flat => Vec::new(),
            Self::Bass => vec![Biquad::lowshelf(120.0, 6.0, 0.707, rate)],
            Self::Vocal => vec![Biquad::peaking(2_500.0, 4.0, 1.0, rate), Biquad::peaking(5_000.0, 2.0, 1.0, rate)],
        }
    }
}

/// One RBJ biquad, coefficients normalized so a0 = 1.
#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Biquad {
    fn peaking(freq: f32, gain_db: f32, q: f32, rate: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w = 2.0 * std::f32::consts::PI * freq / rate;
        let alpha = w.sin() / (2.0 * q);
        let cos = w.cos();
        let (b0, b1, b2) = (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a);
        let (a0, a1, a2) = (1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a);
        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    fn lowshelf(freq: f32, gain_db: f32, q: f32, rate: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w = 2.0 * std::f32::consts::PI * freq / rate;
        let alpha = w.sin() / (2.0 * q);
        let cos = w.cos();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let b0 = a * ((a + 1.0) - (a - 1.0) * cos + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos);
        let a2 = (a + 1.0) + (a - 1.0) * cos - two_sqrt_a_alpha;
        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    /// Direct-form-II transposed step with per-channel state `[s1, s2]`.
    fn process(self, state: &mut [f32; 2], x: f32) -> f32 {
        let y = self.b0 * x + state[0];
        state[0] = self.b1 * x - self.a1 * y + state[1];
        state[1] = self.b2 * x - self.a2 * y;
        y
    }
}

/// The preset chain with per-channel filter states.
pub struct EqChain {
    preset: EqPreset,
    sections: Vec<Biquad>,
    /// Per-channel, per-section DF-II state: `states[channel][section]`.
    states: Vec<Vec<[f32; 2]>>,
    channels: usize,
}

impl EqChain {
    pub fn flat() -> Self {
        Self { preset: EqPreset::Flat, sections: Vec::new(), states: Vec::new(), channels: 0 }
    }

    pub fn new(preset: EqPreset, rate: u32, channels: usize) -> Self {
        let sections = preset.sections(rate.max(1) as f32);
        Self {
            states: vec![vec![[0.0, 0.0]; sections.len()]; channels.max(1)],
            preset,
            sections,
            channels: channels.max(1),
        }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn reset(&mut self) {
        for channel in &mut self.states {
            channel.fill([0.0, 0.0]);
        }
    }

    /// Process interleaved samples in place. Length not a multiple of channels is left alone.
    pub fn process(&mut self, samples: &mut [f32]) {
        if self.sections.is_empty() || self.channels == 0 {
            return;
        }
        for frame in samples.chunks_exact_mut(self.channels) {
            for (channel, sample) in frame.iter_mut().enumerate() {
                for (section, state) in self.sections.iter().zip(self.states[channel].iter_mut()) {
                    *sample = section.process(state, *sample);
                }
            }
        }
    }

    /// Apply to a PCM byte buffer in the stream's own format (float32 or int16 interleaved).
    pub fn process_pcm(&mut self, pcm: &[u8], format: Format) -> Vec<u8> {
        if self.sections.is_empty() {
            return pcm.to_vec();
        }
        let channels = format.channels.max(1) as usize;
        if format.float {
            let mut samples: Vec<f32> = pcm.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            if self.channels != channels {
                let preset = self.preset;
                *self = Self::new(preset, format.rate, channels);
            }
            self.process(&mut samples);
            let mut out = Vec::with_capacity(samples.len() * 4);
            for sample in samples {
                out.extend_from_slice(&sample.clamp(-1.0, 1.0).to_le_bytes());
            }
            out
        } else {
            let mut samples: Vec<f32> =
                pcm.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect();
            if self.channels != channels {
                let preset = self.preset;
                *self = Self::new(preset, format.rate, channels);
            }
            self.process(&mut samples);
            let mut out = Vec::with_capacity(samples.len() * 2);
            for sample in samples {
                out.extend_from_slice(&((sample.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, seconds: f32, rate: u32) -> Vec<f32> {
        let n = (rate as f32 * seconds) as usize;
        (0..n).map(|i| 0.5 * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin()).collect()
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
    }

    fn gained(preset: EqPreset, freq: f32) -> f32 {
        let rate = 44_100u32;
        let input = sine(freq, 1.0, rate);
        let mut chain = EqChain::new(preset, rate, 1);
        let mut out = input.clone();
        chain.process(&mut out);
        rms(&out) / rms(&input)
    }

    #[test]
    fn flat_is_identity_and_pcm_passthrough() {
        let mut chain = EqChain::flat();
        let mut samples = sine(440.0, 0.1, 44_100);
        let before = samples.clone();
        chain.process(&mut samples);
        assert_eq!(samples, before);
        let pcm = vec![1u8, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(chain.process_pcm(&pcm, Format { rate: 44100, channels: 1, bits: 16, float: false }), pcm);
    }

    #[test]
    fn bass_boosts_low_not_high() {
        let low = gained(EqPreset::Bass, 60.0);
        let high = gained(EqPreset::Bass, 5_000.0);
        assert!(low > 1.35, "60Hz gain {low}");
        assert!((0.85..=1.2).contains(&high), "5kHz gain {high}");
    }

    #[test]
    fn vocal_boosts_presence_not_bass() {
        let mid = gained(EqPreset::Vocal, 2_500.0);
        let low = gained(EqPreset::Vocal, 100.0);
        assert!(mid > 1.2, "2.5kHz gain {mid}");
        assert!((0.85..=1.15).contains(&low), "100Hz gain {low}");
    }

    #[test]
    fn stable_and_channels_independent() {
        let rate = 44_100u32;
        // Deterministic pseudo-noise through Bass: finite and bounded.
        let mut state = 0x1234_5678u32;
        let mut samples: Vec<f32> = (0..rate as usize)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 9) as f32 / (1u32 << 23) as f32 - 1.0
            })
            .collect();
        let mut chain = EqChain::new(EqPreset::Bass, rate, 1);
        chain.process(&mut samples);
        assert!(samples.iter().all(|s| s.is_finite() && s.abs() < 10.0));
        // Impulse in the left channel only must not leak right.
        let mut stereo = vec![0.0f32; 200];
        stereo[0] = 1.0;
        let mut chain = EqChain::new(EqPreset::Bass, rate, 2);
        chain.process(&mut stereo);
        assert!(stereo.iter().skip(1).step_by(2).all(|s| *s == 0.0));
        // Two-section preset (Vocal) must not leak either: states are per channel × section.
        let mut stereo = vec![0.0f32; 200];
        stereo[0] = 1.0;
        let mut chain = EqChain::new(EqPreset::Vocal, rate, 2);
        chain.process(&mut stereo);
        assert!(stereo.iter().skip(1).step_by(2).all(|s| *s == 0.0));
    }
}
