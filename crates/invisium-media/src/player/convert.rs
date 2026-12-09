//! Sound to the device's format: channel mixing, then linear resampling.

/// Mix interleaved `input` with `from` channels to `to` channels.
pub fn mix_channels(input: &[f32], from: u16, to: u16) -> Vec<f32> {
    let (from, to) = (from.max(1) as usize, to.max(1) as usize);
    if from == to {
        return input.to_vec();
    }
    let frames = input.len() / from;
    let mut out = Vec::with_capacity(frames * to);
    const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
    for f in input.chunks_exact(from) {
        if from == 1 {
            out.extend(std::iter::repeat_n(f[0], to));
        } else if to == 1 {
            out.push(f.iter().sum::<f32>() / from as f32);
        } else if to == 2 && from == 6 {
            // L R C LFE Ls Rs (the usual 5.1 order), the usual downmix, kept within range.
            let n = 1.0 / (1.0 + 2.0 * H);
            out.push((f[0] + H * f[2] + H * f[4]) * n);
            out.push((f[1] + H * f[2] + H * f[5]) * n);
        } else {
            for c in 0..to {
                out.push(if c < from { f[c] } else { 0.0 });
            }
        }
    }
    out
}

/// A linear resampler that carries its position from one chunk to the next.
pub struct Resampler {
    pub from: u32,
    pub to: u32,
    pub channels: usize,
    /// The last input frame of the previous chunk (index 0 of the next one's input).
    carry: Option<Vec<f32>>,
    /// Where the next output frame falls, in input frames from `carry`.
    t: f64,
}

impl Resampler {
    pub fn new(from: u32, to: u32, channels: u16) -> Resampler {
        Resampler { from: from.max(1), to: to.max(1), channels: channels.max(1) as usize, carry: None, t: 0.0 }
    }

    /// Resample interleaved frames (already in `channels`).
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        let ch = self.channels;
        if self.from == self.to {
            return input.to_vec();
        }
        let mut x: Vec<f32> = Vec::with_capacity(input.len() + ch);
        if let Some(c) = self.carry.take() {
            x.extend_from_slice(&c);
        }
        x.extend_from_slice(&input[..input.len() / ch * ch]);
        let len = x.len() / ch;
        if len == 0 {
            return Vec::new();
        }
        let step = self.from as f64 / self.to as f64;
        let mut out = Vec::with_capacity(((len as f64 / step) as usize + 1) * ch);
        while (self.t as usize) + 1 < len {
            let i = self.t as usize;
            let a = (self.t - i as f64) as f32;
            for c in 0..ch {
                let (p, q) = (x[i * ch + c], x[(i + 1) * ch + c]);
                out.push(p + (q - p) * a);
            }
            self.t += step;
        }
        self.t -= (len - 1) as f64;
        self.carry = Some(x[(len - 1) * ch..len * ch].to_vec());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_to_stereo_and_back() {
        assert_eq!(mix_channels(&[0.5, 1.0], 1, 2), vec![0.5, 0.5, 1.0, 1.0]);
        assert_eq!(mix_channels(&[0.2, 0.4], 2, 1), vec![0.3f32]);
        let six = mix_channels(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0], 6, 2);
        assert!(six[0] > 0.0 && six[1] == 0.0 && six[0] <= 1.0);
    }

    #[test]
    fn resampling_keeps_the_length_across_chunks() {
        // 44100 -> 48000 over one second fed in 20 ms chunks.
        let mut r = Resampler::new(44_100, 48_000, 1);
        let mut total = 0;
        for _ in 0..50 {
            total += r.process(&vec![0.25; 882]).len();
        }
        assert!((47_990..=48_000).contains(&total), "{total}");
        // A ramp stays a ramp (linear interpolation of linear input is exact).
        let mut r = Resampler::new(2, 4, 1);
        let out = r.process(&[0.0, 1.0, 2.0, 3.0]);
        assert_eq!(out, vec![0.0, 0.5, 1.0, 1.5, 2.0, 2.5]);
        let out = r.process(&[4.0]);
        assert_eq!(out, vec![3.0, 3.5]);
    }
}
