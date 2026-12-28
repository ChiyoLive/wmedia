//! Sparse seeking for files made of consecutive audio frames. Keep no packet
//! data in the index. A scan reads frame boundaries without decoding sound.
use crate::demux::{
    Description, Error, Event, Format, MediaInfo, Precision, Result, SeekState, TIME, Track,
    TrackInfo, TrackKind,
    media::{Container, Input, Reads, Span},
};
use std::ops::Range;
use wmedia_core::{AnyStream, Bytes, Rounding, TimeBase, Timestamp};

#[derive(Clone, Copy, Default)]
pub(super) struct Point {
    pub at: u64,
    pub sample: u64,
}

pub(super) const MAX_POINTS: usize = 65536;

pub(super) struct Source {
    pub format: Format,
    pub track: Track,
    pub bytes: Range<u64>,
    /// Physical sample count, including encoder delay and padding if present.
    pub samples: Option<u64>,
    pub points: Vec<Point>,
    pub preroll: u64,
}

impl Source {
    fn clock(&self) -> TimeBase {
        match &self.track.stream {
            AnyStream::Audio(s) => s.time_base,
            _ => unreachable!(),
        }
    }
}

pub(super) trait Frames {
    fn open(&mut self, input: Input<'_>) -> Reads<Source>;
    fn frame(&self, input: Input<'_>, pos: Point, end: u64) -> Reads<(Bytes, u32)>;
}

#[derive(Default)]
pub(super) struct Framed<F> {
    reader: F,
    source: Option<Source>,
    pos: Point,
    announce: bool,
    skip_to: u64,
    scanning: bool,
    scanned: bool,
    step: u64,
}

impl<F: Frames> Framed<F> {
    fn source(&self) -> &Source {
        self.source.as_ref().unwrap()
    }

    fn advance(&mut self, input: Input<'_>) -> Reads<Option<(Bytes, u32)>> {
        let source = self.source();
        if self.pos.at == source.bytes.end {
            return if self.pos.sample == 0 || source.samples.is_some_and(|s| s != self.pos.sample) {
                Err(Error::Truncated.into())
            } else {
                Ok(None)
            };
        }
        let (bytes, frames) = self.reader.frame(input, self.pos, source.bytes.end)?;
        let sample = self.pos.sample.checked_add(frames.into()).ok_or(TIME)?;
        if frames == 0
            || bytes.is_empty()
            || bytes.len() as u64 > source.bytes.end - self.pos.at
            || sample > i64::MAX as u64
            || source.samples.is_some_and(|s| s < sample)
        {
            return Err(Error::Invalid("audio frame extent").into());
        }
        self.pos.at += bytes.len() as u64;
        self.pos.sample = sample;
        Ok(Some((bytes, frames)))
    }
}

impl<F: Frames> Container for Framed<F> {
    fn open(&mut self, input: Input<'_>) -> Reads<()> {
        let source = self.reader.open(input)?;
        self.source = Some(source);
        self.rewind()?;
        Ok(())
    }

    fn info(&self) -> MediaInfo {
        let s = self.source();
        let mut info = TrackInfo::new(1, TrackKind::Audio, Description::Known(s.track.clone()));
        let (start, end) = match &s.track.presentation {
            Some(range) => (range.start, Some(range.end)),
            None => (0, s.samples.map(|n| n as i64)),
        };
        let precision = if self.scanned {
            Precision::Exact
        } else {
            Precision::Declared
        };
        info.set_span(Some(Span { start, end }), s.clock(), precision);
        let seek = if self.scanned || (!self.scanning && !s.points.is_empty()) {
            SeekState::Ready
        } else {
            SeekState::NeedsScan
        };
        MediaInfo::new(s.format, seek, vec![info])
    }

    fn next(&mut self, input: Input<'_>) -> Reads<Option<Event>> {
        if std::mem::take(&mut self.announce) {
            return Ok(Some(Event::Track(self.source().track.clone())));
        }
        loop {
            let at = self.pos.sample;
            let Some((bytes, frames)) = self.advance(input)? else {
                return Ok(None);
            };
            if self.pos.sample > self.skip_to {
                let source = self.source();
                let timing = super::timing(at as i64, frames.into());
                let sample = source
                    .track
                    .sample(bytes, timing, at == 0 || source.preroll == 0);
                return Ok(Some(Event::Packet(sample)));
            }
        }
    }

    fn rewind(&mut self) -> Result<()> {
        if self.scanning {
            self.source.as_mut().unwrap().points.clear();
            self.scanning = false;
        }
        self.pos = Point {
            at: self.source().bytes.start,
            sample: 0,
        };
        self.skip_to = 0;
        self.announce = true;
        Ok(())
    }

    fn seek(&mut self, time: Timestamp) -> Result<()> {
        self.rewind()?;
        let s = self.source();
        let target = time
            .rescale(s.clock(), Rounding::Floor)
            .ok_or(TIME)?
            .ticks
            .max(0) as u64;
        if let Some(samples) = s.samples
            && target >= samples
        {
            self.pos = Point {
                at: s.bytes.end,
                sample: samples,
            };
            return Ok(());
        }
        let from = target.saturating_sub(s.preroll);
        let n = s.points.partition_point(|p| p.sample <= from);
        if n != 0 {
            self.pos = s.points[n - 1];
        }
        self.skip_to = from;
        Ok(())
    }

    fn scan(&mut self, input: Input<'_>) -> Reads<()> {
        if !self.scanning {
            self.rewind()?;
            self.source.as_mut().unwrap().points.clear();
            self.scanning = true;
            self.step = u64::from(self.source().clock().ratio().1);
        }
        loop {
            let pos = self.pos;
            if self.advance(input)?.is_none() {
                break;
            }
            let points = &mut self.source.as_mut().unwrap().points;
            if points
                .last()
                .is_none_or(|p| pos.sample - p.sample >= self.step)
            {
                if points.len() == MAX_POINTS {
                    let mut keep = false;
                    points.retain(|_| {
                        keep = !keep;
                        keep
                    });
                    self.step = self.step.saturating_mul(2);
                }
                points.push(pos);
            }
        }
        self.source.as_mut().unwrap().samples = Some(self.pos.sample);
        self.scanned = true;
        self.scanning = false;
        self.rewind()?;
        Ok(())
    }
}
