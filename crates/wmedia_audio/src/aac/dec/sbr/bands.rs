//! Frequency bands that the header of the extension defines.
use super::parse::Header;
use crate::aac::Error;

/// Bands of the filter banks at the output rate.
pub const BANDS: usize = 64;
/// Most envelope bands.
pub const MAX_ENVELOPE: usize = 48;
/// Most noise bands.
pub const MAX_NOISE: usize = 5;
// Most copies of the low band.
const MAX_PATCHES: usize = 6;

/// Copies a range of the low band upwards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Patch {
    pub from: usize,
    pub to: usize,
    pub count: usize,
}

/// All tables contain the first filter band of each band and the end of the
/// last one.
pub struct Tables {
    /// Lowest band of the master table. The low band ends here.
    pub low_end: usize,
    /// Envelope bands in low and high resolution.
    pub envelope: [Vec<u8>; 2],
    pub noise: Vec<u8>,
    /// Bands in which the gains are limited together.
    pub limiter: Vec<u8>,
    pub patches: Vec<Patch>,
}

fn round_div(a: u32, b: u32) -> usize {
    ((2 * a + b) / (2 * b)) as usize
}

fn octaves(from: usize, to: usize) -> f64 {
    (to as f64 / from as f64).log2()
}

/// Widths that grow evenly on a logarithmic scale, sorted.
fn widths(from: usize, to: usize, count: usize) -> Vec<usize> {
    let ratio = to as f64 / from as f64;
    let edge = |i: usize| (from as f64 * ratio.powf(i as f64 / count as f64) + 0.5) as usize;
    let mut widths: Vec<_> = (0..count).map(|i| edge(i + 1) - edge(i)).collect();
    widths.sort_unstable();
    widths
}

fn start_band(rate: u32, index: usize) -> usize {
    const OFFSETS: [(u32, [i8; 16]); 7] = [
        (
            18_783,
            [-8, -7, -6, -5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7],
        ),
        (
            23_004,
            [-5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13],
        ),
        (
            27_713,
            [-5, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16],
        ),
        (
            35_777,
            [-6, -4, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16],
        ),
        (
            42_000,
            [-1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 13, 15, 17, 19],
        ),
        (
            75_132,
            [-4, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16, 20],
        ),
        (
            u32::MAX,
            [-2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16, 20, 24],
        ),
    ];
    // The rates that the standard has tables for.
    const RATES: [(u32, u32); 9] = [
        (18_783, 16_000),
        (23_004, 22_050),
        (27_713, 24_000),
        (35_777, 32_000),
        (42_000, 40_000),
        (46_009, 44_100),
        (55_426, 48_000),
        (75_132, 64_000),
        (92_017, 88_200),
    ];
    let nominal = RATES.iter().find(|(limit, _)| rate < *limit);
    let nominal = nominal.map_or(96_000, |(_, rate)| *rate);
    let offsets = OFFSETS.iter().find(|(limit, _)| rate < *limit);
    let offset = offsets.map_or(0, |(_, offsets)| offsets[index]);
    round_div(base(rate, 3_000) * 128, nominal).saturating_add_signed(offset.into())
}

// Frequencies in the standard grow with the rate in the same three steps.
fn base(rate: u32, lowest: u32) -> u32 {
    match rate {
        ..32_000 => lowest,
        32_000..64_000 => lowest * 4 / 3,
        _ => lowest * 5 / 3,
    }
}

fn stop_band(rate: u32, index: usize, start: usize) -> usize {
    let stop = match index {
        14 => 2 * start,
        15 => 3 * start,
        _ => {
            let first = round_div(base(rate, 6_000) * 128, rate);
            let steps = if first < BANDS {
                widths(first, BANDS, 13)
            } else {
                Vec::new()
            };
            first + steps.iter().take(index).sum::<usize>()
        }
    };
    stop.min(BANDS)
}

