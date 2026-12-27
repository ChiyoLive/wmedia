//! Bandwidth extension (SBR) and parametric stereo (PS) of HE-AAC.
//!
//! The core decoder has half of the sample rate. A filter bank splits its
//! samples into 32 bands, the high band is made from copies of them, and a
//! second filter bank joins all 64.
mod bands;
mod high;
mod parse;
mod ps;
mod qmf;
mod tables;

use super::{Bits, SCALE};
use crate::aac::{Error, transform::FRAME};
use high::{BEFORE, BEYOND, High};
use parse::Syntax;
use ps::Stereo;
use qmf::{Analysis, LOW_BANDS, Slot, Synthesis};

/// Slots of the filter banks in a frame.
const SLOTS: usize = 32;

struct Channel {
    analysis: Analysis,
    high_band: High,
    // The low band, from [`BEFORE`] slots before the output.
    low: Vec<Slot>,
    high: Vec<Slot>,
    // Slots of `high` that the last frame made for this one, and its bands.
    kept: usize,
    kept_bands: (usize, usize),
    slots: Vec<Slot>,
}

impl Channel {
    fn new() -> Self {
        Self {
            analysis: Analysis::new(),
            high_band: High::new(),
            low: vec![Slot::ZERO; BEFORE + BEYOND + SLOTS],
            high: vec![Slot::ZERO; SLOTS + BEYOND],
            kept: 0,
            kept_bands: (LOW_BANDS, LOW_BANDS),
            slots: vec![Slot::ZERO; SLOTS + BEYOND],
        }
    }

    /// Make the bands of a frame. Without data, there is only the low band.
    fn run(&mut self, core: &[f32; FRAME], syntax: Option<(&Syntax, usize)>) {
        self.low.copy_within(SLOTS.., 0);
        // Slots of the last frame end where its low band did.
        for slot in &mut self.low[..BEFORE + BEYOND] {
            slot.re[self.kept_bands.0..].fill(0.);
            slot.im[self.kept_bands.0..].fill(0.);
        }
        self.analysis.run(core, &mut self.low[BEFORE + BEYOND..]);
        self.high.copy_within(SLOTS.., 0);
        self.high[self.kept..].fill(Slot::ZERO);
        let mut bands = (LOW_BANDS, LOW_BANDS);
        let mut end = SLOTS;
        if let Some((syntax, channel)) = syntax
            && let Some(tables) = &syntax.tables
        {
            if syntax.restart {
                self.high_band.restart();
            }
            let frame = &syntax.frames[channel];
            self.high_band
                .run(&syntax.header, tables, frame, &self.low, &mut self.high);
            bands = (tables.start(), tables.end());
            end = high::RATE * usize::from(frame.grid.borders[frame.grid.count]);
        } else {
            self.high_band.restart();
        }
        // The low band of the slots after the frame is there already.
        for (l, slot) in self.slots.iter_mut().enumerate() {
            let (start, end) = if l < self.kept {
                self.kept_bands
            } else {
                bands
            };
            let (low, high) = (&self.low[l + BEFORE], &self.high[l]);
            *slot = Slot::ZERO;
            slot.re[..start].copy_from_slice(&low.re[..start]);
            slot.im[..start].copy_from_slice(&low.im[..start]);
            if l < SLOTS {
                slot.re[start..end].copy_from_slice(&high.re[start..end]);
                slot.im[start..end].copy_from_slice(&high.im[start..end]);
            }
        }
        (self.kept, self.kept_bands) = (end - SLOTS, bands);
    }
}

/// What data in a fill element looks like.
pub enum Evidence {
    /// Something else. Such elements can have any content.
    None,
    /// It can be an extension, but its header came before.
    Partial,
    /// An extension with a header.
    Complete,
}

/// The extension of one element.
pub struct Extension {
    syntax: Syntax,
    // The current frame has data that can be used.
    present: bool,
    channels: Vec<Channel>,
    synthesis: Vec<Synthesis>,
    // Makes a second channel from the only one, in these slots.
    stereo: Option<(Stereo, Vec<Slot>)>,
    out: Vec<Vec<f32>>,
}

impl Extension {
    /// `half_rate` leaves out the upper half of the bands, so that the
    /// output has the rate of the core.
    pub fn new(core_rate: u32, channels: usize, half_rate: bool) -> Self {
        let samples = if half_rate { FRAME } else { 2 * FRAME };
        Self {
            syntax: Syntax::new(2 * core_rate, channels == 2),
            present: false,
            channels: (0..channels).map(|_| Channel::new()).collect(),
            synthesis: (0..channels).map(|_| Synthesis::new(half_rate)).collect(),
            stereo: None,
            out: vec![vec![0.; samples]; channels],
        }
    }

