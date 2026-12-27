//! Scalefactor choice as a shortest path.
//!
//! Every band is quantized once at each useful step size, which gives its
//! bits and its noise relative to the masking threshold. A Viterbi search
//! over the bands then weighs both, including the price of scalefactor
//! differences. Trying another quality repeats only that cheap search.
use super::bits::{self, Lengths, MAX_LEVEL};
use super::psy::MAX_BANDS;

// Candidates per band, 1.5 dB apart.
const STEPS: usize = 30;
// Fixed-point scale of the path costs.
const UNIT: f32 = 16.;
const INFINITE: i32 = 1 << 29;
// Rounding offset. Below 0.4054, the usual value, small levels turn to zero
// more often, which saves more bits than it costs quality.
const ROUND: f32 = 0.38;
// Bits that a better scalefactor can save on both sides of a band.
const SLACK: f32 = 24.;

/// Values that depend only on a scalefactor or a level.
pub struct Tables {
    // Quantizer gain in the 3/4 power domain and the decoder's step.
    gain: [f32; 256],
    step: [f32; 256],
    power: Vec<f32>,
    pub lengths: Lengths,
    // Price of moving from scalefactor `s + k - 60` to `s`.
    rise: [i32; 121],
}

impl Tables {
    pub fn new() -> Self {
        Self {
            gain: std::array::from_fn(|s| 2f32.powf(-0.1875 * (s as f32 - 100.))),
            step: std::array::from_fn(|s| 2f32.powf(0.25 * (s as f32 - 100.))),
            power: (0..=MAX_LEVEL + 1)
                .map(|q| f64::from(q).powf(4. / 3.) as f32)
                .collect(),
            lengths: Lengths::new(),
            rise: std::array::from_fn(|k| (bits::scale_bits(60 - k as i32) as f32 * UNIT) as i32),
        }
    }
}

/// One contiguous band of the coded spectrum.
#[derive(Clone, Copy, Debug, Default)]
pub struct Band {
    pub start: u16,
    pub end: u16,
    /// Allowed noise energy.
    pub threshold: f32,
}

impl Band {
    pub fn range(&self) -> std::ops::Range<usize> {
        self.start.into()..self.end.into()
    }
}

#[derive(Clone, Copy)]
struct Options {
    // Coarsest scalefactor that still codes something. The rest follow
    // downwards.
    top: u8,
    count: u8,
    // Weighted distortion of leaving the band empty.
    empty: f32,
    bits: [u16; STEPS],
    distortion: [f32; STEPS],
}

// `root` is the 3/4 power of a magnitude. At 1.5 * 2^23 the low mantissa bits
// hold the rounded integer. Unlike a float-to-integer cast, which saturates,
// this vectorizes on every target.
#[inline(always)]
fn quantize(root: f32, gain: f32) -> i32 {
    ((root * gain + (ROUND - 0.5) + 12_582_912.).to_bits() & 0x3fff) as i32
}

fn quantize_band(q: &mut [i32], root: &[f32], spec: &[f32], gain: f32) {
    for ((q, r), x) in q.iter_mut().zip(root).zip(spec) {
        let v = quantize(*r, gain);
        *q = if *x < 0. { -v } else { v };
    }
}

/// Search state and result for one channel.
pub struct Channel {
    options: Vec<Options>,
    root: Vec<f32>,
    // Code lengths of every option, computed on first use. The entry for
    // codebook 0 marks the known ones.
    lengths: Vec<[[u32; 12]; STEPS]>,
    empty: [bool; MAX_BANDS],
    /// Quantized coefficients in coded order.
    pub levels: Vec<i32>,
    /// Scalefactor per band. Meaningful where a codebook is set.
    pub scales: [u8; MAX_BANDS],
    /// Codebook per band, zero when nothing is sent.
    pub books: [u8; MAX_BANDS],
    from: Vec<[u16; 256]>,
}

// Audible distortion for a ratio of noise to threshold. Growing a little
// slower than the noise spreads it over more bands.
fn distortion(ratio: f32) -> f32 {
    ratio.powf(0.8)
}

