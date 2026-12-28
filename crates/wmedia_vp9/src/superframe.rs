use crate::Error;

#[cfg(feature = "decode")]
/// Most pictures in a superframe.
pub(crate) const MOST_FRAMES: usize = 8;

/// Split a packet into its pictures, following Annex B of the specification.
///
/// A packet without an index is one picture.
pub fn frames(packet: &[u8]) -> Result<Vec<&[u8]>, Error> {
    let Some(&marker) = packet.last() else {
        return Ok(Vec::new());
    };
    let count = usize::from(marker & 7) + 1;
    let bytes = usize::from(marker >> 3 & 3) + 1;
    let index = 2 + bytes * count;
    let start = packet.len().checked_sub(index);
    let Some(start) = start.filter(|&at| marker & 0xe0 == 0xc0 && packet[at] == marker) else {
        return Ok(vec![packet]);
    };
    let (mut data, index) = packet.split_at(start);
    let sizes = index[1..index.len() - 1].chunks(bytes);
    let mut frames = Vec::with_capacity(count);
    for size in sizes {
        // The lowest byte comes first.
        let size = size
            .iter()
            .rev()
            .fold(0, |all, &b| all << 8 | usize::from(b));
        let (frame, rest) = data.split_at_checked(size).ok_or(Error::Truncated)?;
        // Encoders write empty pictures for layers that they skip.
        if !frame.is_empty() {
            frames.push(frame);
        }
        data = rest;
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_index_splits_the_packet() {
        assert_eq!(frames(&[]).unwrap(), Vec::<&[u8]>::new());
        assert_eq!(frames(&[0x82, 1, 2]).unwrap(), [[0x82, 1, 2]]);
        // Three pictures with 2, 0 and 1 bytes, and two bytes per size.
        let packet = [1, 2, 3, 0xca, 2, 0, 0, 0, 1, 0, 0xca];
        assert_eq!(frames(&packet).unwrap(), [&[1, 2][..], &[3]]);
        // The first copy of the marker is missing, so it belongs to a picture.
        let picture = [1, 2, 3, 0, 2, 0, 0, 0, 1, 0, 0xca];
        assert_eq!(frames(&picture).unwrap(), [picture]);
        // A picture is longer than the packet.
        assert_eq!(frames(&[1, 0xc0, 2, 0xc0]), Err(Error::Truncated));
    }
}