    /// Whether data that was not announced is an extension.
    pub fn examine(mut bits: Bits, with_crc: bool, core_rate: u32, channels: usize) -> Evidence {
        let mut syntax = Syntax::new(2 * core_rate, channels == 2);
        match syntax.read(&mut bits, with_crc) {
            // The data has to end in the last byte.
            Ok(true) if bits.left().is_some_and(|n| n < 8) => Evidence::Complete,
            Ok(false) => Evidence::Partial,
            _ => Evidence::None,
        }
    }

    /// Read the data of the current frame.
    pub fn read(&mut self, bits: &mut Bits, with_crc: bool) -> Result<(), Error> {
        self.present = self.syntax.read(bits, with_crc)?;
        Ok(())
    }

    /// Forget the data of a frame that turned out to be damaged.
    pub fn skip(&mut self) {
        self.present = false;
    }

    /// Whether the only channel became a stereo pair.
    pub fn is_stereo(&self) -> bool {
        self.stereo.is_some()
    }

    /// Extend the samples of the core decoder.
    pub fn run(&mut self, core: &[Box<[f32; FRAME]>; 2]) {
        for (c, (channel, core)) in self.channels.iter_mut().zip(core).enumerate() {
            channel.run(core, self.present.then_some((&self.syntax, c)));
        }
        if self.present {
            self.syntax.restart = false;
        }
        self.present = false;
        if let Some(parameters) = &mut self.syntax.stereo {
            let (stereo, right) = self.stereo.get_or_insert_with(|| {
                // Both sides sound the same until now.
                self.synthesis.extend_from_within(..);
                self.out.extend_from_within(..);
                (Stereo::new(), vec![Slot::ZERO; SLOTS])
            });
            if !std::mem::take(&mut self.syntax.new_stereo) {
                parameters.hold();
            }
            let left = &mut self.channels[0];
            stereo.run(parameters, &mut left.slots, right, left.kept_bands.1);
        }
        let right = self.stereo.iter().map(|(_, right)| right);
        let slots = self
            .channels
            .iter()
            .map(|channel| &channel.slots)
            .chain(right);
        for ((slots, synthesis), out) in slots.zip(&mut self.synthesis).zip(&mut self.out) {
            synthesis.run(&slots[..SLOTS], out, SCALE);
        }
    }

