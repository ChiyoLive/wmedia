//! Variable length codewords and vector lookup (Vorbis I §3).
#![cfg_attr(not(feature = "vorbis_dec"), allow(dead_code))]

use super::{Bits, Error, Result, ilog};

pub(super) struct Book {
    pub dim: usize,
    tree: Vec<[i32; 2]>,
    pub lookup: Option<Lookup>,
}

pub(super) struct Lookup {
    min: f32,
    delta: f32,
    sequence: bool,
    radix: usize,
    values: Vec<u16>,
}

fn unpack(word: u32) -> Result<f32> {
    let mantissa = (word & 0x1f_ffff) as f64;
    let exponent = ((word >> 21) & 1023) as i32 - 788;
    let value = (mantissa * 2f64.powi(exponent)) as f32;
    if !value.is_finite() {
        return Err(Error::Invalid);
    }
    Ok(if word >> 31 != 0 { -value } else { value })
}

fn radix(entries: usize, dim: usize) -> usize {
    let (mut lo, mut hi) = (1, entries + 1);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if mid.checked_pow(dim as u32).is_some_and(|v| v <= entries) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

#[derive(Default)]
pub(super) struct Budget {
    entries: usize,
    values: usize,
}

impl Book {
    pub fn read(b: &mut Bits<'_>, budget: &mut Budget) -> Result<Self> {
        if b.get(24)? != 0x564342 {
            return Err(Error::Invalid);
        }
        let dim = b.get(16)? as usize;
        let n = b.get(24)? as usize;
        if dim == 0 || n == 0 {
            return Err(Error::Invalid);
        }
        if dim > 256 || n > (1 << 19) - budget.entries {
            return Err(Error::Limit("Vorbis codebook"));
        }
        budget.entries += n;
        let mut lengths = vec![0u8; n];
        if b.bit()? {
            let mut len = b.get(5)? as u8 + 1;
            let mut pos = 0;
            while pos < n {
                if len > 32 {
                    return Err(Error::Invalid);
                }
                let num = b.get(ilog(n - pos))? as usize;
                if num > n - pos {
                    return Err(Error::Invalid);
                }
                lengths[pos..pos + num].fill(len);
                pos += num;
                len += 1;
            }
        } else {
            let sparse = b.bit()?;
            for len in &mut lengths {
                if !sparse || b.bit()? {
                    *len = b.get(5)? as u8 + 1;
                }
            }
        }
        let tree = tree(&lengths)?;
        let kind = b.get(4)?;
        let lookup = match kind {
            0 => None,
            1 | 2 => {
                let min = unpack(b.get(32)?)?;
                let delta = unpack(b.get(32)?)?;
                let bits = b.get(4)? + 1;
                let sequence = b.bit()?;
                let radix = if kind == 1 { radix(n, dim) } else { 0 };
                let count = if kind == 1 { radix } else { n * dim };
                if count > (1 << 20) - budget.values {
                    return Err(Error::Limit("Vorbis vector lookup"));
                }
                budget.values += count;
                let mut values = Vec::with_capacity(count);
                for _ in 0..count {
                    values.push(b.get(bits)? as u16);
                }
                Some(Lookup {
                    min,
                    delta,
                    sequence,
                    radix,
                    values,
                })
            }
            _ => return Err(Error::Invalid),
        };
        Ok(Self { dim, tree, lookup })
    }

    #[cfg(feature = "vorbis_dec")]
    pub fn symbol(&self, b: &mut Bits<'_>) -> Result<usize> {
        let mut node = 0;
        loop {
            let link = self.tree[node][usize::from(b.bit()?)];
            if link < 0 {
                return Ok((!link) as usize);
            }
            if link == 0 {
                return Err(Error::Invalid);
            }
            node = link as usize;
        }
    }

    #[cfg(feature = "vorbis_dec")]
    pub fn vector(&self, b: &mut Bits<'_>, mut put: impl FnMut(usize, f32)) -> Result<()> {
        let lookup = self.lookup.as_ref().ok_or(Error::Invalid)?;
        let mut sym = self.symbol(b)?;
        let mut add = 0.;
        for i in 0..self.dim {
            let index = if lookup.radix == 0 {
                sym * self.dim + i
            } else {
                let v = sym % lookup.radix;
                sym /= lookup.radix;
                v
            };
            let value = f32::from(lookup.values[index]) * lookup.delta + lookup.min + add;
            if !value.is_finite() {
                return Err(Error::Invalid);
            }
            put(i, value);
            if lookup.sequence {
                add = value;
            }
        }
        Ok(())
    }
}

// The next code is the leftmost unused leaf of the requested depth, in
// entry order. Splitting one free branch leaves its right child available.
fn tree(lengths: &[u8]) -> Result<Vec<[i32; 2]>> {
    let mut free = [None; 33];
    free[0] = Some(0u32);
    let mut nodes = vec![[0; 2]];
    let mut used = 0;
    for (i, &len) in lengths.iter().enumerate().filter(|(_, n)| **n != 0) {
        let len = usize::from(len);
        let depth = free[..=len]
            .iter()
            .rposition(Option::is_some)
            .ok_or(Error::Invalid)?;
        let mut code = free[depth].take().unwrap();
        for slot in &mut free[depth + 1..=len] {
            code <<= 1;
            *slot = Some(code | 1);
        }
        let mut node = 0;
        for j in (1..len).rev() {
            let bit = ((code >> j) & 1) as usize;
            if nodes[node][bit] == 0 {
                if nodes.len() >= lengths.len() {
                    return Err(Error::Invalid);
                }
                nodes[node][bit] = nodes.len() as i32;
                nodes.push([0; 2]);
            }
            node = nodes[node][bit] as usize;
        }
        nodes[node][(code & 1) as usize] = !(i as i32);
        used += 1;
    }
    if used == 1 && nodes.len() == 1 {
        nodes[0].fill(!lengths.iter().position(|&n| n == 1).ok_or(Error::Invalid)? as i32);
    } else if free.iter().any(Option::is_some) {
        return Err(Error::Invalid);
    }
    Ok(nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_follow_entry_order_and_check_capacity() {
        let nodes = tree(&[2, 4, 4, 4, 4, 2, 3, 3]).unwrap();
        for (index, bits) in ["00", "0100", "0101", "0110", "0111", "10", "110", "111"]
            .iter()
            .enumerate()
        {
            let mut at = 0;
            for bit in bits.bytes() {
                let link = nodes[at][usize::from(bit - b'0')];
                if link < 0 {
                    assert_eq!(!link, index as i32);
                    break;
                }
                at = link as usize;
            }
        }
        assert!(tree(&[1, 1, 1]).is_err());
        assert!(tree(&[2, 2]).is_err());
        assert!(tree(&[0; 4]).is_err());
        assert_eq!(tree(&[0, 1, 0]).unwrap(), vec![[-2, -2]]);
    }

    #[test]
    fn integer_lookup_sizes_at_powers() {
        for dim in 1..=7 {
            for n in 2usize..=6 {
                let limit = n.pow(dim);
                assert_eq!(radix(limit, dim as usize), n);
                assert_eq!(radix(limit - 1, dim as usize), n - 1);
            }
        }
    }
}