impl Channel {
    pub fn new() -> Self {
        let none = Options {
            top: 0,
            count: 0,
            empty: 0.,
            bits: [0; STEPS],
            distortion: [0.; STEPS],
        };
        Self {
            options: vec![none; MAX_BANDS],
            root: vec![0.; 1024],
            lengths: vec![[[0; 12]; STEPS]; MAX_BANDS],
            empty: [true; MAX_BANDS],
            levels: vec![0; 1024],
            scales: [0; MAX_BANDS],
            books: [0; MAX_BANDS],
            from: vec![[0; 256]; MAX_BANDS],
        }
    }

    /// Quantize every band at every step size that could win at `price` bits
    /// per unit of distortion or less.
    pub fn prepare(&mut self, t: &Tables, spec: &[f32], bands: &[Band], price: f32) {
        for ((band, o), known) in bands.iter().zip(&mut self.options).zip(&mut self.lengths) {
            for k in known {
                k[0] = 0;
            }
            let spec = &spec[band.range()];
            let root = &mut self.root[band.range()];
            for (r, x) in root.iter_mut().zip(spec) {
                let x = x.abs();
                *r = (x * x.sqrt()).sqrt();
            }
            let root = &*root;
            let peak = root.iter().fold(0f32, |m, &r| m.max(r));
            o.empty = distortion(super::psy::energy(spec) / band.threshold);
            o.count = 0;
            // The largest scalefactor whose step still rounds up the peak.
            let top = (100. + 16. / 3. * (peak / (1. - ROUND)).log2()).floor();
            if top < 0. || top.is_nan() {
                continue;
            }
            o.top = top.min(255.) as u8;
            let mut best = f32::MAX;
            let mut q = [0i32; 288];
            let q = &mut q[..spec.len()];
            let power = &t.power[..0x2000];
            for i in 0..STEPS.min(usize::from(o.top) + 1) {
                let s = usize::from(o.top) - i;
                let (gain, step) = (t.gain[s], t.step[s]);
                if peak * gain >= MAX_LEVEL as f32 {
                    break;
                }
                let mut noise = 0.;
                for ((q, r), x) in q.iter_mut().zip(root).zip(spec) {
                    *q = quantize(*r, gain);
                    let e = x.abs() - power[(*q & 0x1fff) as usize] * step;
                    noise += e * e;
                }
                let bits = t.lengths.tight(q, quantize(peak, gain));
                let ratio = noise / band.threshold;
                o.bits[i] = bits as u16;
                o.distortion[i] = distortion(ratio);
                o.count = i as u8 + 1;
                // Finer steps only add bits. Stop when no scalefactor
                // difference could make up for them, or far below the
                // threshold.
                best = best.min(bits as f32 + price * o.distortion[i]);
                if ratio < 0.05 || bits as f32 > best + SLACK {
                    break;
                }
            }
        }
    }

    /// Choose scalefactors and codebooks where one unit of distortion is
    /// worth `price` bits. Returns the bits of the dynamic part.
    pub fn search(
        &mut self,
        t: &Tables,
        spec: &[f32],
        bands: &[Band],
        groups: usize,
        price: f32,
    ) -> u32 {
        const NONE: usize = 256;
        const SKIP: u16 = u16::MAX;
        let price = price * UNIT;
        let cost = |d: f32| (d * price).min(1e6) as i32;
        // Cheapest path that ends at each scalefactor. No scalefactor has
        // been sent yet at the start.
        let mut paths = [INFINITE; 256];
        let mut start = 0i32;
        let (mut low, mut high) = (256usize, 0usize);
        for (o, from) in self.options.iter().zip(&mut self.from).take(bands.len()) {
            let empty = cost(o.empty);
            let mut next = [INFINITE; 256];
            from.fill(SKIP);
            for s in low..=high.min(255) {
                next[s] = (paths[s] + empty).min(INFINITE);
            }
            let old = low..(high + 1).min(256);
            let mut prices = [0i32; STEPS];
            let mut least = INFINITE;
            let count = usize::from(o.count);
            for (i, p) in prices[..count].iter_mut().enumerate() {
                *p = i32::from(o.bits[i]) * UNIT as i32 + cost(o.distortion[i]);
                least = least.min(*p);
            }
            for (i, &own) in prices[..count].iter().enumerate() {
                let s = usize::from(o.top) - i;
                // Too expensive for any scalefactor difference to matter.
                if own > least + (SLACK * UNIT) as i32 {
                    continue;
                }
                let mut best = start + t.rise[60];
                let mut arg = NONE;
                let first = old.start.max(s.saturating_sub(60));
                let last = old.end.min(s + 61);
                if first < last {
                    let paths = &paths[first..last];
                    let rise = &t.rise[60 + first - s..];
                    let price = |(p, r): (&i32, &i32)| p + r;
                    let min = paths.iter().zip(rise).map(price).min();
                    if let Some(min) = min.filter(|&m| m < best) {
                        best = min;
                        arg = first
                            + paths
                                .iter()
                                .zip(rise)
                                .map(price)
                                .position(|p| p == min)
                                .unwrap_or(0);
                    }
                }
                let total = (best + own).min(INFINITE - 1);
                if total < next[s] {
                    next[s] = total;
                    from[s] = arg as u16;
                }
                low = low.min(s);
                high = high.max(s);
            }
            start = (start + empty).min(INFINITE);
            paths = next;
        }
        let mut at = (0..256).min_by_key(|&s| paths[s]).unwrap_or(0);
        if start <= paths[at] {
            at = NONE;
        }
        for b in (0..bands.len()).rev() {
            self.scales[b] = at.min(255) as u8;
            self.books[b] = 0;
            if at != NONE && self.from[b][at] != SKIP {
                self.books[b] = 1;
                at = self.from[b][at].into();
            }
        }
        self.code(t, spec, bands, groups)
    }

