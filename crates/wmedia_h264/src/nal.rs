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
            if b != 3 || !matches!(payload.get(i + 1), Some(0..=3)) {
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
        for bad in [&[0, 0, 3][..], &[0, 0, 1], &[0, 0, 3, 4]] {
            assert!(unescape(bad).is_err());
        }
        assert!(split_annex_b(&[0, 0, 1, 0, 0, 1]).is_err());
    }
}
