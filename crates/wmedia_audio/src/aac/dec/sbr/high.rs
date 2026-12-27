//! The high band: copies of the low band, adjusted to the coded envelope.
use super::{
    bands::{BANDS, MAX_NOISE, Tables},
    parse::{Frame, Grid, Header},
    qmf::Slot,
    tables::NOISE,
};

/// Slots of the filter banks in one time slot of a grid.
pub const RATE: usize = 2;
/// Slots of the low band before the first one of the high band, for the
/// prediction.
pub const BEFORE: usize = 2;
/// Slots that the high band can have beyond the end of a frame.
pub const BEYOND: usize = 6;
/// Slots for the analysis of the low band.
const ANALYZED: usize = 38;

/// Gains and noise levels of the slots before.
type Past = [[f32; BANDS]; 4];

/// What the high band of one channel keeps from frame to frame.
pub struct High {
    inverse: [u8; MAX_NOISE],
    chirp: [f32; MAX_NOISE],
    sines: [bool; BANDS],
    // The last frame ended with an attack at the start of this one.
    transient: bool,
    gains: Past,
    noises: Past,
    noise_index: usize,
    sine_index: usize,
    fresh: bool,
}

/// Coefficients of a linear prediction for each band of the low band.
struct Prediction {
    first: Slot,
    second: Slot,
}

impl Prediction {
    fn new(low: &[Slot], end: usize) -> Self {
        // Sums of products of slots with the distances in their names.
        let mut sums = [[0f32; BANDS]; 8];
        let [
            zero_one_re,
            zero_one_im,
            zero_two_re,
            zero_two_im,
            rest @ ..,
        ] = &mut sums;
        let [one_two_re, one_two_im, one_one, two_two] = rest;
        for slots in low[..ANALYZED + BEFORE].windows(3) {
            let [z, y, x] = slots else { continue };
            for k in 1..end {
                zero_one_re[k] += x.re[k] * y.re[k] + x.im[k] * y.im[k];
                zero_one_im[k] += x.im[k] * y.re[k] - x.re[k] * y.im[k];
                zero_two_re[k] += x.re[k] * z.re[k] + x.im[k] * z.im[k];
                zero_two_im[k] += x.im[k] * z.re[k] - x.re[k] * z.im[k];
                one_two_re[k] += y.re[k] * z.re[k] + y.im[k] * z.im[k];
                one_two_im[k] += y.im[k] * z.re[k] - y.re[k] * z.im[k];
                one_one[k] += y.re[k] * y.re[k] + y.im[k] * y.im[k];
                two_two[k] += z.re[k] * z.re[k] + z.im[k] * z.im[k];
            }
        }
        let (mut first, mut second) = (Slot::ZERO, Slot::ZERO);
        for k in 1..end {
            let (ar, ai) = (zero_one_re[k], zero_one_im[k]);
            let (br, bi) = (zero_two_re[k], zero_two_im[k]);
            let (cr, ci) = (one_two_re[k], one_two_im[k]);
            let determinant = two_two[k] * one_one[k] - (cr * cr + ci * ci) / (1. + 1e-6);
            let (mut sr, mut si) = (0., 0.);
            if determinant != 0. {
                sr = (ar * cr - ai * ci - br * one_one[k]) / determinant;
                si = (ai * cr + ar * ci - bi * one_one[k]) / determinant;
            }
            let (mut fr, mut fi) = (0., 0.);
            if one_one[k] != 0. {
                fr = -(ar + sr * cr + si * ci) / one_one[k];
                fi = -(ai + si * cr - sr * ci) / one_one[k];
            }
            // Written so that values that are not finite fail too.
            if fr * fr + fi * fi < 16. && sr * sr + si * si < 16. {
                (first.re[k], first.im[k]) = (fr, fi);
                (second.re[k], second.im[k]) = (sr, si);
            }
        }
        Self { first, second }
    }
}

