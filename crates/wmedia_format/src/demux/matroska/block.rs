// Adapted from matroska-demuxer 0.8.3, src/block.rs (MIT).
// See LICENSE-matroska-demuxer. Replace Read + Seek and the frame queue
// with bounds-checked slices, signed times and immediate packet delivery.
use super::super::clock::{Clock, Frames};
use super::ebml::{children, lace_delta, number, signed, unsigned, vint};
use super::track::Entry;
use super::{Error, Event, MAX_SAMPLE, Result, TIME};
use wmedia_core::{AnyStream, Bytes, PacketTiming};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lacing {
    None,
    Xiph,
    Ebml,
    FixedSize,
}

impl From<u8> for Lacing {
    fn from(d: u8) -> Self {
        match d {
            1 => Lacing::Xiph,
            2 => Lacing::FixedSize,
            3 => Lacing::Ebml,
            _ => Lacing::None,
        }
    }
}

const INVALID_LACE: Error = Error::Invalid("Matroska lacing");

fn byte(input: &mut &[u8]) -> Result<u8> {
    input.split_off_first().copied().ok_or(Error::Truncated)
}

fn xiph_size(input: &mut &[u8]) -> Result<u64> {
    let mut size = 0;
    loop {
        let n = byte(input)?;
        size += u64::from(n);
        if n != 255 {
            return Ok(size);
        }
    }
}

/// Validate all lengths before handing out the first frame. One byte
/// encodes count - 1, so even a hostile lace needs at most 256 slots.
fn sizes(input: &mut &[u8], mode: Lacing, lengths: &mut [usize; 256]) -> Result<usize> {
    if mode == Lacing::None {
        lengths[0] = input.len();
        return Ok(1);
    }
    let count = usize::from(byte(input)?) + 1;
    if count == 1 {
        return Err(INVALID_LACE);
    }
    if mode == Lacing::FixedSize {
        if !input.len().is_multiple_of(count) {
            return Err(INVALID_LACE);
        }
        lengths[..count].fill(input.len() / count);
        return Ok(count);
    }
    let mut size = 0_u64;
    let mut total = 0_usize;
    for (i, slot) in lengths[..count - 1].iter_mut().enumerate() {
        size = if mode == Lacing::Xiph {
            xiph_size(input)?
        } else if i == 0 {
            vint(input)?.0
        } else {
            size.checked_add_signed(lace_delta(input)?)
                .ok_or(INVALID_LACE)?
        };
        *slot = usize::try_from(size).map_err(|_| INVALID_LACE)?;
        total = total.checked_add(*slot).ok_or(INVALID_LACE)?;
    }
    lengths[count - 1] = input.len().checked_sub(total).ok_or(INVALID_LACE)?;
    Ok(count)
}

fn alpha_addition(input: &[u8]) -> Result<Option<&[u8]>> {
    let mut alpha = None;
    for child in children(input) {
        let (id, more) = child?;
        if id != 0xa6 {
            continue;
        }
        let mut add_id = 1;
        let mut additional = None;
        for item in children(more) {
            let (id, data) = item?;
            match id {
                0xee => add_id = unsigned(data)?,
                0xa5 => additional = Some(data),
                _ => {}
            }
        }
        if add_id == 1 {
            if alpha.is_some() {
                return Err(Error::Invalid("duplicate BlockAddID"));
            }
            alpha = Some(additional.ok_or(Error::Invalid("BlockAdditional"))?);
        }
    }
    Ok(alpha)
}

pub(super) struct Block<'a> {
    pub track: u32,
    codec_state: bool,
    pub relative: i16,
    pub key: bool,
    pub flags: u8,
    pub frames: &'a [u8],
    duration: Option<u64>,
    padding: i64,
    additions: &'a [u8],
}

impl<'a> Block<'a> {
    pub fn read(payload: &'a [u8], simple: bool) -> Result<Self> {
        let mut block = simple.then_some(payload);
        let (mut duration, mut padding, mut additions) = (None, 0, &[][..]);
        let (mut reference, mut codec_state) = (false, false);
        if !simple {
            for child in children(payload) {
                let (id, data) = child?;
                match id {
                    0xa1 => {
                        if block.replace(data).is_some() {
                            return Err(Error::Invalid("duplicate Block"));
                        }
                    }
                    0xfb => reference = true,
                    0x9b => duration = Some(unsigned(data)?),
                    0x75a2 => padding = signed(data)?,
                    0x75a1 => additions = data,
                    0xa4 => codec_state = true,
                    _ => {}
                }
            }
        }
        let mut frames = block.ok_or(Error::Invalid("missing Block"))?;
        let track = number(vint(&mut frames)?.0)?;
        let relative = i16::from_be_bytes([byte(&mut frames)?, byte(&mut frames)?]);
        let flags = byte(&mut frames)?;
        let key = if simple {
            flags & 0x80 != 0
        } else {
            !reference
        };
        Ok(Self {
            track,
            codec_state,
            relative,
            key,
            flags,
            frames,
            duration,
            padding,
            additions,
        })
    }

