//! Parametric stereo: two channels from one and a description of how they
//! differ.
//!
//! This is the baseline version of the tool. It works in 20 bands and ignores
//! the phase differences, which decoders may do.
use super::{SLOTS, bands::BANDS, qmf::Slot, tables::*};
use crate::aac::{Error, dec::bits::Bits};
use std::f32::consts::{PI, SQRT_2};

/// Bands of the parameters.
const BINS: usize = 20;
/// Lowest bands of the filter bank, which are split further.
const SPLIT: usize = 3;
/// Bands that these are split into.
const PARTS: usize = 10;
/// All bands: the parts and the others of the filter bank.
const ALL: usize = PARTS + BANDS - SPLIT;
/// Slots that the split needs before and after each one.
const REACH: usize = 6;
/// Most envelopes, with the one that fills a frame.
const MAX_ENVELOPES: usize = 5;

/// Levels for up to 34 bands. The first field is their number.
#[derive(Clone, Copy)]
struct Levels(usize, [i32; 34]);

impl Levels {
    const ZERO: Self = Self(BINS, [0; 34]);

    /// Change the number of bands.
    fn with(&self, count: usize) -> Self {
        let old = &self.1;
        let mut new = [0; 34];
        match (self.0, count) {
            (10, 20) => (0..20).for_each(|b| new[b] = old[b / 2]),
            (20, 10) => (0..10).for_each(|b| new[b] = old[2 * b]),
            (34, 20) => {
                new[0] = (2 * old[0] + old[1]) / 3;
                new[1] = (old[1] + 2 * old[2]) / 3;
                new[2] = (2 * old[3] + old[4]) / 3;
                new[3] = (old[4] + 2 * old[5]) / 3;
                // The first of the bands that belong together.
                const FIRST: [usize; 17] = [
                    6, 8, 10, 11, 12, 14, 16, 17, 18, 19, 20, 22, 24, 26, 28, 32, 34,
                ];
                for (new, range) in new[4..].iter_mut().zip(FIRST.windows(2)) {
                    let levels = &old[range[0]..range[1]];
                    *new = levels.iter().sum::<i32>() / levels.len() as i32;
                }
            }
            (20, 34) => {
                const FROM: [usize; 34] = [
                    0, 0, 1, 2, 2, 3, 4, 4, 5, 5, 6, 7, 8, 8, 9, 9, 10, 11, 12, 13, 14, 14, 15, 15,
                    16, 16, 17, 17, 18, 18, 18, 18, 19, 19,
                ];
                new = FROM.map(|b| old[b]);
                new[1] = (old[0] + old[1]) / 2;
                new[4] = (old[2] + old[3]) / 2;
            }
            (10, 34) | (34, 10) => return self.with(20).with(count),
            _ => return *self,
        }
        Self(count, new)
    }

    /// `limits` keeps damaged levels inside of the tables.
    fn read(
        &self,
        bits: &mut Bits,
        count: usize,
        (time, frequency, offset): (Tree, Tree, i32),
        limits: (i32, i32),
    ) -> Self {
        let mut new = self.with(count);
        let over_time = bits.flag();
        let mut below = 0;
        for level in &mut new.1[..count] {
            let (table, base) = match over_time {
                true => (time, *level),
                false => (frequency, below),
            };
            *level = (base + bits.tree(table) - offset).clamp(limits.0, limits.1);
            below = *level;
        }
        new
    }
}

/// Differences of the two channels until the end of an envelope.
#[derive(Clone, Copy)]
struct Envelope {
    // End in slots.
    end: usize,
    // Index of the difference in level.
    balance: Levels,
    // Index of the correlation.
    correlation: Levels,
}

/// The parameters of a frame.
pub struct Parameters {
    // Bands of the differences in level, if there are any, and whether they
    // have fine steps.
    balance: Option<(usize, bool)>,
    correlation: Option<usize>,
    extended: bool,
    envelopes: [Envelope; MAX_ENVELOPES],
    count: usize,
}

impl Default for Parameters {
    fn default() -> Self {
        let envelope = Envelope {
            end: SLOTS,
            balance: Levels::ZERO,
            correlation: Levels::ZERO,
        };
        Self {
            balance: None,
            correlation: None,
            extended: false,
            envelopes: [envelope; MAX_ENVELOPES],
            count: 1,
        }
    }
}

