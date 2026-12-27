//! The packet files of the Opus test vectors: for each packet its length, the
//! final state of the range coder and the data. Both numbers are big-endian.
use crate::Result;
use std::io::{self, Read, Write};

/// Read one packet, or nothing at the end of the file.
pub(super) fn read(input: &mut impl Read) -> Result<Option<(Vec<u8>, u32)>> {
    let mut head = [0; 8];
    let mut size = 0;
    while size < head.len() {
        match input.read(&mut head[size..])? {
            0 if size == 0 => return Ok(None),
            0 => return Err("the file ends inside a packet".into()),
            n => size += n,
        }
    }
    let [a, b, c, d, e, f, g, h] = head;
    let final_range = u32::from_be_bytes([e, f, g, h]);
    let length = u32::from_be_bytes([a, b, c, d]);
    let mut data = Vec::new();
    // The length can be wrong, so do not reserve it.
    input.take(length.into()).read_to_end(&mut data)?;
    if data.len() != length as usize {
        return Err("the file ends inside a packet".into());
    }
    Ok(Some((data, final_range)))
}

/// Write one packet and its final entropy range.
pub(super) fn write(output: &mut impl Write, data: &[u8], final_range: u32) -> io::Result<()> {
    let length = u32::try_from(data.len()).map_err(io::Error::other)?;
    output.write_all(&length.to_be_bytes())?;
    output.write_all(&final_range.to_be_bytes())?;
    output.write_all(data)
}

#[test]
fn packets_survive_a_file() {
    let mut file = Vec::new();
    for data in [&b"abc"[..], b"", b"d"] {
        write(&mut file, data, 0x12345678).unwrap();
    }
    let mut input = &file[..];
    for data in [&b"abc"[..], b"", b"d"] {
        assert_eq!(read(&mut input).unwrap(), Some((data.to_vec(), 0x12345678)));
    }
    assert!(read(&mut input).unwrap().is_none());
    for cut in [1, 7, 8, 10] {
        assert!(read(&mut &file[..cut]).is_err());
    }
}