/// Values for each band of the high band in one envelope, from its start.
struct Levels {
    wanted: [f32; BANDS],
    present: [f32; BANDS],
    gain: [f32; BANDS],
    noise: [f32; BANDS],
    sine: [f32; BANDS],
}

impl High {
    pub fn new() -> Self {
        Self {
            inverse: [0; MAX_NOISE],
            chirp: [0.; MAX_NOISE],
            sines: [false; BANDS],
            transient: false,
            gains: [[0.; BANDS]; 4],
            noises: [[0.; BANDS]; 4],
            noise_index: 0,
            sine_index: 0,
            fresh: true,
        }
    }

    /// Forget what belongs to other band tables.
    pub fn restart(&mut self) {
        *self = Self {
            sines: self.sines,
            transient: self.transient,
            sine_index: self.sine_index,
            ..Self::new()
        };
    }

    /// Strength of the prediction for each noise band.
    fn update_chirp(&mut self, frame: &Frame) {
        // For the previous and the current mode.
        const STRENGTH: [[f32; 4]; 4] = [
            [0., 0.6, 0.9, 0.98],
            [0.6, 0.75, 0.9, 0.98],
            [0., 0.75, 0.9, 0.98],
            [0., 0.75, 0.9, 0.98],
        ];
        for (n, chirp) in self.chirp.iter_mut().enumerate() {
            let mode = usize::from(frame.inverse[n]);
            let wanted = STRENGTH[usize::from(self.inverse[n])][mode];
            let keep = if wanted < *chirp { 0.25 } else { 0.09375 };
            let new = wanted * (1. - keep) + *chirp * keep;
            *chirp = if new < 0.015625 {
                0.
            } else {
                new.min(0.99609375)
            };
        }
        self.inverse = frame.inverse;
    }

    /// Make the high band of a frame. `low` starts [`BEFORE`] slots before
    /// `high`.
    pub fn run(
        &mut self,
        header: &Header,
        tables: &Tables,
        frame: &Frame,
        low: &[Slot],
        high: &mut [Slot],
    ) {
        self.update_chirp(frame);
        let grid = &frame.grid;
        let slots =
            RATE * usize::from(grid.borders[0])..RATE * usize::from(grid.borders[grid.count]);
        self.copy(tables, low, high, slots);
        self.adjust(header, tables, frame, high);
    }

    fn copy(
        &self,
        tables: &Tables,
        low: &[Slot],
        high: &mut [Slot],
        slots: std::ops::Range<usize>,
    ) {
        let prediction = Prediction::new(low, tables.low_end);
        // Coefficients of the band that each one is copied from.
        let (mut first, mut second) = (Slot::ZERO, Slot::ZERO);
        for patch in &tables.patches {
            for i in 0..patch.count {
                let (from, to) = (patch.from + i, patch.to + i);
                let ends = &tables.noise[1..];
                let band = ends.partition_point(|&end| usize::from(end) <= to);
                let chirp = self.chirp[band.min(MAX_NOISE - 1)];
                first.re[to] = chirp * prediction.first.re[from];
                first.im[to] = chirp * prediction.first.im[from];
                second.re[to] = chirp * chirp * prediction.second.re[from];
                second.im[to] = chirp * chirp * prediction.second.im[from];
            }
        }
        // The low band of a slot where its copies go.
        let copied = |slot: &Slot| {
            let mut copy = Slot::ZERO;
            for p in &tables.patches {
                let (to, from) = (p.to..p.to + p.count, p.from..p.from + p.count);
                copy.re[to.clone()].copy_from_slice(&slot.re[from.clone()]);
                copy.im[to].copy_from_slice(&slot.im[from]);
            }
            copy
        };
        let (mut z, mut y) = (copied(&low[slots.start]), copied(&low[slots.start + 1]));
        let (a, b) = (&first, &second);
        for l in slots {
            let x = copied(&low[l + 2]);
            high[l].re = std::array::from_fn(|k| {
                x.re[k] + a.re[k] * y.re[k] - a.im[k] * y.im[k] + b.re[k] * z.re[k]
                    - b.im[k] * z.im[k]
            });
            high[l].im = std::array::from_fn(|k| {
                x.im[k]
                    + a.im[k] * y.re[k]
                    + a.re[k] * y.im[k]
                    + b.im[k] * z.re[k]
                    + b.re[k] * z.im[k]
            });
            (z, y) = (y, x);
        }
    }

