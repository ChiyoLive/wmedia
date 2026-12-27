// Adapted from matroska-demuxer 0.8.3, src/ebml.rs (MIT).
// See LICENSE-matroska-demuxer. Read bounded slices instead of seeking.
//! EBML element headers, primitive values and lace lengths (RFC 8794).
use super::{Error, Result};

fn width(input: &[u8]) -> Result<usize> {
    let byte = *input.first().ok_or(Error::Truncated)?;
    if byte == 0 {
        return Err(Error::Invalid("EBML variable integer"));
    }
    Ok(1 + byte.leading_zeros() as usize)
}

/// A VINT with the width marker removed. The all-ones payload means
/// unknown length only for element sizes, never for tracks or lacing.
pub(super) fn vint(input: &mut &[u8]) -> Result<(u64, usize)> {
    let n = width(input)?;
    let bytes = input.split_off(..n).ok_or(Error::Truncated)?;
    let mut value = [0; 8];
    value[8 - n..].copy_from_slice(bytes);
    value[8 - n] &= (0xff_u16 >> n) as u8;
    Ok((u64::from_be_bytes(value), n))
}

pub(super) fn lace_delta(input: &mut &[u8]) -> Result<i64> {
    let (value, n) = vint(input)?;
    let bias = (1_i64 << (7 * n - 1)) - 1;
    Ok(value as i64 - bias)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Header {
    pub id: u32,
    pub size: Option<u64>,
    pub len: usize,
}

impl Header {
    pub fn parse(input: &[u8]) -> Result<Self> {
        // Keep the marker for an ID. Matroska uses up to four bytes.
        let n = width(input)?;
        if n > 4 {
            return Err(Error::Invalid("EBML element ID"));
        }
        let (first, mut rest) = input.split_at_checked(n).ok_or(Error::Truncated)?;
        let mut id = [0; 4];
        id[4 - n..].copy_from_slice(first);
        let id = u32::from_be_bytes(id);
        if id == (2 << (7 * n)) - 1 {
            return Err(Error::Invalid("reserved EBML element ID"));
        }
        let (value, m) = vint(&mut rest)?;
        let size = (value != (1 << (7 * m)) - 1).then_some(value);
        Ok(Self {
            id,
            size,
            len: n + m,
        })
    }
}

/// Walk one bounded master element, without recursion or a table of children.
pub(super) fn children(mut input: &[u8]) -> impl Iterator<Item = Result<(u32, &[u8])>> {
    std::iter::from_fn(move || {
        if input.is_empty() {
            return None;
        }
        let data = std::mem::take(&mut input);
        Some((|| {
            let header = Header::parse(data)?;
            let size = header.size.ok_or(Error::Invalid("unknown child size"))?;
            let size = usize::try_from(size).map_err(|_| Error::Limit("EBML element"))?;
            let (payload, rest) = data[header.len..]
                .split_at_checked(size)
                .ok_or(Error::Truncated)?;
            input = rest;
            Ok((header.id, payload))
        })())
    })
}

pub(super) fn unsigned(data: &[u8]) -> Result<u64> {
    let mut bytes = [0; 8];
    if data.len() > bytes.len() {
        return Err(Error::Invalid("EBML unsigned integer"));
    }
    bytes[8 - data.len()..].copy_from_slice(data);
    Ok(u64::from_be_bytes(bytes))
}

pub(super) fn signed(data: &[u8]) -> Result<i64> {
    let mut bytes = if data.first().is_some_and(|b| b & 0x80 != 0) {
        [0xff; 8]
    } else {
        [0; 8]
    };
    if data.len() > bytes.len() {
        return Err(Error::Invalid("EBML signed integer"));
    }
    bytes[8 - data.len()..].copy_from_slice(data);
    Ok(i64::from_be_bytes(bytes))
}

pub(super) fn number(n: u64) -> Result<u32> {
    u32::try_from(n)
        .ok()
        .filter(|&v| v != 0)
        .ok_or(Error::Invalid("Matroska TrackNumber"))
}
