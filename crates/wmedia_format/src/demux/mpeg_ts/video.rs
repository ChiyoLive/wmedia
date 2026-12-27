//! Reuse the access unit splitters and syntax of the video crates.
//! A picture may start in one PES and finish in the next.
use super::{Clock, Error, Event, MAX_CONFIG, Result, Track, clock_base};
use std::{collections::BTreeMap, sync::Arc};
use wmedia_core::{AnyStream, Bytes, Codec, CodecParameters, StreamDesc, Video};
use wmedia_h264::{H264, bits::BitReader, nal};
use wmedia_h265::H265;

enum Splitter {
    Avc(Box<wmedia_h264::AccessUnits>),
    Hevc(wmedia_h265::AccessUnits),
}

pub(super) struct Pictures {
    splitter: Splitter,
    sets: Sets,
}

impl Pictures {
    pub(super) fn new(id: u32, hevc: bool) -> Self {
        Self {
            splitter: if hevc {
                Splitter::Hevc(Default::default())
            } else {
                Splitter::Avc(Default::default())
            },
            sets: Sets {
                id,
                hevc,
                ..Sets::default()
            },
        }
    }

    pub(super) fn branch(&self) -> Self {
        Self {
            sets: self.sets.clone(),
            ..Self::new(self.sets.id, self.sets.hevc)
        }
    }

    pub(super) fn discard(&mut self) {
        match &mut self.splitter {
            Splitter::Avc(v) => **v = Default::default(),
            Splitter::Hevc(v) => *v = Default::default(),
        }
    }

    pub(super) fn push(
        &mut self,
        data: &[u8],
        clock: &mut Clock,
        emit: &mut impl FnMut(Event),
    ) -> Result<()> {
        self.split(Some(data), clock, emit)
    }

    pub(super) fn finish(&mut self, clock: &mut Clock, emit: &mut impl FnMut(Event)) -> Result<()> {
        self.split(None, clock, emit)
    }

    fn split(
        &mut self,
        data: Option<&[u8]>,
        clock: &mut Clock,
        emit: &mut impl FnMut(Event),
    ) -> Result<()> {
        let mut result = Ok(());
        let output = |unit: Bytes| {
            if result.is_ok() {
                result = self.sets.picture(unit, clock, emit);
            }
        };
        match (&mut self.splitter, data) {
            (Splitter::Avc(v), Some(bytes)) => v.push(bytes, output),
            (Splitter::Hevc(v), Some(bytes)) => v.push(bytes, output),
            (Splitter::Avc(v), None) => v.finish(output),
            (Splitter::Hevc(v), None) => v.finish(output),
        }
        result
    }
}

// Keep the original parameter set bytes. Re-encoding a parsed SPS can
// change optional fields. Only the pair named by the slice is active.
#[derive(Clone, Default)]
struct Sets {
    id: u32,
    hevc: bool,
    vps: BTreeMap<u8, Bytes>,
    sps: BTreeMap<u8, (Video, Bytes)>,
    pps: BTreeMap<u8, (u8, Bytes)>,
    active: Option<(u8, Track)>,
    scratch: Vec<u8>,
}