impl Parameters {
    pub fn read(&mut self, bits: &mut Bits) -> Result<(), Error> {
        const COUNTS: [usize; 3] = [10, 20, 34];
        if bits.flag() {
            let mut mode = || match bits.flag() {
                true => match bits.get(3) as usize {
                    mode @ 0..6 => Ok(Some((COUNTS[mode % 3], mode >= 3))),
                    _ => Err(Error::Damaged),
                },
                false => Ok(None),
            };
            self.balance = mode()?;
            // The upper modes only choose another way to mix for decoders
            // beyond the baseline.
            self.correlation = mode()?.map(|(count, _)| count);
            self.extended = bits.flag();
        }
        let variable = bits.flag();
        let count = bits.get(2) as usize;
        let last = self.envelopes[self.count - 1];
        let mut ends = [SLOTS; MAX_ENVELOPES];
        let mut count = if variable {
            count + 1
        } else {
            [0, 1, 2, 4][count]
        };
        for (i, end) in ends[..count].iter_mut().enumerate() {
            *end = match variable {
                true => bits.get(5) as usize + 1,
                false => (i + 1) * SLOTS / count,
            };
        }
        let mut previous = last;
        for envelope in &mut self.envelopes[..count] {
            envelope.balance = Levels::ZERO;
            if let Some((count, fine)) = self.balance {
                let (tables, most) = match fine {
                    false => ((IID_TIME, IID_FREQ, 14), 7),
                    true => ((IID_TIME_FINE, IID_FREQ_FINE, 30), 15),
                };
                let limits = (-most, most);
                envelope.balance = previous.balance.read(bits, count, tables, limits);
                previous = *envelope;
            }
        }
        previous = last;
        for envelope in &mut self.envelopes[..count] {
            envelope.correlation = Levels::ZERO;
            if let Some(count) = self.correlation {
                let tables = (ICC_TIME, ICC_FREQ, 7);
                envelope.correlation = previous.correlation.read(bits, count, tables, (0, 7));
                previous = *envelope;
            }
        }
        if bits.over() {
            return Err(Error::Damaged);
        }
        if count == 0 {
            // Everything stays as it is.
            self.envelopes[0] = last;
            if self.balance.is_none() {
                self.envelopes[0].balance = Levels::ZERO;
            }
            if self.correlation.is_none() {
                self.envelopes[0].correlation = Levels::ZERO;
            }
            count = 1;
        }
        if ends[count - 1] < SLOTS {
            self.envelopes[count] = self.envelopes[count - 1];
            count += 1;
        }
        // Each envelope has at least one slot.
        let mut start = 0;
        for (i, envelope) in self.envelopes[..count].iter_mut().enumerate() {
            envelope.end = ends[i].min(SLOTS + 1 + i - count).max(start + 1);
            start = envelope.end;
        }
        self.count = count;
        Ok(())
    }

    /// Whether the differences in level have fine steps.
    fn is_fine(&self) -> bool {
        self.balance.is_some_and(|(_, fine)| fine)
    }

    /// Keep the last values for a frame without parameters.
    pub fn hold(&mut self) {
        self.envelopes[0] = self.envelopes[self.count - 1];
        self.envelopes[0].end = SLOTS;
        self.count = 1;
    }
}

/// All bands in one slot.
#[derive(Clone, Copy)]
struct Wide {
    re: [f32; ALL],
    im: [f32; ALL],
}

impl Wide {
    const ZERO: Self = Self {
        re: [0.; ALL],
        im: [0.; ALL],
    };
}

/// Bands that go through a chain of all-pass filters. The others only have a
/// delay.
const FILTERED: usize = PARTS + 23 - SPLIT;
/// Bands with a longer delay.
const DELAYED: usize = PARTS + 35 - SPLIT;
const LONG_DELAY: usize = 14;

type Phases = ([f32; FILTERED], [f32; FILTERED]);

/// An all-pass filter with a delay.
struct Link {
    line: Vec<Wide>,
    at: usize,
    phases: Phases,
    strength: [f32; FILTERED],
}

/// Gains from the mono and the decorrelated signal, to the left and to the
/// right.
type Gains = [[f32; 4]; BINS];

/// Makes the two channels.
pub struct Stereo {
    // Slots of the lowest bands around the current one.
    lowest: Vec<[(f32, f32); SPLIT]>,
    // Filters for the first band, as cosine and sine for each part.
    split: [[(f32, f32); 2 * REACH + 1]; 8],
    bins: [usize; ALL],
    // Two slots, which are turned by `phases`.
    first: [Wide; 2],
    phases: Phases,
    links: [Link; 3],
    delay: Vec<Wide>,
    slot: usize,
    peaks: [f32; BINS],
    drops: [f32; BINS],
    energies: [f32; BINS],
    gains: Gains,
}