    /// A scan can count AAC from the lace header. Opus needs the TOC
    /// of each packet, even in a fixed-size lace.
    pub fn audio_frames(&self, entry: &Entry) -> Result<Option<Frames>> {
        let mode = Lacing::from((self.flags & 6) >> 1);
        if matches!(entry.clock, Clock::Unknown) {
            return Ok(None);
        }
        if matches!(entry.clock, Clock::Aac { .. }) {
            let mut frame = entry.clock.frames(&[]).unwrap();
            if mode != Lacing::None {
                frame.samples *= 1 + u32::from(*self.frames.first().ok_or(INVALID_LACE)?);
            }
            return Ok(Some(frame));
        }
        let mut data = self.frames;
        let mut lengths = [0; 256];
        let count = sizes(&mut data, mode, &mut lengths)?;
        let mut total: Option<Frames> = None;
        for &length in &lengths[..count] {
            let packet = data.split_off(..length).ok_or(INVALID_LACE)?;
            let head = match &entry.prefix[..] {
                [] => packet,
                &[first] if !packet.is_empty() => &[first, packet[0]],
                prefix => prefix,
            };
            let Some(frame) = entry.clock.frames(head) else {
                return Ok(None);
            };
            if let Some(sum) = &mut total {
                sum.samples += frame.samples;
            } else {
                total = Some(frame);
            }
        }
        Ok(total)
    }

    pub fn emit(
        &self,
        payload: &Bytes,
        entry: &Entry,
        timestamp: u64,
        scale: u64,
        file_audio: bool,
        emit: &mut impl FnMut(Event),
    ) -> Result<()> {
        if self.codec_state {
            return Err(Error::Unsupported("Matroska CodecState"));
        }
        let ticks = i128::from(timestamp) + i128::from(self.relative);
        let ns = ticks.checked_mul(i128::from(scale)).ok_or(TIME)? - i128::from(entry.delay);
        let mut pts = Some(i64::try_from(ns).map_err(|_| TIME)?);
        let total = self
            .duration
            .map(|t| t.checked_mul(scale).ok_or(TIME))
            .transpose()?;
        let mode = Lacing::from((self.flags & 0x06) >> 1);
        if mode != Lacing::None && !entry.lacing {
            return Err(INVALID_LACE);
        }
        let mut frames = self.frames;
        let mut lengths = [0; 256];
        let count = sizes(&mut frames, mode, &mut lengths)?;
        if entry.prefix.len() > (MAX_SAMPLE - frames.len()) / count {
            return Err(Error::Limit("uncompressed Block"));
        }
        let alpha = if entry.track.alpha {
            alpha_addition(self.additions)?
        } else {
            None
        };
        if count > 1 && alpha.is_some() {
            return Err(Error::Unsupported("laced WebM alpha"));
        }
        let codec_lace = file_audio && count > 1 && !matches!(entry.clock, Clock::Unknown);
        let mut samples = 0;
        let mut elapsed = 0i64;
        let lace_end = if codec_lace && self.padding > 0 {
            self.audio_frames(entry)?
                .map(|f| i64::from(f.samples) * 1_000_000_000 / i64::from(f.rate))
        } else {
            None
        };
        for (i, &size) in lengths[..count].iter().enumerate() {
            let frame = frames.split_off(..size).ok_or(INVALID_LACE)?;
            let data = if entry.prefix.is_empty() {
                payload.slice_ref(frame)
            } else {
                let mut data = Vec::with_capacity(entry.prefix.len() + size);
                data.extend_from_slice(&entry.prefix);
                data.extend_from_slice(frame);
                Bytes::from(data)
            };
            let duration = if codec_lace {
                inferred_duration(&entry.clock, &data, &mut samples)
            } else if let Some(ns) = total {
                // Subtract rounded endpoints so the lace sums to BlockDuration.
                let end = |n: usize| (u128::from(ns) * n as u128 / count as u128) as u64;
                Some(end(i + 1) - end(i))
            } else {
                entry
                    .duration
                    .or_else(|| inferred_duration(&entry.clock, &data, &mut samples))
            };
            let timing = PacketTiming {
                pts,
                dts: if matches!(entry.track.stream, AnyStream::Audio(_)) {
                    pts
                } else {
                    None
                },
                duration,
            };
            let mut sample = entry.track.sample(data, timing, self.key);
            sample.alpha = alpha.map(|a| payload.slice_ref(a));
            if codec_lace {
                // DiscardPadding belongs to the entire BlockGroup. It can
                // remove more than the first or last packet of a lace.
                let end = elapsed + duration.unwrap_or(0) as i64;
                if self.padding < 0 {
                    sample.discard_padding_ns = (self.padding + elapsed).min(0);
                } else if let Some(total) = lace_end {
                    sample.discard_padding_ns =
                        (self.padding - (total - end)).max(0).min(end - elapsed);
                }
                elapsed = end;
            } else if (self.padding < 0 && i == 0) || (self.padding > 0 && i + 1 == count) {
                sample.discard_padding_ns = self.padding;
            }
            emit(Event::Packet(sample));
            if i + 1 < count {
                pts = pts
                    .zip(duration)
                    .map(|(t, d)| t.checked_add_unsigned(d).ok_or(TIME))
                    .transpose()?;
            }
        }
        Ok(())
    }
}

// In the absence of both kinds of Matroska duration use the codec clock.
// Accumulate samples within a lace before converting them to nanoseconds.
fn inferred_duration(clock: &Clock, data: &[u8], samples: &mut u64) -> Option<u64> {
    let frame = clock.frames(data)?;
    let ns = |n: u64| n * 1_000_000_000 / u64::from(frame.rate);
    let start = ns(*samples);
    *samples += u64::from(frame.samples);
    Some(ns(*samples) - start)
}