/// The table that all others select from.
fn master(header: &Header, rate: u32) -> Result<Vec<usize>, Error> {
    let start = start_band(rate, header.start.into());
    let stop = stop_band(rate, header.stop.into(), start);
    let most = match rate {
        ..44_100 => 48,
        44_100 => 35,
        44_101..48_000 => 48,
        _ => 32,
    };
    if start == 0 || stop <= start || stop - start > most {
        return Err(Error::Damaged);
    }
    let mut steps;
    if header.scale == 0 {
        let step = if header.alternate { 2 } else { 1 };
        let count = if header.alternate {
            (stop - start + 2) / 4 * 2
        } else {
            (stop - start) / 2 * 2
        };
        steps = vec![step; count];
        let mut left = (stop - start) as isize - (count * step) as isize;
        if count == 0 {
            return Err(Error::Damaged);
        }
        let mut lowest = 0;
        while left < 0 {
            steps[lowest] -= 1;
            lowest += 1;
            left += 1;
        }
        let mut highest = count;
        while left > 0 {
            highest = highest.checked_sub(1).ok_or(Error::Damaged)?;
            steps[highest] += 1;
            left -= 1;
        }
    } else {
        let bands = [12., 10., 8.][usize::from(header.scale) - 1];
        let split = if 10_000 * stop > 22_449 * start {
            2 * start
        } else {
            stop
        };
        let count =
            |from, to, warp: f64| 2 * (bands * octaves(from, to) / 2. / warp).round() as usize;
        steps = widths(start, split, count(start, split, 1.).max(1));
        if split < stop {
            let warp = if header.alternate { 1.3 } else { 1. };
            let mut upper = widths(split, stop, count(split, stop, warp).max(1));
            let last = upper.len() - 1;
            let largest = steps.last().copied().unwrap_or(0);
            if upper[0] < largest {
                let change = (largest - upper[0]).min((upper[last] - upper[0]) / 2);
                upper[0] += change;
                upper[last] -= change;
                upper.sort_unstable();
            }
            steps.extend(upper);
        }
        if steps[0] == 0 {
            return Err(Error::Damaged);
        }
    }
    let mut at = start;
    let ends = steps.iter().map(|step| {
        at += step;
        at
    });
    Ok(std::iter::once(start).chain(ends).collect())
}

fn patches(master: &[usize], start: usize, rate: u32) -> Result<Vec<Patch>, Error> {
    let (low, high) = (master[0], master[master.len() - 1]);
    let goal = round_div(2_048_000, rate);
    let mut goal = master.iter().copied().find(|&m| m >= goal).unwrap_or(high);
    let mut source = start - low + 1;
    let mut to = start;
    let mut patches: Vec<Patch> = Vec::new();
    let mut stuck = false;
    while to < high {
        let mut end = goal.max(to);
        let count = goal as isize - to as isize;
        if count >= low as isize - source as isize {
            // As much as the low band has, moved by an even number of bands.
            let stride = to.saturating_sub(source) & !1;
            let limit = low + stride;
            end = master.iter().copied().rfind(|&m| m <= limit).unwrap_or(low);
        }
        source = 1;
        if (goal as isize) - (end as isize) < 3 {
            goal = high;
        }
        if end <= to {
            if std::mem::replace(&mut stuck, true) {
                break;
            }
            continue;
        }
        stuck = false;
        let count = end - to;
        if count < 3 && !patches.is_empty() && end == high {
            break;
        }
        // Even, so that the frequencies keep their direction.
        let stride = (end - low + 1) & !1;
        if stride > to || patches.len() == MAX_PATCHES {
            return Err(Error::Damaged);
        }
        patches.push(Patch {
            from: to - stride,
            to,
            count,
        });
        to = end;
    }
    if patches.is_empty() {
        return Err(Error::Damaged);
    }
    Ok(patches)
}

