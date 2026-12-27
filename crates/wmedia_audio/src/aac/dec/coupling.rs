//! Coupling channels, which are added to other channels with gains.
use super::{
    Part,
    bits::{Bits, Coder},
    channel::{Bands, Channel, MAX_BANDS, Random},
    filterbank::Filterbank,
};
use crate::aac::{
    Error,
    transform::{FRAME, SHORT},
};

/// The step at which a coupling channel joins its targets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Spectra before noise shaping.
    Coded,
    /// Spectra after noise shaping.
    Shaped,
    /// Samples.
    Time,
}

/// Gains of the bands in each group.
type Gains = [[f32; MAX_BANDS]; 8];

struct Target {
    pair: bool,
    tag: u8,
    /// Gain list for each channel.
    lists: [Option<usize>; 2],
}

/// One coupling channel with the overlap of its last frame.
pub struct Coupling {
    tag: u8,
    present: bool,
    stage: Stage,
    targets: Vec<Target>,
    gains: Vec<Gains>,
    channel: Channel,
    overlap: Box<[f32; FRAME]>,
    shape: usize,
    pcm: Box<[f32; FRAME]>,
}

/// All coupling channels of a stream.
#[derive(Default)]
pub struct Couplings(Vec<Coupling>);

impl Couplings {
    /// Forget the elements of the last access unit.
    pub fn begin(&mut self) {
        self.0.iter_mut().for_each(|c| c.present = false);
    }

    /// Forget the end of the last frame.
    pub fn interrupt(&mut self) {
        self.0.iter_mut().for_each(|c| c.overlap.fill(0.));
    }

    /// Read a coupling channel element.
    pub fn read(
        &mut self,
        bits: &mut Bits,
        bands: &Bands,
        coder: &Coder,
        random: &mut Random,
    ) -> Result<(), Error> {
        let tag = bits.get(4) as u8;
        let index = match self.0.iter().position(|c| c.tag == tag) {
            Some(index) => index,
            None => {
                self.0.push(Coupling {
                    tag,
                    present: false,
                    stage: Stage::Time,
                    targets: Vec::new(),
                    gains: Vec::new(),
                    channel: Channel::new(),
                    overlap: Box::new([0.; FRAME]),
                    shape: 0,
                    pcm: Box::new([0.; FRAME]),
                });
                self.0.len() - 1
            }
        };
        let coupling = &mut self.0[index];
        if coupling.present {
            return Err(Error::Damaged);
        }
        coupling.read(bits, bands, coder, random)?;
        coupling.present = true;
        Ok(())
    }

    /// Prepare the coupling channels for the frame, and add those that join
    /// before the noise shaping of their targets.
    pub fn add_coded(&mut self, parts: &mut [Part], bands: &Bands) {
        for c in self.0.iter_mut().filter(|c| c.present) {
            c.channel.shape_noise(bands);
            c.add_spectrum(parts, bands, Stage::Coded);
        }
    }

    /// Add those that join after the noise shaping.
    pub fn add_shaped(&self, parts: &mut [Part], bands: &Bands) {
        for c in self.0.iter().filter(|c| c.present) {
            c.add_spectrum(parts, bands, Stage::Shaped);
        }
    }

    /// Add those that join the finished samples.
    pub fn add_time(&mut self, parts: &mut [Part], bank: &mut Filterbank) {
        for c in &mut self.0 {
            if !c.present {
                c.channel.silence();
            } else if c.stage != Stage::Time {
                continue;
            }
            let windows = c.channel.windows;
            bank.run(
                &mut c.channel.spectrum,
                windows.sequence,
                [c.shape, windows.shape],
                &mut c.overlap,
                &mut c.pcm,
            );
            c.shape = windows.shape;
            for target in &c.targets {
                for ((p, n), list) in target.find(parts) {
                    let gain = c.gains[list][0][0];
                    for (to, from) in parts[p].pcm[n].iter_mut().zip(&*c.pcm) {
                        *to += from * gain;
                    }
                }
            }
        }
    }
}

