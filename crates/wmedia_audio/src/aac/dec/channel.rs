//! Syntax and tools of one channel or a pair in the core stream.
use super::bits::{Bits, Coder};
use crate::aac::{
    Error,
    tables::{TNS_BANDS, widths},
    transform::{FRAME, SHORT, Sequence},
};

/// Most scalefactor bands of a window.
pub const MAX_BANDS: usize = 51;
const ZERO: u8 = 0;
const RESERVED: u8 = 12;
const NOISE: u8 = 13;
const OPPOSITE: u8 = 14;
const IN_PHASE: u8 = 15;

/// Scalefactor bands of one core sample rate.
pub struct Bands {
    // First line of each band and the end of the last, for long and short
    // windows.
    offsets: [Vec<u16>; 2],
    tns: [u8; 2],
}

impl Bands {
    /// The standard assigns a range of rates to each table.
    pub fn new(rate: u32) -> Self {
        const LIMITS: [u32; 11] = [
            92_017, 75_132, 55_426, 46_009, 37_566, 27_713, 23_004, 18_783, 13_856, 11_502, 9_391,
        ];
        let index = LIMITS.iter().position(|&l| rate >= l).unwrap_or(11);
        let offsets = widths(index).map(|widths| {
            let mut at = 0;
            let ends = widths.iter().map(|w| {
                at += w;
                at
            });
            std::iter::once(0).chain(ends).collect()
        });
        Self {
            offsets,
            tns: TNS_BANDS[index],
        }
    }
}

/// Windows of a frame.
#[derive(Clone, Copy)]
pub struct Windows {
    pub sequence: Sequence,
    pub shape: usize,
    bands: usize,
    // Windows in each group.
    groups: [u8; 8],
    group_count: usize,
}

impl Default for Windows {
    fn default() -> Self {
        Self {
            sequence: Sequence::Long,
            shape: 0,
            bands: 0,
            groups: [1; 8],
            group_count: 1,
        }
    }
}

impl Windows {
    fn read(bits: &mut Bits, bands: &Bands) -> Result<Self, Error> {
        bits.skip(1); // reserved
        let sequence = match bits.get(2) {
            0 => Sequence::Long,
            1 => Sequence::Start,
            2 => Sequence::Short,
            _ => Sequence::Stop,
        };
        let mut windows = Self {
            sequence,
            shape: bits.get(1) as usize,
            ..Self::default()
        };
        if windows.is_short() {
            windows.bands = bits.get(4) as usize;
            for _ in 0..7 {
                if bits.flag() {
                    windows.groups[windows.group_count - 1] += 1;
                } else {
                    windows.group_count += 1;
                }
            }
        } else {
            windows.bands = bits.get(6) as usize;
            // Prediction belongs to other object types.
            if bits.flag() {
                return Err(Error::Damaged);
            }
        }
        if windows.bands >= bands.offsets[usize::from(windows.is_short())].len() {
            return Err(Error::Damaged);
        }
        Ok(windows)
    }

    /// Whether the frame has eight short windows.
    pub fn is_short(&self) -> bool {
        self.sequence == Sequence::Short
    }