fn limiter(low: &[u8], patches: &[Patch], per_octave: f64) -> Vec<u8> {
    let end = low[low.len() - 1];
    if per_octave == 0. {
        return vec![low[0], end];
    }
    let mut borders: Vec<u8> = patches.iter().map(|p| p.to as u8).collect();
    let mut edges: Vec<u8> = low.iter().chain(&borders[1..]).copied().collect();
    edges.sort_unstable();
    borders.push(end);
    let mut i = 1;
    while i < edges.len() {
        let [a, b] = [edges[i - 1], edges[i]];
        if octaves(a.into(), b.into()) * per_octave >= 0.49 {
            i += 1;
        } else if a == b || !borders.contains(&b) {
            edges.remove(i);
        } else if !borders.contains(&a) {
            edges.remove(i - 1);
        } else {
            i += 1;
        }
    }
    edges
}

impl Tables {
    /// `rate` is the sample rate that the extension works at.
    pub fn new(header: &Header, rate: u32) -> Result<Self, Error> {
        let master = master(header, rate)?;
        let xover = usize::from(header.crossover);
        if xover + 1 >= master.len() {
            return Err(Error::Damaged);
        }
        let high: Vec<u8> = master[xover..].iter().map(|&m| m as u8).collect();
        let count = high.len() - 1;
        // With an odd number, the first band stays alone.
        let odd = count % 2;
        let mut low = vec![high[0]];
        low.extend(high.iter().skip(2 - odd).step_by(2));
        let start = usize::from(high[0]);
        if start > 32 || count > MAX_ENVELOPE {
            return Err(Error::Damaged);
        }
        let end = usize::from(high[count]);
        let wanted = (f64::from(header.noise_bands) * octaves(start, end)).round();
        let noise_count = (wanted as usize).max(1);
        if noise_count > MAX_NOISE {
            return Err(Error::Damaged);
        }
        let mut noise = vec![low[0]];
        let mut at = 0;
        for left in (1..=noise_count).rev() {
            at += (low.len() - 1 - at) / left;
            noise.push(low[at]);
        }
        let patches = patches(&master, start, rate)?;
        let per_octave = [0., 1.2, 2., 3.][usize::from(header.limiter_bands)];
        Ok(Self {
            low_end: master[0],
            limiter: limiter(&low, &patches, per_octave),
            envelope: [low, high],
            noise,
            patches,
        })
    }

    /// First band of the extension.
    pub fn start(&self) -> usize {
        self.envelope[0][0].into()
    }

    /// End of the extension.
    pub fn end(&self) -> usize {
        self.envelope[0].last().copied().unwrap_or(0).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_header_gives_valid_tables_or_an_error() {
        let mut valid = 0;
        for rate in [
            16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 64_000, 88_200, 96_000, 14_700,
        ] {
            for n in 0..1u32 << 16 {
                let header = Header {
                    start: (n & 15) as u8,
                    stop: (n >> 4 & 15) as u8,
                    crossover: (n >> 8 & 7) as u8,
                    scale: (n >> 11 & 3) as u8,
                    alternate: n >> 13 & 1 != 0,
                    noise_bands: (n >> 14 & 3) as u8,
                    limiter_bands: (n >> 14 & 3) as u8,
                    ..Header::default()
                };
                let Ok(t) = Tables::new(&header, rate) else {
                    continue;
                };
                valid += 1;
                let (start, end) = (t.start(), t.end());
                for table in t.envelope.iter().chain([&t.noise, &t.limiter]) {
                    assert!(table.windows(2).all(|w| w[0] <= w[1]), "{header:?}");
                    let ends = (table[0], table[table.len() - 1]);
                    assert_eq!(ends, (start as u8, end as u8), "{header:?}");
                }
                let mut at = start;
                for p in &t.patches {
                    assert_eq!(p.to, at);
                    assert!(p.from + p.count <= t.low_end && p.to + p.count <= end);
                    at += p.count;
                }
            }
        }
        assert!(valid > 100_000, "{valid}");
    }
}