impl Target {
    /// Part, channel and gain list of each target channel.
    fn find(&self, parts: &[Part]) -> Vec<((usize, usize), usize)> {
        let part = parts
            .iter()
            .position(|p| p.present && p.tag == self.tag && (p.count() == 2) == self.pair);
        let lists = self.lists.iter().enumerate();
        lists
            .filter_map(|(channel, list)| Some(((part?, channel), (*list)?)))
            .collect()
    }
}

impl Coupling {
    fn read(
        &mut self,
        bits: &mut Bits,
        bands: &Bands,
        coder: &Coder,
        random: &mut Random,
    ) -> Result<(), Error> {
        let independent = bits.flag();
        let count = bits.get(3) + 1;
        let mut lists = 0;
        // These replace the last ones at the end. The overlap still needs
        // those if the element is damaged.
        let mut targets = Vec::new();
        for _ in 0..count {
            let pair = bits.flag();
            let tag = bits.get(4) as u8;
            let first = Some(lists);
            lists += 1;
            let sides = if pair {
                [bits.flag(), bits.flag()]
            } else {
                [true, false]
            };
            targets.push(Target {
                pair,
                tag,
                lists: match sides {
                    [false, false] => [first, first],
                    [true, false] => [first, None],
                    [false, true] => [None, first],
                    [true, true] => {
                        lists += 1;
                        [first, Some(lists - 1)]
                    }
                },
            });
        }
        let shaped = bits.flag();
        let stage = match (independent, shaped) {
            (true, _) => Stage::Time,
            (false, true) => Stage::Shaped,
            (false, false) => Stage::Coded,
        };
        let signed = bits.flag();
        // Steps of an eighth up to one power of two.
        let step = f64::from(1 << bits.get(2)) / 8.;
        self.channel.read(bits, bands, coder, random, None)?;
        let mut all = vec![[[1.; MAX_BANDS]; 8]];
        for _ in 1..lists {
            let mut gains = [[1.; MAX_BANDS]; 8];
            // The lowest bit of a level can be the sign.
            let factor = |level: i32| {
                let (level, negative) = match signed {
                    true => (level >> 1, level & 1 != 0),
                    false => (level, false),
                };
                let gain = (-f64::from(level) * step).exp2() as f32;
                if negative { -gain } else { gain }
            };
            if independent || bits.flag() {
                let gain = factor(coder.scale(bits));
                gains.iter_mut().for_each(|g| g.fill(gain));
            } else {
                let mut level = 0;
                self.channel.each_coded(|group, band| {
                    level += coder.scale(bits);
                    gains[group][band] = factor(level);
                });
            }
            if gains.iter().flatten().any(|g| g.abs() > 1e9) {
                return Err(Error::Damaged);
            }
            all.push(gains);
        }
        (self.stage, self.targets, self.gains) = (stage, targets, all);
        Ok(())
    }

    /// Bands without coefficients have no gain, so they are left out.
    fn add_spectrum(&self, parts: &mut [Part], bands: &Bands, stage: Stage) {
        if self.stage != stage {
            return;
        }
        let targets = self.targets.iter();
        let found: Vec<_> = targets.flat_map(|t| t.find(parts)).collect();
        for ((p, n), list) in found {
            let gains = &self.gains[list];
            let to = &mut parts[p].channels[n];
            if to.windows.is_short() != self.channel.windows.is_short() {
                continue;
            }
            self.channel
                .each_coded_line(bands, |group, band, window, lines| {
                    let gain = gains[group][band];
                    let lines = window * SHORT + lines.start..window * SHORT + lines.end;
                    let from = &self.channel.spectrum[lines.clone()];
                    for (to, from) in to.spectrum[lines].iter_mut().zip(from) {
                        *to += from * gain;
                    }
                });
        }
    }
}
