//! Supplemental enhancement information that decoders act on.
use crate::{Bits, nal};

/// Look for a recovery point (clause D.2.8) in a prefix SEI unit. The result
/// is recovery_poc_cnt: decoding can start here, and pictures are right from
/// the one with this distance in display order.
pub fn recovery_point(unit: &[u8]) -> Option<i32> {
    let data = nal::payload(unit);
    let mut rest = &data[..];
    let sum = |rest: &mut &[u8]| {
        let long = rest.iter().take_while(|&&b| b == 255).count();
        let last = usize::from(*rest.get(long)?);
        *rest = &rest[long + 1..];
        Some(255 * long + last)
    };
    while rest.len() > 1 {
        let kind = sum(&mut rest)?;
        let size = sum(&mut rest)?;
        if kind == 6 {
            let count = Bits::new(rest.get(..size)?).se().ok()?;
            return i16::try_from(count).ok().map(i32::from);
        }
        rest = rest.get(size..)?;
    }
    None
}

#[test]
fn recovery_points_are_found_behind_other_messages() {
    let mut unit = vec![nal::SEI << 1, 1, 5, 2, 9, 9];
    assert_eq!(recovery_point(&unit), None);
    // 010 is 1. The two flags follow.
    unit.extend([6, 1, 0b0100_0000, 0x80]);
    assert_eq!(recovery_point(&unit), Some(1));
    for end in 0..unit.len() - 1 {
        assert_eq!(recovery_point(&unit[..end]), None);
    }
}
