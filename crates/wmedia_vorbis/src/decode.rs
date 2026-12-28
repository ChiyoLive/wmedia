//! Vorbis I §§4.3, 7–8. Decode floor and residue separately in spectral
//! order, undo channel coupling and lap blocks of potentially different sizes.
use super::{
    Bits, Error, Result,
    book::Book,
    ilog,
    setup::{Floor, Residue, Setup},
};
use std::f64::consts::FRAC_PI_2;
use wmedia_core::PcmBlock;
use wmedia_dsp::dct4::Dct4;

fn line(x0: usize, x1: usize, y0: i32, y1: i32, x: usize) -> i32 {
    y0 + (y1 - y0) * (x - x0) as i32 / (x1 - x0) as i32
}

impl Floor {
    fn curve(
        &self,
        b: &mut Bits<'_>,
        books: &[Book],
        out: &mut [f32],
        gain: &[f32; 256],
    ) -> Result<bool> {
        if !b.bit()? {
            return Ok(false);
        }
        let range = [256i32, 128, 86, 64][self.multiplier - 1];
        let n = ilog((range - 1) as usize);
        let mut y = [0i32; 65];
        y[0] = b.get(n)? as i32;
        y[1] = b.get(n)? as i32;
        if y[0] >= range || y[1] >= range {
            return Err(Error::Invalid);
        }
        let mut count = 2;
        for &i in &self.parts {
            let c = &self.classes[i];
            let mut word = match c.master {
                Some(master) => books[master].symbol(b)?,
                None => 0,
            };
            for _ in 0..c.size {
                let index = word & ((1 << c.bits) - 1);
                word >>= c.bits;
                if let Some(book) = c.books[index] {
                    y[count] = books[book].symbol(b)? as i32;
                }
                count += 1;
            }
        }
        let mut used = [false; 65];
        used[..2].fill(true);
        for (j, &(lo, hi)) in self.neighbors.iter().enumerate() {
            let i = j + 2;
            let p = line(self.x[lo], self.x[hi], y[lo], y[hi], self.x[i]);
            let high = range - p;
            let v = y[i];
            if v != 0 {
                used[lo] = true;
                used[hi] = true;
                used[i] = true;
            }
            y[i] = if v >= 2 * p.min(high) {
                if high > p { v } else { range - 1 - v }
            } else if v & 1 != 0 {
                p - ((v + 1) >> 1)
            } else {
                p + (v >> 1)
            };
            if !(0..range).contains(&y[i]) {
                return Err(Error::Invalid);
            }
        }
        let mut last = 0;
        for &i in self.order.iter().skip(1).filter(|&&i| used[i]) {
            let a = self.x[last];
            let z = self.x[i];
            let left = y[last] * self.multiplier as i32;
            let right = y[i] * self.multiplier as i32;
            let end = out.len().min(z);
            for (j, value) in out[a..end].iter_mut().enumerate() {
                *value = gain[line(a, z, left, right, a + j) as usize];
            }
            if z >= out.len() {
                return Ok(true);
            }
            last = i;
        }
        out[self.x[last]..].fill(gain[y[last] as usize * self.multiplier]);
        Ok(true)
    }
}