impl Sets {
    fn picture(
        &mut self,
        data: Bytes,
        clock: &mut Clock,
        emit: &mut impl FnMut(Event),
    ) -> Result<()> {
        let timing = clock.take(data.len());
        let mut pps_id = None;
        let mut key = false;
        for unit in nal::start_code_units(&data) {
            let (kind, head) = if self.hevc {
                let Some(h) = wmedia_h265::nal::Header::read(unit).filter(|h| h.layer == 0) else {
                    continue;
                };
                (h.kind, 2)
            } else {
                if unit[0] & 0x80 != 0 {
                    continue;
                }
                (unit[0] & 31, 1)
            };
            match (self.hevc, kind) {
                (false, 7 | 8) | (true, 32..=34) => self.parameter(kind, unit)?,
                (false, 1 | 2 | 5) | (true, 0..=9 | 16..=21) => {
                    key = if self.hevc {
                        (16..=21).contains(&kind)
                    } else {
                        kind == 5
                    };
                    // Only the first few bits of the first slice are needed.
                    nal::unescape_into(&unit[head..unit.len().min(head + 32)], &mut self.scratch);
                    let mut r = BitReader::new(&self.scratch);
                    let read = if self.hevc {
                        r.skip(if key { 2 } else { 1 }).and_then(|_| r.ue())
                    } else {
                        r.ue().and_then(|_| r.ue()).and_then(|_| r.ue())
                    };
                    pps_id = read.ok().and_then(|v| u8::try_from(v).ok());
                    break;
                }
                _ => {}
            }
        }
        // Joining in the middle of a GOP is normal. Wait for a usable pair.
        let Some(id) = pps_id else { return Ok(()) };
        if self.active.as_ref().is_none_or(|(old, _)| *old != id) {
            let Some((sps_id, pps)) = self.pps.get(&id) else {
                return Ok(());
            };
            let Some((media, sps)) = self.sps.get(sps_id) else {
                return Ok(());
            };
            let mut init = Vec::new();
            let vps = if self.hevc {
                self.vps.get(&(sps[2] >> 4))
            } else {
                None
            };
            for bytes in vps.into_iter().chain([sps, pps]) {
                init.extend([0, 0, 0, 1]);
                init.extend_from_slice(bytes);
            }
            let (codec, framing) = if self.hevc {
                (H265::ID, wmedia_h265::ANNEX_B)
            } else {
                (H264::ID, wmedia_h264::ANNEX_B)
            };
            let stream = Arc::new(StreamDesc {
                media: *media,
                time_base: clock_base(),
                codec: CodecParameters {
                    codec,
                    framing,
                    init_data: init.into(),
                },
            });
            let track = Track::new(self.id, AnyStream::Video(stream));
            emit(Event::Track(track.clone()));
            self.active = Some((id, track));
        }
        if let Some((_, track)) = &self.active {
            emit(Event::Packet(track.sample(data, timing, key)));
        }
        Ok(())
    }

    fn parameter(&mut self, kind: u8, unit: &[u8]) -> Result<()> {
        if unit.len() > u16::MAX as usize {
            return Err(Error::Limit("parameter set"));
        }
        // The sender can announce future sets while the current
        // configuration is still in use. Only invalidate a related pair.
        let active_pps = self.active.as_ref().map(|(id, _)| *id);
        let active_sps = active_pps.and_then(|id| self.pps.get(&id).map(|(sps, _)| *sps));
        let changed = if kind == 32 {
            let id = unit.get(2).ok_or(Error::Truncated)? >> 4;
            if self.vps.get(&id).is_some_and(|old| old.as_ref() == unit) {
                return Ok(());
            }
            self.vps.insert(id, Bytes::copy_from_slice(unit));
            active_sps
                .and_then(|sid| self.sps.get(&sid))
                .is_some_and(|(_, sps)| sps[2] >> 4 == id)
        } else if matches!(kind, 7 | 33) {
            let (id, size) = if self.hevc {
                let sps = wmedia_h265::Sps::read(unit).map_err(|error| match error {
                    wmedia_h265::Error::Unsupported(_) => Error::Unsupported("HEVC SPS"),
                    _ => Error::Invalid("HEVC SPS"),
                })?;
                (sps.id, sps.size())
            } else {
                let sps = wmedia_h264::Sps::read(unit).map_err(|error| match error {
                    wmedia_h264::Error::Unsupported(_) => Error::Unsupported("AVC SPS"),
                    _ => Error::Invalid("AVC SPS"),
                })?;
                (sps.id, sps.size())
            };
            if self
                .sps
                .get(&id)
                .is_some_and(|(_, old)| old.as_ref() == unit)
            {
                return Ok(());
            }
            self.sps.insert(
                id,
                (
                    size.ok_or(Error::Invalid("SPS size"))?,
                    Bytes::copy_from_slice(unit),
                ),
            );
            active_sps == Some(id)
        } else {
            nal::unescape_into(&unit[if self.hevc { 2 } else { 1 }..], &mut self.scratch);
            let mut r = BitReader::new(&self.scratch);
            let mut number = || {
                r.ue()
                    .ok()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or(Error::Invalid("PPS id"))
            };
            let (id, sps) = (number()?, number()?);
            if self
                .pps
                .get(&id)
                .is_some_and(|(_, old)| old.as_ref() == unit)
            {
                return Ok(());
            }
            self.pps.insert(id, (sps, Bytes::copy_from_slice(unit)));
            active_pps == Some(id)
        };
        let bytes: usize = self
            .vps
            .values()
            .map(Bytes::len)
            .chain(self.sps.values().map(|(_, b)| b.len()))
            .chain(self.pps.values().map(|(_, b)| b.len()))
            .sum();
        if bytes > MAX_CONFIG {
            return Err(Error::Limit("TS parameter sets"));
        }
        if changed {
            self.active = None;
        }
        Ok(())
    }
}
