//! Supplemental enhancement information that decoders act on.
use crate::{bits::BitReader, nal};

/// Look for a recovery point (clause D.1.8) in a NAL unit of type 6. The
/// result is recovery_frame_cnt: decoding can start here, and pictures are
/// right after this many further steps of frame_num.
pub fn recovery_point(unit: &[u8]) -> Option<u16> {
    let mut data = Vec::new();
    nal::unescape_into(unit.get(1..)?, &mut data);
    let mut rest = &data[..];
    // Type and size of a message are sums of bytes up to the first below 255.
    let sum = |rest: &mut &[u8]| {
        let long = rest.iter().take_while(|&&b| b == 255).count();
        let last = usize::from(*rest.get(long)?);
        *rest = &rest[long + 1..];
        Some(255 * long + last)
    };
    // The trailing bits are a single byte.
    while rest.len() > 1 {
        let kind = sum(&mut rest)?;
        let size = sum(&mut rest)?;
        if kind == 6 {
            let count = BitReader::new(rest.get(..size)?).ue().ok()?;
            return u16::try_from(count).ok();
        }
        rest = rest.get(size..)?;
    }
    None
}

#[test]
fn recovery_points_are_found_behind_other_messages() {
    // A message with 256 bytes, then recovery_frame_cnt 2 and three flags.
    let mut unit = vec![6, 5, 255, 1];
    unit.extend([7; 256]);
    assert_eq!(recovery_point(&unit), None);
    unit.extend([6, 1, 0b0110_0000, 0x80]);
    assert_eq!(recovery_point(&unit), Some(2));
    for end in 0..unit.len() - 1 {
        assert_eq!(recovery_point(&unit[..end]), None);
    }
}