impl Residue {
    fn decode(
        &self,
        b: &mut Bits<'_>,
        books: &[Book],
        channels: &[usize],
        active: &[bool],
        out: &mut [Vec<f32>],
    ) -> Result<()> {
        if !channels.iter().any(|&ch| active[ch]) {
            return Ok(());
        }
        let interleaved = self.kind == 2;
        let outputs = if interleaved { 1 } else { channels.len() };
        let maximum = out[0].len() * if interleaved { channels.len() } else { 1 };
        let count = self.end.min(maximum).saturating_sub(self.begin) / self.size;
        let classbook = &books[self.classbook];
        let stride = classbook.dim;
        let mut classes = vec![vec![0usize; count]; outputs];
        for pass in 0..8 {
            for group in (0..count).step_by(stride) {
                if pass == 0 {
                    for (i, c) in classes.iter_mut().enumerate() {
                        if !interleaved && !active[channels[i]] {
                            continue;
                        }
                        let mut v = classbook.symbol(b)?;
                        for j in (0..stride).rev() {
                            if group + j < count {
                                c[group + j] = v % self.passes.len();
                            }
                            v /= self.passes.len();
                        }
                    }
                }
                for part in group..count.min(group + stride) {
                    let start = self.begin + part * self.size;
                    for (i, c) in classes.iter().enumerate() {
                        let ch = channels[i];
                        if !interleaved && !active[ch] {
                            continue;
                        }
                        let Some(index) = self.passes[c[part]][pass] else {
                            continue;
                        };
                        let book = &books[index];
                        if self.kind == 0 {
                            let step = self.size / book.dim;
                            for j in 0..step {
                                book.vector(b, |k, x| out[ch][start + j + k * step] += x)?;
                            }
                        } else {
                            for j in (0..self.size).step_by(book.dim) {
                                book.vector(b, |k, x| {
                                    if j + k >= self.size {
                                        return;
                                    }
                                    let pos = start + j + k;
                                    if interleaved {
                                        out[channels[pos % channels.len()]]
                                            [pos / channels.len()] += x;
                                    } else {
                                        out[ch][pos] += x;
                                    }
                                })?;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

struct Plan {
    dct: Dct4,
    slope: Vec<f32>,
}

impl Plan {
    fn new(n: usize) -> Self {
        let half = n / 2;
        let slope = (0..half)
            .map(|i| {
                let a = FRAC_PI_2 * (i as f64 + 0.5) / half as f64;
                (FRAC_PI_2 * a.sin().powi(2)).sin() as f32
            })
            .collect();
        Self {
            dct: Dct4::new(half, 1.),
            slope,
        }
    }
    fn inverse(&mut self, x: &mut [f32]) -> Vec<f32> {
        self.dct.run(x);
        let (a, b) = x.split_at(x.len() / 2);
        b.iter()
            .copied()
            .chain(x.iter().rev().map(|&v| -v))
            .chain(a.iter().map(|&v| -v))
            .collect()
    }
}

fn lap(prev: &[f32], current: &[f32], slope: &[f32]) -> Vec<f32> {
    let len = (prev.len() + current.len()) / 4;
    let start = (prev.len() - slope.len() * 2) / 4;
    let end = start + slope.len();
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&prev[prev.len() / 2..prev.len() / 2 + start]);
    let a = &prev[prev.len() / 2 + start..];
    let b = &current[current.len() / 2 + start - len..];
    for (i, &gain) in slope.iter().enumerate() {
        out.push(a[i] * slope[slope.len() - 1 - i] + b[i] * gain);
    }
    out.extend_from_slice(&current[current.len() / 2 + end - len..current.len() / 2]);
    out
}

/// Synthesis state for one Vorbis logical stream.
pub struct Decoder {
    config: Setup,
    plan: [Plan; 2],
    gain: [f32; 256],
    previous: Option<(usize, Vec<Vec<f32>>)>,
}

impl Decoder {
    /// Read the identification and setup packets concatenated in that order.
    pub fn new(init: &[u8]) -> Result<Self> {
        let config = Setup::read(init)?;
        let plan = config.modes.id.sizes.map(Plan::new);
        let gain = std::array::from_fn(|i| 10f64.powf((i as f64 - 255.) * 7. / 256.) as f32);
        Ok(Self {
            config,
            plan,
            gain,
            previous: None,
        })
    }

    /// Decode one packet. The first packet primes overlap. Container
    /// presentation bounds and timestamps belong to the caller.
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<PcmBlock>> {
        if data.len() > 1 << 20 {
            return Err(Error::Limit("Vorbis packet"));
        }
        let config = &self.config;
        let mut b = Bits::new(data);
        let (long, index) = config.modes.mode(&mut b)?;
        if long {
            b.get(2)?;
        } // Window flags. Both actual lengths are known at overlap.
        let id = config.modes.id;
        let which = usize::from(long);
        let n = id.sizes[which] / 2;
        let channels = id.media.channels.get() as usize;
        let mapping = &config.mappings[index];
        let mut floors = vec![vec![0.; n]; channels];
        let mut used = [false; 2];
        let mut complete = true;
        for (i, curve) in floors.iter_mut().enumerate() {
            let floor = &config.floors[mapping.submaps[mapping.mux[i]].0];
            match floor.curve(&mut b, &config.books, curve, &self.gain) {
                Ok(v) => used[i] = v,
                Err(Error::Truncated) => {
                    complete = false;
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        let mut active = used;
        for &(m, a) in &mapping.pairs {
            if active[m] || active[a] {
                active[m] = true;
                active[a] = true;
            }
        }
        let mut freq = vec![vec![0.; n]; channels];
        // Vorbis permits packet termination during floor or residue decoding.
        if complete {
            for (i, &(_, which)) in mapping.submaps.iter().enumerate() {
                let group: Vec<_> = (0..channels).filter(|&c| mapping.mux[c] == i).collect();
                let residue = &config.residues[which];
                match residue.decode(&mut b, &config.books, &group, &active, &mut freq) {
                    Ok(()) => {}
                    Err(Error::Truncated) => break,
                    Err(e) => return Err(e),
                }
            }
        }
        for &(m, a) in mapping.pairs.iter().rev() {
            for i in 0..n {
                let (mag, angle) = (freq[m][i], freq[a][i]);
                let delta = if mag > 0. { angle } else { -angle };
                if angle > 0. {
                    freq[a][i] = mag - delta;
                } else {
                    freq[m][i] = mag + delta;
                    freq[a][i] = mag;
                }
            }
        }
        let mut blocks = Vec::with_capacity(channels);
        for (ch, (spectrum, floor)) in freq.iter_mut().zip(floors).enumerate() {
            if used[ch] {
                for (x, scale) in spectrum.iter_mut().zip(floor) {
                    *x *= scale;
                }
                let block = self.plan[which].inverse(spectrum);
                if block.iter().any(|x| !x.is_finite()) {
                    return Err(Error::Invalid);
                }
                blocks.push(block);
            } else {
                blocks.push(vec![0.; 2 * n]);
            }
        }
        let pcm = if let Some((last, prev)) = &self.previous {
            let slope = &self.plan[which.min(*last)].slope;
            let output: Vec<_> = prev
                .iter()
                .zip(&blocks)
                .map(|(a, b)| lap(a, b, slope))
                .collect();
            let planes: Vec<_> = output.iter().map(Vec::as_slice).collect();
            Some(PcmBlock::from_planar(id.media, &planes).ok_or(Error::Invalid)?)
        } else {
            None
        };
        self.previous = Some((which, blocks));
        Ok(pcm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inverse_basis_and_window_transitions() {
        use std::f64::consts::PI;
        for n in [64, 256, 2048, 8192] {
            let mut p = Plan::new(n);
            for k in [0, 3, n / 2 - 1] {
                let mut x = vec![0.; n / 2];
                x[k] = 1.;
                let y = p.inverse(&mut x);
                for (i, &v) in y.iter().enumerate() {
                    let a =
                        2. * PI / n as f64 * (i as f64 + 0.5 + n as f64 / 4.) * (k as f64 + 0.5);
                    assert!((a.cos() - f64::from(v)).abs() < 1e-6);
                }
            }
            for m in [64, n] {
                let short = Plan::new(m);
                let (a, b) = (vec![1.; n], vec![1.; m]);
                for (first, second) in [(&a, &b), (&b, &a)] {
                    let values = lap(first, second, &short.slope);
                    assert_eq!(values.len(), (n + m) / 4);
                    assert!(values.iter().all(|&v| (0.99999..=1.41422).contains(&v)));
                }
            }
        }
    }
}