    /// Samples of a channel. A single one can stand for both sides.
    pub fn output(&self, channel: usize) -> &[f32] {
        &self.out[channel.min(self.out.len() - 1)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aac::dec::sbr::tables::{ENV_FREQ, ENV_FREQ_COARSE, ICC_FREQ, IID_FREQ, Tree};

    #[derive(Default)]
    struct Writer(Vec<bool>);

    impl Writer {
        fn put(&mut self, value: u32, count: u32) -> &mut Self {
            self.0.extend((0..count).rev().map(|b| value >> b & 1 != 0));
            self
        }

        /// The code of a symbol, from the tree that the decoder walks.
        fn symbol(&mut self, tree: Tree, wanted: i32) -> &mut Self {
            let count = (1..=20).find_map(|count| {
                (0..1u32 << count).find_map(|code| {
                    let mut data = Self::default();
                    data.put(code, count);
                    let bytes = data.bytes();
                    let mut bits = Bits::new(&bytes);
                    let left = bits.left()?;
                    (bits.tree(tree) == wanted && left - bits.left()? == count as usize)
                        .then_some((code, count))
                })
            });
            let (code, count) = count.expect("a code for each symbol");
            self.put(code, count)
        }

        fn bytes(&self) -> Vec<u8> {
            let byte = |bits: &[bool]| {
                let bits = bits.iter().enumerate();
                bits.fold(0, |byte, (i, &bit)| byte | u8::from(bit) << (7 - i))
            };
            // Codes can be shorter than what the reader looks at.
            self.0.chunks(8).map(byte).chain([0; 4]).collect()
        }
    }

    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *seed as i32 as f32 / 2f32.powi(31)
    }

    fn power(samples: &[f32]) -> f32 {
        samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32
    }

    #[test]
    fn coded_levels_reach_the_output() {
        // 48 kHz with the envelope of all bands at 2^15, no noise.
        let mut header = Writer::default();
        header
            .put(1, 1)
            .put(1, 1)
            .put(5, 4)
            .put(8, 4)
            .put(0, 3 + 2 + 2);
        let mut syntax = Syntax::new(48_000, false);
        let bytes = header.bytes();
        // Only the header is there, but that is enough for the tables.
        let _ = syntax.read(&mut Bits::new(&bytes), false);
        let tables = syntax.tables.as_ref().unwrap();
        let (envelope, noises) = (tables.envelope[1].len() - 1, tables.noise.len() - 1);
        let (start, end) = (tables.start(), tables.end());

        let mut data = header;
        // One envelope of the whole frame in high resolution.
        data.put(0, 1).put(0, 2).put(0, 2).put(1, 1).put(0, 2);
        data.put(0, 2 * noises as u32);
        data.put(2 * 9, 7);
        for _ in 1..envelope {
            data.symbol(ENV_FREQ, 60);
        }
        data.put(30, 5);
        for _ in 1..noises {
            data.symbol(ENV_FREQ_COARSE, 31);
        }
        data.put(0, 1);
        let mono = {
            data.put(0, 1);
            data.bytes()
        };
        // The same with the left side 25 dB louder and no correlation.
        data.0.pop();
        let mut stereo = Writer::default();
        stereo
            .put(2, 2)
            .put(1, 1)
            .put(1, 1)
            .put(0, 3)
            .put(1, 1)
            .put(0, 3)
            .put(0, 1);
        stereo.put(0, 1).put(1, 2);
        for (tree, zero, level) in [(IID_FREQ, 14, 7), (ICC_FREQ, 7, 5)] {
            stereo.put(0, 1).symbol(tree, zero + level);
            for _ in 1..10 {
                stereo.symbol(tree, zero);
            }
        }
        let size = stereo.0.len().div_ceil(8);
        stereo.0.resize(8 * size, false);
        data.put(1, 1);
        match size {
            ..15 => data.put(size as u32, 4),
            _ => data.put(15, 4).put(size as u32 - 15, 8),
        };
        data.0.extend(&stereo.0);

        let run = |bytes: &[u8]| {
            let mut extension = Extension::new(24_000, 1, false);
            let mut seed = 1;
            for _ in 0..4 {
                let mut core = [Box::new([0.; FRAME]), Box::new([0.; FRAME])];
                core[0].fill_with(|| 3000. * noise(&mut seed));
                let mut bits = Bits::new(bytes);
                extension.read(&mut bits, false).unwrap();
                extension.run(&core);
            }
            extension
        };
        let extension = run(&mono);
        assert!(!extension.is_stereo());
        // White noise has the same energy in all of the 32 bands. The scale
        // of the coded energies is that of the filter bank.
        let slots = &extension.channels[0].slots[..SLOTS];
        let energy = |k: usize| {
            let sum: f32 = slots
                .iter()
                .map(|s| s.re[k] * s.re[k] + s.im[k] * s.im[k])
                .sum();
            sum / SLOTS as f32
        };
        let high = (start..end).map(energy).sum::<f32>() / (end - start) as f32;
        let wanted = 64. * 2f32.powi(9);
        assert!((high / wanted - 1.).abs() < 0.05, "{high} {wanted}");
        assert!((end..64).all(|k| energy(k) == 0.));

        let extension = run(&data.bytes());
        assert!(extension.is_stereo());
        let ratio = power(extension.output(0)) / power(extension.output(1));
        // The decorrelated signal is a little quieter where noise has peaks.
        assert!((10. * ratio.log10() - 25.).abs() < 2., "{ratio}");
    }

    #[test]
    fn random_data_gives_errors_or_finite_samples() {
        let mut seed = 5;
        let mut valid = 0;
        for channels in [1, 2] {
            let mut extension = Extension::new(24_000, channels, false);
            for i in 0..6000 {
                let mut bytes = [0u8; 120];
                bytes.fill_with(|| (noise(&mut seed) * 128.) as i8 as u8);
                // Let some headers through and keep others.
                bytes[0] = if i % 7 == 0 {
                    bytes[0] | 128
                } else {
                    bytes[0] & 127
                };
                match extension.read(&mut Bits::new(&bytes), false) {
                    Ok(()) => valid += 1,
                    Err(_) => extension.skip(),
                }
                let mut core = [Box::new([0.; FRAME]), Box::new([0.; FRAME])];
                let scale = [0., 1., 3e4, 1e17][i / 5 % 4];
                core.iter_mut()
                    .flat_map(|c| c.iter_mut())
                    .for_each(|v| *v = scale * noise(&mut seed));
                if i % 3 == 0 {
                    extension.run(&core);
                    let finite = |c| extension.output(c).iter().all(|v| v.is_finite());
                    assert!(finite(0) && finite(1), "{i}");
                }
            }
        }
        assert!(valid > 1000, "{valid}");
    }
}