    fn adjust(&mut self, header: &Header, tables: &Tables, frame: &Frame, high: &mut [Slot]) {
        let grid = &frame.grid;
        let (start, end) = (tables.start(), tables.end());
        // The sines are in the middle of their bands.
        let mut sines = [false; BANDS];
        for (b, edge) in tables.envelope[1].windows(2).enumerate() {
            if frame.sines.0 >> b & 1 != 0 {
                sines[(usize::from(edge[0]) + usize::from(edge[1])) / 2] = true;
            }
        }
        let mut noise_part = 0;
        for e in 0..grid.count {
            if e > 0 && noise_part + 1 < grid.noise_count {
                noise_part += usize::from(grid.borders[e] == grid.noise_borders[noise_part + 1]);
            }
            let transient = usize::from(grid.transient.unwrap_or(0));
            let attack = grid.transient == Some(e as u8) || e == 0 && self.transient;
            let slots = &mut high
                [RATE * usize::from(grid.borders[e])..RATE * usize::from(grid.borders[e + 1])];
            // A new sine starts with the attack.
            let active: [bool; BANDS] =
                std::array::from_fn(|k| sines[k] && (e >= transient || self.sines[k]));
            let mut levels = self.levels(
                header,
                tables,
                (
                    &tables.envelope[usize::from(grid.fine[e])],
                    &frame.envelopes[e].0,
                ),
                &frame.noise[noise_part],
                &active,
                attack,
                slots,
            );
            limit(header, tables, &mut levels, attack);
            if self.fresh {
                self.gains = [levels.gain; 4];
                self.noises = [levels.noise; 4];
                self.fresh = false;
            }
            self.apply(&levels, attack, header.smooth, start..end, slots);
        }
        self.sines = sines;
        self.transient = ends_with_attack(grid);
    }

    /// Compare the energies with the coded ones.
    #[allow(clippy::too_many_arguments)]
    fn levels(
        &self,
        header: &Header,
        tables: &Tables,
        (edges, envelope): (&[u8], &[f32]),
        noise: &[f32; MAX_NOISE],
        active: &[bool; BANDS],
        attack: bool,
        slots: &[Slot],
    ) -> Levels {
        let (start, end) = (tables.start(), tables.end());
        let mut levels = Levels {
            wanted: [0.; BANDS],
            present: [0.; BANDS],
            gain: [0.; BANDS],
            noise: [0.; BANDS],
            sine: [0.; BANDS],
        };
        for slot in slots {
            let bands = slot.re[start..end].iter().zip(&slot.im[start..end]);
            for (sum, (re, im)) in levels.present[start..end].iter_mut().zip(bands) {
                *sum += re * re + im * im;
            }
        }
        let share = 1. / slots.len() as f32;
        levels.present.iter_mut().for_each(|v| *v *= share);
        let mut noise_band = 0;
        for (edge, &wanted) in edges.windows(2).zip(envelope) {
            let bands = usize::from(edge[0])..usize::from(edge[1]);
            if !header.interpolate {
                let present = &mut levels.present[bands.clone()];
                let mean = present.iter().sum::<f32>() / present.len() as f32;
                present.fill(mean);
            }
            let with_sine = active[bands.clone()].contains(&true);
            for k in bands {
                while k >= usize::from(tables.noise[noise_band + 1]) {
                    noise_band += 1;
                }
                let q = noise[noise_band];
                let present = levels.present[k] + 1.;
                levels.wanted[k] = wanted;
                levels.noise[k] = (wanted * q / (1. + q)).sqrt();
                levels.gain[k] = if with_sine {
                    (wanted * q / ((1. + q) * present)).sqrt()
                } else if attack {
                    (wanted / present).sqrt()
                } else {
                    (wanted / ((1. + q) * present)).sqrt()
                };
                if active[k] {
                    levels.sine[k] = (wanted / (1. + q)).sqrt();
                }
            }
        }
        levels
    }

