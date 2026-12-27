//! Streams in IVF files, the usual form of raw VP8, VP9 and AV1.
use std::{
    fs::File,
    io::{self, BufReader, Read},
    path::Path,
};
use wmedia_core::Bytes;

/// The packets of a file, read as they are needed. The times are ignored.
pub(crate) struct Ivf<R = BufReader<File>> {
    input: R,
}

impl Ivf {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        Self::new(BufReader::new(File::open(path)?))
    }
}

impl<R: Read> Ivf<R> {
    fn new(mut input: R) -> io::Result<Self> {
        let mut header = [0; 32];
        input.read_exact(&mut header)?;
        if !header.starts_with(b"DKIF") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not an IVF file",
            ));
        }
        Ok(Self { input })
    }

    fn packet(&mut self) -> io::Result<Option<Bytes>> {
        let mut header = Vec::with_capacity(12);
        (&mut self.input).take(12).read_to_end(&mut header)?;
        let Some((size, _)) = header.split_first_chunk::<4>() else {
            return Ok(None);
        };
        let size = u32::from_le_bytes(*size);
        // A wrong size must not reserve memory.
        let mut data = Vec::new();
        (&mut self.input).take(size.into()).read_to_end(&mut data)?;
        if header.len() < 12 || data.len() < size as usize {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(Some(data.into()))
    }
}

impl<R: Read> Iterator for Ivf<R> {
    type Item = io::Result<Bytes>;

    fn next(&mut self) -> Option<Self::Item> {
        self.packet().transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_have_a_size_and_a_time() {
        let mut file = b"DKIF".to_vec();
        file.resize(32, 0);
        for packet in [&[1, 2, 3][..], &[4]] {
            file.extend((packet.len() as u32).to_le_bytes());
            file.extend([9; 8]);
            file.extend(packet);
        }
        let read = |file: &[u8]| -> io::Result<Vec<Bytes>> { Ivf::new(file)?.collect() };
        assert_eq!(read(&file).unwrap(), [&[1, 2, 3][..], &[4]]);
        for length in [31, 40, 46, 58] {
            let error = read(&file[..length]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof, "{length}");
        }
        file[0] = 0;
        assert!(read(&file).is_err());
    }
}