    // First window and number of windows of each group.
    fn groups(&self) -> impl Iterator<Item = (usize, usize)> {
        let mut first = 0;
        self.groups[..self.group_count].iter().map(move |&n| {
            first += usize::from(n);
            (first - usize::from(n), n.into())
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Filter {
    // Bands from the bottom up to the end of the filter.
    first: u8,
    last: u8,
    order: u8,
    down: bool,
    coefficients: [f32; 12],
}

/// Spectrum of one channel in one frame.
pub struct Channel {
    pub windows: Windows,
    pub spectrum: Box<[f32; FRAME]>,
    // Codebook and gain of each band, by group.
    books: [[u8; MAX_BANDS]; 8],
    gains: [[f32; MAX_BANDS]; 8],
    filters: [[Filter; 3]; 8],
    shaped: bool,
}

/// Pseudo-random numbers for noise substitution.
pub struct Random(u32);

impl Default for Random {
    fn default() -> Self {
        Self(0x2545_f491)
    }
}

impl Random {
    /// Use high product bits so equal 1024-sample steps vary even the low
    /// bits of the initial state. The generator within a packet is unchanged.
    pub(super) fn at(sample: i64) -> Self {
        let mixed = (sample as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        Self(Self::default().0 ^ (mixed >> 32) as u32)
    }

    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0 as i32 as f32
    }
}

// A quarter of the exponent is the unit of all gains.
fn gain(quarters: i32) -> f32 {
    const ROOTS: [f32; 4] = [1., 1.189_207_1, std::f32::consts::SQRT_2, 1.681_792_9];
    // The clamped exponents (-100..=100) stay in the normal f32 range.
    // Scaling by an integral power of two only changes the exponent.
    debug_assert!((-400..=400).contains(&quarters));
    let root = ROOTS[(quarters & 3) as usize].to_bits();
    f32::from_bits(root.wrapping_add(((quarters >> 2) as u32) << 23))
}

impl Channel {
    pub fn new() -> Self {
        Self {
            windows: Windows::default(),
            spectrum: Box::new([0.; FRAME]),
            books: [[ZERO; MAX_BANDS]; 8],
            gains: [[0.; MAX_BANDS]; 8],
            filters: [[Filter::default(); 3]; 8],
            shaped: false,
        }
    }

    /// Prepare for a frame without this channel.
    pub fn silence(&mut self) {
        self.windows = Windows {
            shape: self.windows.shape,
            ..Windows::default()
        };
        self.spectrum.fill(0.);
        self.shaped = false;
    }

    /// Read a channel stream. A pair can share the windows.
    pub fn read(
        &mut self,
        bits: &mut Bits,
        bands: &Bands,
        coder: &Coder,
        random: &mut Random,
        shared: Option<Windows>,
    ) -> Result<(), Error> {
        let global = bits.get(8) as i32;
        self.windows = match shared {
            Some(windows) => windows,
            None => Windows::read(bits, bands)?,
        };
        self.sections(bits)?;
        self.scalefactors(bits, coder, global)?;
        let short = self.windows.is_short();
        let pulses = match bits.flag() {
            true if short => return Err(Error::Damaged),
            true => Some(Pulses::read(bits)),
            false => None,
        };
        self.shaped = bits.flag();
        if self.shaped {
            self.noise_shaping(bits, bands)?;
        }
        // Gain control belongs to another object type.
        if bits.flag() {
            return Err(Error::Damaged);
        }
        self.coefficients(bits, bands, coder, random)?;
        if let Some(pulses) = pulses {
            pulses.apply(self, bands, coder)?;
        }
        if bits.over() {
            return Err(Error::Damaged);
        }
        Ok(())
    }

    /// Go through the bands of all groups that have coefficients.
    pub fn each_coded(&self, mut run: impl FnMut(usize, usize)) {
        for (group, books) in self.books[..self.windows.group_count].iter().enumerate() {
            for (band, book) in books[..self.windows.bands].iter().enumerate() {
                if *book != ZERO {
                    run(group, band);
                }
            }
        }
    }

    /// Go through group, band, window and lines of the bands with
    /// coefficients. Noise shaping can spread sound to the others.
    pub fn each_coded_line(
        &self,
        bands: &Bands,
        mut run: impl FnMut(usize, usize, usize, std::ops::Range<usize>),
    ) {
        let offsets = &bands.offsets[usize::from(self.windows.is_short())];
        for (group, (first, count)) in self.windows.groups().enumerate() {
            for (band, edge) in offsets.windows(2).take(self.windows.bands).enumerate() {
                if self.books[group][band] == ZERO {
                    continue;
                }
                for window in first..first + count {
                    run(group, band, window, edge[0].into()..edge[1].into());
                }
            }
        }
    }

    fn sections(&mut self, bits: &mut Bits) -> Result<(), Error> {
        let (size, escape) = if self.windows.is_short() {
            (3, 7)
        } else {
            (5, 31)
        };
        for books in &mut self.books[..self.windows.group_count] {
            let mut books = &mut books[..self.windows.bands];
            while !books.is_empty() {
                let book = bits.get(4) as u8;
                let mut length = 0;
                loop {
                    let more = bits.get(size) as usize;
                    length += more;
                    if more != escape || length > books.len() {
                        break;
                    }
                }
                if book == RESERVED || length > books.len() || bits.over() {
                    return Err(Error::Damaged);
                }
                let (now, rest) = books.split_at_mut(length);
                now.fill(book);
                books = rest;
            }
        }
        Ok(())
    }

    fn scalefactors(&mut self, bits: &mut Bits, coder: &Coder, global: i32) -> Result<(), Error> {
        let (mut scale, mut position) = (global, 0);
        let mut noise = None;
        for (books, gains) in self
            .books
            .iter()
            .zip(&mut self.gains)
            .take(self.windows.group_count)
        {
            for (&book, out) in books.iter().zip(gains).take(self.windows.bands) {
                *out = match book {
                    ZERO => 0.,
                    IN_PHASE | OPPOSITE => {
                        position += coder.scale(bits);
                        gain((-position).clamp(-400, 400))
                    }
                    NOISE => {
                        let level = match noise {
                            None => global - 90 + bits.get(9) as i32 - 256,
                            Some(level) => level + coder.scale(bits),
                        };
                        noise = Some(level);
                        gain(level.clamp(-400, 200))
                    }
                    _ => {
                        scale += coder.scale(bits);
                        if !(0..256).contains(&scale) {
                            return Err(Error::Damaged);
                        }
                        gain(scale - 100)
                    }
                };
            }
        }
        Ok(())
    }

    fn noise_shaping(&mut self, bits: &mut Bits, bands: &Bands) -> Result<(), Error> {
        let short = self.windows.is_short();
        let (count_bits, length_bits, order_bits) = if short { (1, 4, 3) } else { (2, 6, 5) };
        let all = bands.offsets[usize::from(short)].len() as u8 - 1;
        let windows = if short { 8 } else { 1 };
        for filters in &mut self.filters[..windows] {
            *filters = Default::default();
            let count = bits.get(count_bits) as usize;
            let resolution = if count > 0 { 3 + bits.get(1) } else { 0 };
            let mut last = all;
            for filter in &mut filters[..count] {
                let first = last.saturating_sub(bits.get(length_bits) as u8);
                filter.last = std::mem::replace(&mut last, first);
                filter.first = first;
                let order = bits.get(order_bits) as usize;
                if order == 0 {
                    continue;
                }
                if order > if short { 7 } else { 12 } {
                    return Err(Error::Damaged);
                }
                filter.order = order as u8;
                filter.down = bits.flag();
                let size = resolution - bits.get(1);
                filter.coefficients = prediction(resolution, order, || {
                    // Sign extension.
                    (bits.get(size) << (32 - size)) as i32 >> (32 - size)
                });
            }
        }
        Ok(())
    }

    fn coefficients(
        &mut self,
        bits: &mut Bits,
        bands: &Bands,
        coder: &Coder,
        random: &mut Random,
    ) -> Result<(), Error> {
        self.spectrum.fill(0.);
        let offsets = &bands.offsets[usize::from(self.windows.is_short())];
        for (g, (first, count)) in self.windows.groups().enumerate() {
            for (b, edge) in offsets.windows(2).take(self.windows.bands).enumerate() {
                let (book, gain) = (self.books[g][b], self.gains[g][b]);
                if matches!(book, ZERO | OPPOSITE | IN_PHASE) {
                    continue;
                }
                for w in first..first + count {
                    let start = w * SHORT;
                    let lines = start + usize::from(edge[0])..start + usize::from(edge[1]);
                    let out = &mut self.spectrum[lines];
                    if book == NOISE {
                        let mut energy = 0.;
                        for v in &mut *out {
                            *v = random.next();
                            energy += *v * *v;
                        }
                        let gain = gain / energy.sqrt();
                        out.iter_mut().for_each(|v| *v *= gain);
                    } else if !coder.band(bits, book, gain, out) {
                        return Err(Error::Damaged);
                    }
                }
            }
        }
        Ok(())
    }

    /// Filter the spectrum so that the noise follows the signal in time.
    pub fn shape_noise(&mut self, bands: &Bands) {
        if !self.shaped {
            return;
        }
        let short = usize::from(self.windows.is_short());
        let offsets = &bands.offsets[short];
        let limit = bands.tns[short].min(self.windows.bands as u8);
        let length = if short == 1 { SHORT } else { FRAME };
        for (spectrum, filters) in self.spectrum.chunks_exact_mut(length).zip(&self.filters) {
            for f in filters.iter().filter(|f| f.order > 0) {
                let edge = |band: u8| usize::from(offsets[usize::from(band.min(limit))]);
                let lines = &mut spectrum[edge(f.first)..edge(f.last)];
                let coefficients = &f.coefficients[..f.order.into()];
                if f.down {
                    predict(lines.iter_mut().rev(), coefficients);
                } else {
                    predict(lines.iter_mut(), coefficients);
                }
            }
        }
    }
}

// Add the prediction from earlier results.
fn predict<'a>(lines: impl Iterator<Item = &'a mut f32>, coefficients: &[f32]) {
    // A fixed order lets the compiler keep the history in registers
    // without changing the order of the floating-point operations.
    fn filter<'a, const N: usize>(lines: impl Iterator<Item = &'a mut f32>, c: &[f32]) {
        let c = &c[..N];
        let mut state = [0f32; N];
        for v in lines {
            let mut sum = *v;
            for i in 0..N {
                sum -= state[i] * c[i];
            }
            state.copy_within(..N - 1, 1);
            state[0] = sum;
            *v = sum;
        }
    }
    match coefficients.len() {
        1 => filter::<1>(lines, coefficients),
        2 => filter::<2>(lines, coefficients),
        3 => filter::<3>(lines, coefficients),
        4 => filter::<4>(lines, coefficients),
        5 => filter::<5>(lines, coefficients),
        6 => filter::<6>(lines, coefficients),
        7 => filter::<7>(lines, coefficients),
        8 => filter::<8>(lines, coefficients),
        9 => filter::<9>(lines, coefficients),
        10 => filter::<10>(lines, coefficients),
        11 => filter::<11>(lines, coefficients),
        12 => filter::<12>(lines, coefficients),
        _ => unreachable!("validated TNS order"),
    }
}

// Turn quantized reflection coefficients into those of a direct filter.
fn prediction(resolution: u32, order: usize, mut next: impl FnMut() -> i32) -> [f32; 12] {
    let half = f64::from(1 << (resolution - 1));
    let mut a = [0f64; 12];
    for m in 0..order {
        let q = f64::from(next());
        let steps = if q >= 0. { half - 0.5 } else { half + 0.5 };
        let k = (q * std::f64::consts::FRAC_PI_2 / steps).sin();
        let before = a;
        for i in 0..m {
            a[i] += k * before[m - 1 - i];
        }
        a[m] = k;
    }
    a.map(|v| v as f32)
}

// Single lines added to a long spectrum.
struct Pulses {
    band: usize,
    // Distance to the previous line and amount.
    list: [(u8, u8); 4],
    count: usize,
}

impl Pulses {
    fn read(bits: &mut Bits) -> Self {
        let count = bits.get(2) as usize + 1;
        let band = bits.get(6) as usize;
        let mut list = [(0, 0); 4];
        for p in &mut list[..count] {
            *p = (bits.get(5) as u8, bits.get(4) as u8);
        }
        Self { band, list, count }
    }

    fn apply(&self, channel: &mut Channel, bands: &Bands, coder: &Coder) -> Result<(), Error> {
        let offsets = &bands.offsets[0];
        let mut line = usize::from(*offsets.get(self.band).ok_or(Error::Damaged)?);
        for &(distance, amount) in &self.list[..self.count] {
            line += usize::from(distance);
            let value = channel.spectrum.get_mut(line).ok_or(Error::Damaged)?;
            let band = offsets.partition_point(|&o| usize::from(o) <= line) - 1;
            if band < channel.windows.bands && (1..RESERVED).contains(&channel.books[0][band]) {
                coder.pulse(value, amount.into(), channel.gains[0][band]);
            }
        }
        Ok(())
    }
}

/// Read a pair and undo its stereo coding.
pub fn read_pair(
    pair: &mut [Channel; 2],
    bits: &mut Bits,
    bands: &Bands,
    coder: &Coder,
    random: &mut Random,
) -> Result<(), Error> {
    let mut shared = None;
    let mut mask = 0;
    let mut used = [[false; MAX_BANDS]; 8];
    if bits.flag() {
        let windows = Windows::read(bits, bands)?;
        shared = Some(windows);
        mask = bits.get(2);
        for used in &mut used[..windows.group_count] {
            for used in &mut used[..windows.bands] {
                *used = match mask {
                    0 => false,
                    1 => bits.flag(),
                    2 => true,
                    _ => return Err(Error::Damaged),
                };
            }
        }
    }
    let [left, right] = pair;
    left.read(bits, bands, coder, random, shared)?;
    right.read(bits, bands, coder, random, shared)?;
    let Some(windows) = shared else {
        return Ok(());
    };
    let offsets = &bands.offsets[usize::from(windows.is_short())];
    for (g, (first, count)) in windows.groups().enumerate() {
        for (b, edge) in offsets.windows(2).take(windows.bands).enumerate() {
            let used = used[g][b];
            let (books, gains) = ([left.books[g][b], right.books[g][b]], right.gains[g][b]);
            let factor = match books {
                // The right channel is a copy of the left.
                [_, IN_PHASE] => Some(if used && mask == 1 { -gains } else { gains }),
                [_, OPPOSITE] => Some(if used && mask == 1 { gains } else { -gains }),
                // Both have the same noise.
                [NOISE, NOISE] if used => Some(gains / left.gains[g][b]),
                [NOISE, _] | [_, NOISE] => continue,
                _ if used => None,
                _ => continue,
            };
            for w in first..first + count {
                let start = w * SHORT;
                let lines = start + usize::from(edge[0])..start + usize::from(edge[1]);
                let l = &mut left.spectrum[lines.clone()];
                let r = &mut right.spectrum[lines];
                for (l, r) in l.iter_mut().zip(r) {
                    match factor {
                        Some(factor) => *r = *l * factor,
                        None => (*l, *r) = (*l + *r, *l - *r),
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_cover_the_spectrum_at_every_rate() {
        for rate in [
            96_000,
            88_200,
            64_000,
            48_000,
            44_100,
            32_000,
            24_000,
            22_050,
            16_000,
            12_000,
            11_025,
            8_000,
            7_350,
            1,
            1 << 24,
        ] {
            let bands = Bands::new(rate);
            let last = |i: usize| bands.offsets[i].last().copied();
            assert_eq!((last(0), last(1)), (Some(1024), Some(128)), "{rate}");
            for i in 0..2 {
                assert!(bands.offsets[i].len() <= MAX_BANDS + 1);
                assert!(usize::from(bands.tns[i]) < bands.offsets[i].len());
            }
        }
    }

    #[test]
    fn every_tns_order_matches_the_recurrence_in_both_directions() {
        let coefs: [f32; 12] = std::array::from_fn(|k| (k as f32 - 6.) / 64.);
        let input: [f32; 64] = std::array::from_fn(|i| (i * 17 % 23) as f32 - 11.);
        for order in 1..=12 {
            let c = &coefs[..order];
            for down in [false, true] {
                let mut expected = input;
                let mut actual = input;
                if down {
                    expected.reverse();
                    predict(actual.iter_mut().rev(), c);
                } else {
                    predict(actual.iter_mut(), c);
                }
                for i in 0..expected.len() {
                    for k in 0..order.min(i) {
                        expected[i] -= expected[i - 1 - k] * c[k];
                    }
                }
                if down {
                    expected.reverse();
                }
                assert_eq!(actual, expected, "order {order} down {down}");
            }
        }
    }

    #[test]
    fn gains_are_quarter_powers_of_two() {
        for q in -400..=400 {
            let wanted = 2f64.powf(f64::from(q) / 4.);
            assert_eq!(gain(q), wanted as f32, "{q}");
            assert!((f64::from(gain(q)) / wanted - 1.).abs() < 1e-6, "{q}");
        }
    }
}
