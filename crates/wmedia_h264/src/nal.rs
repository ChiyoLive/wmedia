//! Annex B framing and emulation prevention.
use crate::Error;

/// Append one four-byte start code, header and escaped payload.
pub fn append_annex_b(out: &mut Vec<u8>, header: u8, rbsp: &[u8]) -> Result<(), Error> {
    if header & 0x80 != 0 || header & 31 == 0 || rbsp.is_empty() {
        return Err(Error::InvalidNal);
    }
    out.extend_from_slice(&[0, 0, 0, 1, header]);
    let mut zeros = 0;
    for &b in rbsp {
        if zeros == 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    Ok(())
}

/// Remove emulation prevention bytes from a payload without the NAL header.
pub fn unescape(payload: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(payload.len());
    let mut zeros = 0;
    for (i, &b) in payload.iter().enumerate() {
        if zeros == 2 && b <= 3 {
            // The last byte follows cabac_zero_words.
            if b != 3 || !matches!(payload.get(i + 1), None | Some(0..=3)) {
                return Err(Error::InvalidNal);
            }
            zeros = 0;
            continue;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    Ok(out)
}

/// Remove emulation prevention bytes from the payload of a received unit.
/// Damaged framing passes through, because the syntax behind it is checked
/// anyway. The previous contents of `out` are replaced.
pub fn unescape_into(payload: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(payload.len());
    let mut copied = 0;
    let mut i = 2;
    while i < payload.len() {
        // Most bytes are above three and rule out the next two positions.
        if payload[i] > 3 {
            i += 3;
        } else if payload[i] == 3 && payload[i - 1] == 0 && payload[i - 2] == 0 {
            out.extend_from_slice(&payload[copied..i]);
            copied = i + 1;
            i += 3;
        } else {
            i += 1;
        }
    }
    out.extend_from_slice(&payload[copied..]);
}

/// NAL units of received Annex B data, each including its header. In contrast
/// to [split_annex_b], bytes before the first start code and units without a
/// valid header are skipped.
pub fn annex_b_units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    start_code_units(data).filter(|unit| valid_header(unit[0]))
}

/// What is between start codes, without the zeros at the end. H.265 has the
/// same start codes, but another header.
pub fn start_code_units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = after_start_code(data);
    std::iter::from_fn(move || {
        loop {
            let unit = rest?;
            let end = start_code(unit);
            rest = end.and_then(|i| after_start_code(&unit[i..]));
            let unit = &unit[..end.unwrap_or(unit.len())];
            let used = unit.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
            if used > 0 {
                return Some(&unit[..used]);
            }
        }
    })
}

/// NAL units behind length fields of 1 to 4 bytes, as in MP4 samples. Stops
/// at a length that exceeds the data.
pub fn length_prefixed_units(data: &[u8], length_size: usize) -> impl Iterator<Item = &[u8]> {
    units_behind_lengths(data, length_size)
        .filter(|unit| unit.first().is_some_and(|&header| valid_header(header)))
}

/// What is behind length fields of 1 to 4 bytes, whatever its header is. Stops
/// at a length that exceeds the data.
pub fn units_behind_lengths(mut data: &[u8], length_size: usize) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        if !(1..=4).contains(&length_size) {
            return None;
        }
        let (length, rest) = data.split_at_checked(length_size)?;
        let length = length.iter().fold(0, |n, &b| n << 8 | usize::from(b));
        let (unit, rest) = rest.split_at_checked(length)?;
        data = rest;
        Some(unit)
    })
}

fn valid_header(header: u8) -> bool {
    header & 0x80 == 0 && header & 31 != 0
}

/// Position of the next 00 00 01.
pub fn start_code(data: &[u8]) -> Option<usize> {
    let mut i = 2;
    while i < data.len() {
        match data[i] {
            1 if data[i - 1] == 0 && data[i - 2] == 0 => return Some(i - 2),
            0 => i += 1,
            _ => i += 3,
        }
    }
    None
}

