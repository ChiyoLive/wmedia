//! Build AVC and AAC message bodies for FLV and RTMP.
use crate::MuxError;
use wmedia_core::{Audio, StreamDesc};

/// AVC sequence header or length-prefixed access unit.
///
/// `delay_ms` is PTS minus DTS in milliseconds. Send the message itself with
/// the DTS as its timestamp. Streams with B pictures play out of order if
/// this delay is left at zero. Sequence headers have no delay. Returns
/// [MuxError::Timestamp] for a negative delay or one above 8388607 ms.
pub fn avc_payload(
    key: bool,
    sequence: bool,
    delay_ms: i32,
    data: &[u8],
) -> Result<Vec<u8>, MuxError> {
    if !(0..1 << 23).contains(&delay_ms) || (sequence && delay_ms != 0) {
        return Err(MuxError::Timestamp);
    }
    let [_, a, b, c] = delay_ms.to_be_bytes();
    let mut v = vec![
        if key || sequence { 0x17 } else { 0x27 },
        u8::from(!sequence),
        a,
        b,
        c,
    ];
    v.extend_from_slice(data);
    Ok(v)
}

/// AudioSpecificConfig or a raw AAC access unit.
pub fn aac_payload(sequence: bool, data: &[u8]) -> Vec<u8> {
    let mut v = vec![0xaf, u8::from(!sequence)];
    v.extend_from_slice(data);
    v
}

pub(crate) fn header(avcc: &[u8], audio: Option<&StreamDesc<Audio>>) -> Result<Vec<u8>, MuxError> {
    let mut out = b"FLV\x01\x01\0\0\0\x09\0\0\0\0".to_vec();
    if audio.is_some() {
        out[4] |= 4;
    }
    tag(&mut out, 0, 0, false, true, true, avcc)?;
    if let Some(a) = audio {
        tag(&mut out, 0, 0, true, true, true, &a.codec.init_data)?;
    }
    Ok(out)
}

pub(crate) fn tag(
    out: &mut Vec<u8>,
    ms: u32,
    delay: u32,
    audio: bool,
    sequence: bool,
    key: bool,
    data: &[u8],
) -> Result<(), MuxError> {
    if data.len() > 0xffffff - if audio { 2 } else { 5 } {
        return Err(MuxError::Limit);
    }
    let body = if audio {
        aac_payload(sequence, data)
    } else {
        let delay = i32::try_from(delay).map_err(|_| MuxError::Timestamp)?;
        avc_payload(key, sequence, delay, data)?
    };
    let len = body.len() as u32;
    out.push(if audio { 8 } else { 9 });
    out.extend_from_slice(&len.to_be_bytes()[1..]);
    out.extend_from_slice(&ms.to_be_bytes()[1..]);
    out.push((ms >> 24) as u8);
    out.extend_from_slice(&[0; 3]);
    out.extend_from_slice(&body);
    out.extend_from_slice(&(len + 11).to_be_bytes());
    Ok(())
}

#[test]
fn composition_delay_is_written_and_checked() {
    let body = avc_payload(false, false, 0x12345, &[9]).unwrap();
    assert_eq!(body, [0x27, 1, 0x01, 0x23, 0x45, 9]);
    assert_eq!(
        avc_payload(true, true, 0, &[7]).unwrap(),
        [0x17, 0, 0, 0, 0, 7]
    );
    for (sequence, delay) in [(false, -1), (false, 1 << 23), (true, 17)] {
        assert_eq!(
            avc_payload(true, sequence, delay, &[]),
            Err(MuxError::Timestamp)
        );
    }
}