impl Stereo {
    pub fn new() -> Self {
        const FIRST: [f32; 2 * REACH + 1] = [
            0.007_460_829_5,
            0.022_704_21,
            0.045_468_66,
            0.072_661_14,
            0.098_851_085,
            0.117_937_1,
            0.125,
            0.117_937_1,
            0.098_851_085,
            0.072_661_14,
            0.045_468_66,
            0.022_704_21,
            0.007_460_829_5,
        ];
        const PART_BINS: [usize; PARTS] = [1, 0, 0, 1, 2, 3, 4, 5, 6, 7];
        const GROUPS: [usize; 13] = [3, 4, 5, 6, 7, 8, 9, 11, 14, 18, 23, 35, 64];
        const CENTERS: [f32; PARTS] = [
            -0.375, -0.125, 0.125, 0.375, 0.625, 0.875, 1.25, 1.75, 2.25, 2.75,
        ];
        let phases = |delay: f32| {
            let angle = |b: usize| {
                let center = match b {
                    ..PARTS => CENTERS[b],
                    _ => (b - PARTS + SPLIT) as f32 + 0.5,
                };
                -PI * delay * center
            };
            let part = |f: fn(f32) -> f32| std::array::from_fn(|b| f(angle(b)));
            (part(f32::cos), part(f32::sin))
        };
        let link = |delay: usize, fraction: f32, strength: f32| Link {
            line: vec![Wide::ZERO; delay],
            at: 0,
            phases: phases(fraction),
            strength: std::array::from_fn(|b| {
                let band = (b + SPLIT).saturating_sub(PARTS);
                strength * (1. - 0.05 * band.saturating_sub(3) as f32).max(0.)
            }),
        };
        Self {
            lowest: vec![[(0., 0.); SPLIT]; 2 * REACH + SLOTS],
            split: std::array::from_fn(|q| {
                std::array::from_fn(|n| {
                    let angle = PI / 4. * (q as f32 + 0.5) * (REACH as f32 - n as f32);
                    (FIRST[n] * angle.cos(), FIRST[n] * angle.sin())
                })
            }),
            bins: std::array::from_fn(|b| match b {
                ..PARTS => PART_BINS[b],
                _ => 7 + GROUPS.partition_point(|&start| start <= b - PARTS + SPLIT),
            }),
            first: [Wide::ZERO; 2],
            phases: phases(0.39),
            links: [
                link(3, 0.43, 0.651_439_1),
                link(4, 0.75, 0.564_718_1),
                link(5, 0.347, 0.489_541_65),
            ],
            delay: vec![Wide::ZERO; LONG_DELAY],
            slot: 0,
            peaks: [0.; BINS],
            drops: [0.; BINS],
            energies: [0.; BINS],
            gains: [[1., 0., 1., 0.]; BINS],
        }
    }

    /// Replace the slots of the only channel by the left and the right one.
    /// `left` has [`REACH`] more slots, and only their lowest bands count.
    /// There is no sound from the band `end`.
    pub fn run(
        &mut self,
        parameters: &Parameters,
        left: &mut [Slot],
        right: &mut [Slot],
        end: usize,
    ) {
        self.lowest.copy_within(SLOTS.., 0);
        for (to, from) in self.lowest[2 * REACH..].iter_mut().zip(&left[REACH..]) {
            *to = std::array::from_fn(|k| (from.re[k], from.im[k]));
        }
        self.clear(PARTS + end.max(SPLIT) - SPLIT);
        let mut start = 0;
        for envelope in &parameters.envelopes[..parameters.count] {
            let goal = gains(envelope, parameters.is_fine());
            let share = 1. / (envelope.end - start) as f32;
            // Gains of each band, and how they change with each slot.
            let mut now = [[0f32; ALL]; 4];
            let mut step = [[0f32; ALL]; 4];
            for (b, &bin) in self.bins.iter().enumerate() {
                for g in 0..4 {
                    now[g][b] = self.gains[bin][g];
                    step[g][b] = (goal[bin][g] - now[g][b]) * share;
                }
            }
            self.gains = goal;
            for l in start..envelope.end {
                let mono = self.split(l, &left[l]);
                let other = self.decorrelate(&mono);
                for (now, step) in now.iter_mut().zip(&step) {
                    for (now, step) in now.iter_mut().zip(step) {
                        *now += step;
                    }
                }
                let mix = |a: &[f32; ALL], b: &[f32; ALL]| {
                    let mut sum = [0f32; ALL];
                    for k in 0..ALL {
                        sum[k] = a[k] * mono.re[k] + b[k] * other.re[k];
                    }
                    let mut im = [0f32; ALL];
                    for k in 0..ALL {
                        im[k] = a[k] * mono.im[k] + b[k] * other.im[k];
                    }
                    Wide { re: sum, im }
                };
                join(&mix(&now[0], &now[1]), &mut left[l]);
                join(&mix(&now[2], &now[3]), &mut right[l]);
            }
            start = envelope.end;
        }
    }