    fn apply(
        &mut self,
        levels: &Levels,
        attack: bool,
        smooth: bool,
        bands: std::ops::Range<usize>,
        slots: &mut [Slot],
    ) {
        // For the current slot and the ones before.
        const WEIGHTS: [f32; 5] = [
            0.333_333_33,
            0.301_502_83,
            0.218_169_5,
            0.115_163_83,
            0.031_830_5,
        ];
        let smooth = smooth && !attack;
        let weighted = |past: &Past, now: &[f32; BANDS]| {
            let mut sum = [0f32; BANDS];
            for k in 0..BANDS {
                sum[k] = WEIGHTS[0] * now[k]
                    + WEIGHTS[1] * past[0][k]
                    + WEIGHTS[2] * past[1][k]
                    + WEIGHTS[3] * past[2][k]
                    + WEIGHTS[4] * past[3][k];
            }
            sum
        };
        let (mut gain, mut noise) = (levels.gain, levels.noise);
        for slot in slots {
            if smooth {
                gain = weighted(&self.gains, &levels.gain);
                noise = weighted(&self.noises, &levels.noise);
            }
            for (past, now) in [
                (&mut self.gains, &levels.gain),
                (&mut self.noises, &levels.noise),
            ] {
                past.copy_within(..3, 1);
                past[0] = *now;
            }
            let quarter = self.sine_index;
            self.sine_index = (quarter + 1) % 4;
            for k in bands.clone() {
                self.noise_index = (self.noise_index + 1) % NOISE.len();
                let (re, im) = (&mut slot.re[k], &mut slot.im[k]);
                *re *= gain[k];
                *im *= gain[k];
                let sine = levels.sine[k];
                if sine != 0. {
                    let turned = if k % 2 == 0 { sine } else { -sine };
                    match quarter {
                        0 => *re += sine,
                        1 => *im += turned,
                        2 => *re -= sine,
                        _ => *im -= turned,
                    }
                } else if !attack {
                    let random = NOISE[self.noise_index];
                    *re += noise[k] * random[0];
                    *im += noise[k] * random[1];
                }
            }
        }
    }
}

fn ends_with_attack(grid: &Grid) -> bool {
    grid.transient.is_some_and(|t| usize::from(t) == grid.count)
}

/// Keep the gains from raising single bands too far.
fn limit(header: &Header, tables: &Tables, levels: &mut Levels, attack: bool) {
    const LIMITS: [f32; 4] = [0.70795, 1., 1.41254, 1e10];
    const MOST: f32 = 1e5;
    const BOOST: f32 = 1.584_893_2;
    const TINY: f32 = 1e-12;
    for edge in tables.limiter.windows(2) {
        let bands = usize::from(edge[0])..usize::from(edge[1]);
        let wanted: f32 = levels.wanted[bands.clone()].iter().sum();
        let present: f32 = levels.present[bands.clone()].iter().sum();
        let average = ((wanted + TINY) / (present + TINY)).sqrt();
        let most = (average * LIMITS[usize::from(header.limiter_gains)]).min(MOST);
        let mut result = 0.;
        for k in bands.clone() {
            if levels.gain[k] > most {
                levels.noise[k] *= most / levels.gain[k];
                levels.gain[k] = most;
            }
            result += levels.gain[k] * levels.gain[k] * levels.present[k];
            if levels.sine[k] != 0. {
                result += levels.sine[k] * levels.sine[k];
            } else if !attack {
                result += levels.noise[k] * levels.noise[k];
            }
        }
        let boost = ((wanted + TINY) / (result + TINY)).sqrt().min(BOOST);
        for k in bands {
            levels.gain[k] *= boost;
            levels.noise[k] *= boost;
            levels.sine[k] *= boost;
        }
    }
}
