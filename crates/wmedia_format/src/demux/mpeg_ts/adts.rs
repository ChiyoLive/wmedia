//! ADTS headers are transport framing. Emit one raw AAC access unit
//! at a time with its own AudioSpecificConfig and sample clock.
use super::{Clock, Error, Event, Result, TIME, Track, clock_base};
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_core::{AnyStream, Bytes, PacketTiming, Rounding, StreamDesc, TimeBase};

pub(super) struct Adts {
    id: u32,
    buffer: Vec<u8>,
    config: Option<Config>,
    next_pts: Option<i64>,
}

#[derive(Clone)]
struct Config {
    asc: [u8; 2],
    base: TimeBase,
    samples: u32,
    track: Track,
}

impl Adts {
    pub(super) fn new(id: u32) -> Self {
        Self {
            id,
            buffer: Vec::new(),
            config: None,
            next_pts: None,
        }
    }

    pub(super) fn branch(&self) -> Self {
        Self {
            config: self.config.clone(),
            ..Self::new(self.id)
        }
    }

    pub(super) fn discard(&mut self) {
        self.buffer.clear();
        self.next_pts = None;
    }

    pub(super) fn finish(&self) -> Result<()> {
        if self.buffer.is_empty() {
            Ok(())
        } else {
            Err(Error::Truncated)
        }
    }

    pub(super) fn push(
        &mut self,
        data: &[u8],
        clock: &mut Clock,
        emit: &mut impl FnMut(Event),
    ) -> Result<()> {
        self.buffer.extend_from_slice(data);
        let mut used = 0;
        while let Some(&[a, b, c, d, e, f, g]) = self.buffer[used..].first_chunk::<7>() {
            if a != 0xff || b & 0xf6 != 0xf0 {
                // A join or a lost packet can leave a partial frame.
                clock.take(1);
                used += 1;
                self.next_pts = None;
                continue;
            }
            let header = if b & 1 == 0 { 9 } else { 7 };
            let size = (usize::from(d & 3) << 11) | (usize::from(e) << 3) | usize::from(f >> 5);
            if size <= header {
                return Err(Error::Invalid("ADTS frame length"));
            }
            if self.buffer.len() - used < size {
                break;
            }
            if g & 3 != 0 {
                return Err(Error::Unsupported("multiple raw data blocks in ADTS"));
            }
            let rate = (c >> 2) & 15;
            let channels = ((c & 1) << 2) | (d >> 6);
            if channels == 0 {
                return Err(Error::Unsupported("in-band ADTS channel layout"));
            }
            let asc = [
                ((1 + (c >> 6)) << 3) | (rate >> 1),
                (rate << 7) | (channels << 3),
            ];
            if self.config.as_ref().is_none_or(|prev| prev.asc != asc) {
                let desc = AudioSpecificConfig::read(&asc)
                    .map_err(|_| Error::Invalid("ADTS configuration"))?;
                let base = TimeBase::from_sample_rate(desc.core_rate());
                let stream = StreamDesc::for_codec::<Aac>(&desc, base);
                let track = Track::new(self.id, AnyStream::Audio(stream));
                emit(Event::Track(track.clone()));
                self.config = Some(Config {
                    asc,
                    base,
                    samples: desc.frame_samples(),
                    track,
                });
                self.next_pts = None;
            }
            let config = self
                .config
                .as_ref()
                .ok_or(Error::Invalid("ADTS configuration"))?;
            let pts = match clock.take(size).pts {
                Some(t) => Some(
                    clock_base()
                        .rescale(t, config.base, Rounding::Nearest)
                        .ok_or(TIME)?,
                ),
                None => self.next_pts,
            };
            self.next_pts = pts
                .map(|t| t.checked_add(i64::from(config.samples)).ok_or(TIME))
                .transpose()?;
            let timing = PacketTiming {
                pts,
                dts: pts,
                duration: Some(config.samples.into()),
            };
            let data = Bytes::copy_from_slice(&self.buffer[used + header..used + size]);
            emit(Event::Packet(config.track.sample(data, timing, true)));
            used += size;
        }
        self.buffer.drain(..used);
        Ok(())
    }
}
