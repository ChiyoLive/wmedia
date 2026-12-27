//! WAVE little-endian interleaved samples. Full scale is a power of two.
use super::{Error, Result};
use wmedia_core::{Audio, Packet, PcmBlock, Speaker, StreamDesc};

pub(super) struct Pcm {
    bytes: usize,
    pub speakers: Option<Vec<Speaker>>,
}

impl Pcm {
    pub fn new(desc: &StreamDesc<Audio>) -> Result<Self> {
        let bytes = match desc.codec.framing.0 {
            "pcm/u8" => 1,
            "pcm/s16le" => 2,
            "pcm/s24le" => 3,
            "pcm/s32le" | "pcm/f32le" => 4,
            _ => return Err(Error::Unsupported("PCM representation")),
        };
        let layout = desc
            .codec
            .init_data
            .first_chunk()
            .copied()
            .map(u32::from_le_bytes)
            .unwrap_or_default();
        use Speaker::*;
        let order = [
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
            FrontLeftOfCenter,
            FrontRightOfCenter,
            BackCenter,
            SideLeft,
            SideRight,
        ];
        if desc.media.channels.get() > 8 {
            return Err(Error::Unsupported("PCM channel count"));
        }
        let speakers = (layout >> order.len() == 0
            && layout.count_ones() == desc.media.channels.get())
        .then(|| {
            order
                .into_iter()
                .enumerate()
                .filter_map(|(i, s)| (layout & (1 << i) != 0).then_some(s))
                .collect()
        });
        Ok(Self { bytes, speakers })
    }

    pub fn decode(&self, p: &Packet<Audio>) -> Result<PcmBlock> {
        let media = p.stream.media;
        if p.data.len() > 1 << 20 {
            return Err(Error::Limit("PCM packet"));
        }
        if p.data.is_empty()
            || !p
                .data
                .len()
                .is_multiple_of(self.bytes * media.channels.get() as usize)
        {
            return Err(Error::Damaged("partial PCM frame"));
        }
        let float = p.stream.codec.framing.0 == "pcm/f32le";
        let mut values = Vec::with_capacity(p.data.len() / self.bytes);
        for sample in p.data.chunks_exact(self.bytes) {
            let n = match *sample {
                [a] => (a as f32 - 128.) / 128.,
                [a, b] => i16::from_le_bytes([a, b]) as f32 / 32768.,
                [a, b, c] => i32::from_le_bytes([0, a, b, c]) as f32 / 2147483648.,
                [a, b, c, d] if float => f32::from_le_bytes([a, b, c, d]),
                [a, b, c, d] => i32::from_le_bytes([a, b, c, d]) as f32 / 2147483648.,
                _ => return Err(Error::Damaged("PCM sample width")),
            };
            if !n.is_finite() {
                return Err(Error::Damaged("non-finite PCM sample"));
            }
            values.push(n);
        }
        PcmBlock::from_interleaved(media, &values).ok_or(Error::Damaged("PCM frame"))
    }
}