    /// Forget what is left of bands that have no sound any more.
    fn clear(&mut self, from: usize) {
        let links = self.links.iter_mut().flat_map(|link| &mut link.line);
        for line in links.chain(&mut self.first).chain(&mut self.delay) {
            line.re[from..].fill(0.);
            line.im[from..].fill(0.);
        }
    }

    fn split(&self, l: usize, slot: &Slot) -> Wide {
        let mut wide = Wide::ZERO;
        let around = &self.lowest[l..=l + 2 * REACH];
        let mut parts = [(0f32, 0f32); 8];
        for (part, filter) in parts.iter_mut().zip(&self.split) {
            for (slot, (c, s)) in around.iter().zip(filter) {
                let (re, im) = slot[0];
                part.0 += re * c - im * s;
                part.1 += im * c + re * s;
            }
        }
        // Two pairs of parts are used together.
        const ORDER: [&[usize]; 6] = [&[6], &[7], &[0], &[1], &[2, 5], &[3, 4]];
        for (b, sources) in ORDER.iter().enumerate() {
            wide.re[b] = sources.iter().map(|&q| parts[q].0).sum();
            wide.im[b] = sources.iter().map(|&q| parts[q].1).sum();
        }
        let value = |band: usize, n: usize| around[n][band];
        for band in 1..SPLIT {
            // Half of a low pass. Its other values are zero.
            const HALF: [(usize, f32); 3] =
                [(1, 0.305_966_3), (3, -0.072_931_39), (5, 0.018_994_875)];
            let at = |n| value(band, n);
            let mut odd = (0., 0.);
            for (n, w) in HALF {
                let (a, b) = (at(REACH - n), at(REACH + n));
                odd.0 += w * (a.0 + b.0);
                odd.1 += w * (a.1 + b.1);
            }
            let middle = (0.5 * at(REACH).0, 0.5 * at(REACH).1);
            let sum = (middle.0 + odd.0, middle.1 + odd.1);
            let difference = (middle.0 - odd.0, middle.1 - odd.1);
            // The order of the frequencies alternates between bands.
            let (low, high) = match band {
                1 => (difference, sum),
                _ => (sum, difference),
            };
            let b = 4 + 2 * band;
            (wide.re[b], wide.im[b]) = low;
            (wide.re[b + 1], wide.im[b + 1]) = high;
        }
        wide.re[PARTS..].copy_from_slice(&slot.re[SPLIT..]);
        wide.im[PARTS..].copy_from_slice(&slot.im[SPLIT..]);
        wide
    }

    /// Make a signal with the same spectrum that is not correlated.
    fn decorrelate(&mut self, mono: &Wide) -> Wide {
        let mut out = Wide::ZERO;
        // The oldest slot of the delay, and the previous one.
        let oldest = &mut self.delay[self.slot % LONG_DELAY];
        out.re[FILTERED..DELAYED].copy_from_slice(&oldest.re[FILTERED..DELAYED]);
        out.im[FILTERED..DELAYED].copy_from_slice(&oldest.im[FILTERED..DELAYED]);
        *oldest = *mono;
        let last = &self.delay[(self.slot + LONG_DELAY - 1) % LONG_DELAY];
        out.re[DELAYED..].copy_from_slice(&last.re[DELAYED..]);
        out.im[DELAYED..].copy_from_slice(&last.im[DELAYED..]);
        let first = std::mem::replace(&mut self.first[self.slot % 2], *mono);
        let (mut re, mut im) = turn(&first, &self.phases);
        for link in &mut self.links {
            let slot = &mut link.line[link.at];
            let (mut new_re, mut new_im) = turn(slot, &link.phases);
            for b in 0..FILTERED {
                let g = link.strength[b];
                new_re[b] -= g * re[b];
                new_im[b] -= g * im[b];
                slot.re[b] = re[b] + g * new_re[b];
                slot.im[b] = im[b] + g * new_im[b];
            }
            (re, im) = (new_re, new_im);
            link.at = (link.at + 1) % link.line.len();
        }
        out.re[..FILTERED].copy_from_slice(&re);
        out.im[..FILTERED].copy_from_slice(&im);
        self.slot = (self.slot + 1) % (2 * LONG_DELAY);

        let ratios = self.after_attacks(mono);
        for (b, &bin) in self.bins.iter().enumerate() {
            out.re[b] *= ratios[bin];
            out.im[b] *= ratios[bin];
        }
        out
    }