    // Assign the real codebooks for the chosen scalefactors and count.
    fn code(&mut self, t: &Tables, spec: &[f32], bands: &[Band], groups: usize) -> u32 {
        let mut costs = [[0u32; 12]; MAX_BANDS];
        for (b, band) in bands.iter().enumerate() {
            if self.books[b] == 0 {
                // An empty band may stay inside a section. It then repeats
                // the scalefactor before it, which takes one bit.
                let width = u32::from(band.end - band.start);
                costs[b] = t.lengths.zeros(width);
                continue;
            }
            // Repeated searches mostly return to the same choices.
            let i = usize::from(self.options[b].top - self.scales[b]);
            let known = &mut self.lengths[b][i];
            if known[0] == 0 {
                let mut q = [0i32; 288];
                let q = &mut q[..band.range().len()];
                let gain = t.gain[usize::from(self.scales[b])];
                quantize_band(q, &self.root[band.range()], &spec[band.range()], gain);
                let max = q.iter().fold(0, |m, v| m.max(v.abs()));
                *known = t.lengths.all(q, max);
                known[0] = bits::UNUSABLE;
            }
            costs[b] = *known;
        }
        let per_group = bands.len() / groups;
        let mut total = 0;
        if per_group > 0 {
            for ((cost, books), empty) in costs[..bands.len()]
                .chunks(per_group)
                .zip(self.books.chunks_mut(per_group))
                .zip(self.empty.chunks_mut(per_group))
            {
                for (e, b) in empty.iter_mut().zip(&*books) {
                    *e = *b == 0;
                }
                total += bits::sections(cost, groups > 1, books);
            }
        }
        let first = (0..bands.len()).find(|&b| !self.empty[b]);
        let mut last = first.map_or(100, |b| self.scales[b]);
        for b in 0..bands.len() {
            if self.empty[b] {
                self.scales[b] = last;
            } else {
                total += bits::scale_bits(i32::from(self.scales[b]) - i32::from(last));
                last = self.scales[b];
            }
        }
        total
    }

    /// Produce the coefficients of the last search.
    pub fn finish(&mut self, t: &Tables, spec: &[f32], bands: &[Band]) {
        for (b, band) in bands.iter().enumerate() {
            let levels = &mut self.levels[band.range()];
            if self.empty[b] {
                levels.fill(0);
                continue;
            }
            let gain = t.gain[usize::from(self.scales[b])];
            quantize_band(levels, &self.root[band.range()], &spec[band.range()], gain);
        }
    }

    /// The scalefactor sent ahead of the differences.
    pub fn global_gain(&self, bands: usize) -> u8 {
        (0..bands)
            .find(|&b| self.books[b] != 0)
            .map_or(100, |b| self.scales[b])
    }
}
