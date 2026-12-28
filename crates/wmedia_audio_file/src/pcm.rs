//! WAVE little-endian interleaved samples. Full scale is a power of two.
use super::{Error, Result};
use wmedia_core::{Audio, Packet, PcmBlock, Speaker, StreamDesc};

use wmedia_dsp::pcm::Format;

pub(super) struct Pcm {
    format: Format,
    pub speakers: Option<Vec<Speaker>>,
}

impl Pcm {
    pub fn new(desc: &StreamDesc<Audio>) -> Result<Self> {
        let format = match desc.codec.framing.0 {
            "pcm/u8" => Format::Unsigned8,
            "pcm/s16le" => Format::Signed16,
            "pcm/s24le" => Format::Signed24,
            "pcm/s32le" => Format::Signed32,
            "pcm/f32le" => Format::Float32,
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
        Ok(Self { format, speakers })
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
                .is_multiple_of(self.format.bytes() * media.channels.get() as usize)
        {
            return Err(Error::Damaged("partial PCM frame"));
        }
        let values = self
            .format
            .decode(&p.data)
            .ok_or(Error::Damaged("non-finite PCM sample"))?;
        PcmBlock::from_interleaved(media, &values).ok_or(Error::Damaged("PCM frame"))
    }
}