fn after_start_code(data: &[u8]) -> Option<&[u8]> {
    start_code(data).map(|i| &data[i + 3..])
}

/// Unescaped payload of a complete parameter set of the given type.
pub(crate) fn parameter_set(unit: &[u8], kind: u8) -> Result<Vec<u8>, Error> {
    match unit.split_first() {
        Some((&header, payload)) if header & 0x9f == kind && header & 0x60 != 0 => {
            unescape(payload)
        }
        _ => Err(Error::InvalidNal),
    }
}

/// Split complete Annex B data into borrowed NAL units including each header.
/// Accepts three- and four-byte start codes and skips leading/trailing zero bytes.
pub fn split_annex_b(data: &[u8]) -> Result<Vec<&[u8]>, Error> {
    let mut units = Vec::new();
    let mut start = None;
    let mut zeros = 0;
    for (i, &b) in data.iter().enumerate() {
        if b == 0 {
            zeros += 1;
            continue;
        }
        if b == 1 && zeros >= 2 {
            if let Some(s) = start {
                units.push(&data[s..i - zeros]);
            }
            start = Some(i + 1);
        } else if start.is_none() {
            return Err(Error::InvalidNal);
        }
        zeros = 0;
    }
    let s = start.ok_or(Error::InvalidNal)?;
    units.push(&data[s..data.len() - zeros]);
    if units
        .iter()
        .any(|n| n.is_empty() || n[0] & 0x80 != 0 || n[0] & 31 == 0)
    {
        return Err(Error::InvalidNal);
    }
    Ok(units)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escapes_and_mixed_delimiters() {
        let raw = [0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 3, 0, 0, 4, 128];
        let mut out = vec![0, 0, 1, 0x67, 128];
        append_annex_b(&mut out, 0x65, &raw).unwrap();
        let nal = split_annex_b(&out).unwrap();
        assert_eq!(nal.len(), 2);
        assert_eq!(unescape(&nal[1][1..]).unwrap(), raw);
        for bad in [&[0, 0, 1][..], &[0, 0, 3, 4]] {
            assert!(unescape(bad).is_err());
        }
        assert_eq!(unescape(&[5, 0, 0, 3]).unwrap(), [5, 0, 0]);
        assert!(split_annex_b(&[0, 0, 1, 0, 0, 1]).is_err());
        let mut copy = vec![9; 40];
        unescape_into(&nal[1][1..], &mut copy);
        assert_eq!(copy, raw);
        assert!(annex_b_units(&out).eq(nal));
    }

    #[test]
    fn unescaping_agrees_for_all_short_payloads() {
        let mut fast = Vec::new();
        for n in 0..5u32.pow(7) {
            let bytes: [u8; 7] =
                std::array::from_fn(|i| [0, 1, 3, 4, 128][(n / 5u32.pow(i as u32) % 5) as usize]);
            if let Ok(exact) = unescape(&bytes) {
                unescape_into(&bytes, &mut fast);
                assert_eq!(fast, exact, "{bytes:?}");
            }
        }
    }

    #[test]
    fn received_units_skip_garbage() {
        let data = [
            7, 0, 0, 0, 1, 0x67, 5, 0, 0, 0, 1, 0, 0, 1, 0xe5, 0, 0, 1, 0x65,
        ];
        assert!(annex_b_units(&data).eq([&[0x67, 5][..], &[0x65]]));
        assert_eq!(annex_b_units(&[0, 0, 1]).count(), 0);
        assert_eq!(annex_b_units(&[1, 2]).count(), 0);
        let data = [0, 2, 0x67, 5, 0, 0, 0, 1, 0x65, 0, 9, 0x65];
        assert!(length_prefixed_units(&data, 2).eq([&[0x67, 5][..], &[0x65]]));
        assert_eq!(length_prefixed_units(&data, 0).count(), 0);
    }
}
