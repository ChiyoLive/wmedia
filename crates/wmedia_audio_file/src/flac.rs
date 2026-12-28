//! FLAC subframes, prediction and channel reconstruction (RFC 9639 §9).
use super::{Error, Result};
use wmedia_core::{Audio, Packet, PcmBlock};
use wmedia_format::demux::FlacHeader;

const BAD: Error = Error::Damaged("FLAC subframe");

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    // At most 33 bits. Read an aligned word when available.
    fn get(&mut self, n: u32) -> Result<u64> {
        if n == 0 {
            return Ok(0);
        }
        let rest = self.data.get(self.pos / 8..).ok_or(BAD)?;
        let off = self.pos % 8;
        let word = if let Some(b) = rest.first_chunk() {
            u64::from_be_bytes(*b)
        } else {
            if n as usize + off > rest.len() * 8 {
                return Err(BAD);
            }
            let mut b = [0; 8];
            b[..rest.len()].copy_from_slice(rest);
            u64::from_be_bytes(b)
        };
        self.pos += n as usize;
        Ok((word << off) >> (64 - n))
    }
    fn signed(&mut self, n: u32) -> Result<i64> {
        if n == 0 {
            return Ok(0);
        }
        Ok(((self.get(n)? << (64 - n)) as i64) >> (64 - n))
    }
    fn unary(&mut self) -> Result<u32> {
        let start = self.pos;
        loop {
            let b = *self.data.get(self.pos / 8).ok_or(BAD)?;
            let off = self.pos % 8;
            let n = (b << off).leading_zeros() as usize;
            if n < 8 {
                self.pos += n + 1;
                return Ok((self.pos - start - 1) as u32);
            }
            self.pos += 8 - off;
        }
    }
    fn residuals(&mut self, samples: &mut [i64], order: usize) -> Result<()> {
        let width = match self.get(2)? {
            0 => 4,
            1 => 5,
            _ => return Err(BAD),
        };
        let count = 1usize << self.get(4)?;
        let size = samples.len() / count;
        if size <= order || size * count != samples.len() {
            return Err(BAD);
        }
        for (i, v) in samples.chunks_exact_mut(size).enumerate() {
            let part = if i == 0 { &mut v[order..] } else { v };
            let k = self.get(width)? as u32;
            if k == (1 << width) - 1 {
                let n = self.get(5)? as u32;
                for x in part {
                    *x = self.signed(n)?;
                }
            } else {
                for x in part {
                    let code = (u64::from(self.unary()?) << k) | self.get(k)?;
                    if code >= u64::from(u32::MAX) {
                        return Err(BAD);
                    }
                    *x = ((code >> 1) as i64) ^ -((code & 1) as i64);
                }
            }
        }
        Ok(())
    }
    fn channel(&mut self, samples: &mut [i64], bits: u32) -> Result<()> {
        let h = self.get(8)?;
        let wasted = if h & 1 != 0 { self.unary()? + 1 } else { 0 };
        if wasted >= bits {
            return Err(BAD);
        }
        let depth = bits - wasted;
        let kind = h >> 1;
        match kind {
            0 => samples.fill(self.signed(depth)?),
            1 => {
                for x in &mut *samples {
                    *x = self.signed(depth)?;
                }
            }
            8..=12 | 32..=63 => {
                let order = if kind < 32 { kind - 8 } else { kind - 31 } as usize;
                for x in samples.get_mut(..order).ok_or(BAD)? {
                    *x = self.signed(depth)?;
                }
                let mut shift = 0;
                let mut coefficients = [0i64; 32];
                if kind < 32 {
                    const FIXED: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
                    coefficients[..order].copy_from_slice(FIXED[order]);
                } else {
                    let n = self.get(4)? as u32 + 1;
                    shift = self.get(5)?;
                    if n == 16 || shift >= 16 {
                        return Err(BAD);
                    }
                    for c in &mut coefficients[..order] {
                        *c = self.signed(n)?;
                    }
                }
                self.residuals(samples, order)?;
                // Valid partial sums fit in 33 + 15 + 5 bits. Check each
                // reconstructed value before it enters the next prediction.
                let bound = 1i64 << (depth - 1);
                coefficients[..order].reverse();
                for i in order..samples.len() {
                    let prediction = samples[i - order..i]
                        .iter()
                        .zip(coefficients.iter())
                        .map(|(x, c)| x * c)
                        .sum::<i64>();
                    samples[i] += prediction >> shift;
                    if !(-bound..bound).contains(&samples[i]) {
                        return Err(BAD);
                    }
                }
            }
            _ => return Err(BAD),
        }
        if wasted != 0 {
            for x in samples {
                *x <<= wasted;
            }
        }
        Ok(())
    }
}

pub(super) fn decode(p: &Packet<Audio>) -> Result<PcmBlock> {
    if p.data.len() > 4 << 20 {
        return Err(Error::Limit("FLAC frame"));
    }
    let h = FlacHeader::read(&p.data, &p.stream.codec.init_data).map_err(|_| BAD)?;
    let media = p.stream.media;
    let channels = usize::from((h.assignment + 1).min(8));
    let channels = if h.assignment >= 8 { 2 } else { channels };
    if channels != media.channels.get() as usize {
        return Err(BAD);
    }
    let count = usize::from(h.frames);
    let data = p.data.get(h.size..p.data.len() - 2).ok_or(BAD)?;
    let mut bits = Bits { data, pos: 0 };
    let mut values = vec![0; channels * count];
    for (i, v) in values.chunks_exact_mut(count).enumerate() {
        let side = matches!((h.assignment, i), (8 | 10, 1) | (9, 0));
        bits.channel(v, u32::from(h.bits) + u32::from(side))?;
    }
    if bits.pos.div_ceil(8) != data.len() || bits.get((8 - bits.pos % 8) as u32 % 8)? != 0 {
        return Err(BAD);
    }
    if h.assignment >= 8 {
        let (left, right) = values.split_at_mut(count);
        for (a, b) in left.iter_mut().zip(right) {
            (*a, *b) = match h.assignment {
                8 => (*a, *a - *b),
                9 => (*a + *b, *b),
                _ => (*a + ((*b + 1) >> 1), *a - (*b >> 1)),
            };
        }
    }
    let bound = 1i64 << (h.bits - 1);
    let scale = 1.0 / (bound as f32);
    if values.iter().any(|x| !(-bound..bound).contains(x)) {
        return Err(BAD);
    }
    let pcm: Vec<_> = values.into_iter().map(|x| x as f32 * scale).collect();
    let planes: Vec<_> = pcm.chunks_exact(count).collect();
    PcmBlock::from_planar(media, &planes).ok_or(BAD)
}