    /// Gains that keep echoes of attacks down.
    fn after_attacks(&mut self, mono: &Wide) -> [f32; BINS] {
        const DECAY: f32 = 0.765_928_3;
        const SMOOTH: f32 = 0.25;
        let mut powers = [0f32; BINS];
        for (b, &bin) in self.bins.iter().enumerate() {
            powers[bin] += mono.re[b] * mono.re[b] + mono.im[b] * mono.im[b];
        }
        std::array::from_fn(|bin| {
            let power = powers[bin];
            let peak = (self.peaks[bin] * DECAY).max(power);
            self.peaks[bin] = peak;
            self.drops[bin] += SMOOTH * (peak - power - self.drops[bin]);
            self.energies[bin] += SMOOTH * (power - self.energies[bin]);
            let (drop, energy) = (1.5 * self.drops[bin], self.energies[bin]);
            if drop <= energy { 1. } else { energy / drop }
        })
    }
}

fn turn(slot: &Wide, (cos, sin): &Phases) -> ([f32; FILTERED], [f32; FILTERED]) {
    let (mut re, mut im) = ([0f32; FILTERED], [0f32; FILTERED]);
    for b in 0..FILTERED {
        re[b] = slot.re[b] * cos[b] - slot.im[b] * sin[b];
        im[b] = slot.re[b] * sin[b] + slot.im[b] * cos[b];
    }
    (re, im)
}

/// Put the parts of the lowest bands together again.
fn join(wide: &Wide, slot: &mut Slot) {
    let sum = |v: &[f32; ALL], out: &mut [f32; BANDS]| {
        out[0] = v[..6].iter().sum();
        out[1] = v[6] + v[7];
        out[2] = v[8] + v[9];
        out[SPLIT..].copy_from_slice(&v[PARTS..]);
    };
    sum(&wide.re, &mut slot.re);
    sum(&wide.im, &mut slot.im);
}

/// Gains at the end of an envelope.
fn gains(envelope: &Envelope, fine: bool) -> Gains {
    // Differences in decibels.
    const COARSE: [f32; 8] = [0., 2., 4., 7., 10., 14., 18., 25.];
    const FINE: [f32; 16] = [
        0., 2., 4., 6., 8., 10., 13., 16., 19., 22., 25., 30., 35., 40., 45., 50.,
    ];
    const CORRELATION: [f32; 8] = [1., 0.937, 0.84118, 0.60092, 0.36764, 0., -0.589, -1.];
    let balance = envelope.balance.with(BINS).1;
    let correlation = envelope.correlation.with(BINS).1;
    std::array::from_fn(|b| {
        let index = balance[b].unsigned_abs() as usize;
        let table: &[f32] = if fine { &FINE } else { &COARSE };
        // The steps can have changed since a level was coded.
        let level = table[index.min(table.len() - 1)] * balance[b].signum() as f32;
        let gain = |level: f32| SQRT_2 / (1. + 10f32.powf(level / 10.)).sqrt();
        let (left, right) = (gain(-level), gain(level));
        let alpha = CORRELATION[correlation[b].clamp(0, 7) as usize].acos() / 2.;
        let beta = alpha * (right - left) / SQRT_2;
        [
            left * (beta + alpha).cos(),
            left * (beta + alpha).sin(),
            right * (beta - alpha).cos(),
            right * (beta - alpha).sin(),
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_survive_other_band_counts() {
        for count in [10, 20, 34] {
            let levels = Levels(count, [5; 34]);
            for other in [10, 20, 34] {
                let new = levels.with(other);
                assert!(new.0 == other && new.1[..other].iter().all(|&v| v == 5));
            }
        }
    }

    #[test]
    fn equal_channels_stay_as_they_are() {
        let mut stereo = Stereo::new();
        let mut seed = 1u32;
        let mut slots = [Slot::ZERO; SLOTS + REACH];
        for v in slots
            .iter_mut()
            .flat_map(|s| s.re.iter_mut().chain(&mut s.im))
        {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *v = seed as i32 as f32 / 65536.;
        }
        let input = slots;
        let mut right = [Slot::ZERO; SLOTS];
        stereo.run(&Parameters::default(), &mut slots, &mut right, BANDS);
        for l in REACH..SLOTS {
            for k in 0..BANDS {
                for slot in [&slots[l], &right[l]] {
                    let error = (slot.re[k] - input[l].re[k]).hypot(slot.im[k] - input[l].im[k]);
                    assert!(error < 0.5, "{l} {k} {error}");
                }
            }
        }
    }
}
