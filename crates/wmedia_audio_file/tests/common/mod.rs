//! Plays a file in memory. Not every test uses all of it.
#![allow(dead_code)]
use std::ops::Range;
use wmedia_audio_file::FileDecoder;
use wmedia_core::{AnyPacket, Bytes, Output, Rounding, Session, TimeBase, Timestamp};
use wmedia_format::demux::{Description, Event, MediaReader, SeekState, Step, TrackKind};

pub struct AudioFile {
    pub reader: MediaReader,
    pub data: Bytes,
    pub id: u32,
    pub decoder: FileDecoder,
    pub clock: TimeBase,
}

#[derive(Default)]
pub struct Pass {
    pub first_decoded: Option<i64>,
    pub ranges: Vec<Range<i64>>,
    pub pcm: Vec<f32>,
}

impl AudioFile {
    pub fn open(data: Bytes, rate: u32) -> Self {
        let mut reader = MediaReader::new(data.len() as u64);
        assert!(matches!(
            reader.poll(0, &data),
            Ok(Step::Event(Event::Info))
        ));
        let info = reader.info().unwrap();
        let t = info
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio)
            .unwrap();
        let Description::Known(track) = &t.description else {
            panic!()
        };
        let decoder = FileDecoder::new(track, None).unwrap();
        Self {
            id: t.id,
            reader,
            data,
            decoder,
            clock: TimeBase::new(1, rate).unwrap(),
        }
    }

    pub fn play(&mut self, at: Option<i64>) -> Pass {
        let target = at.map(|ticks| Timestamp {
            ticks,
            time_base: self.clock,
        });
        if let Some(t) = target {
            if self.reader.info().unwrap().seek == SeekState::NeedsScan {
                self.reader.scan().unwrap();
                assert!(matches!(
                    self.reader.poll(0, &self.data),
                    Ok(Step::Event(Event::Info))
                ));
            }
            self.reader.seek(t).unwrap();
            self.decoder.restart(target).unwrap();
        }
        let mut pass = Pass::default();
        let mut announced = false;
        loop {
            match self.reader.poll(0, &self.data).unwrap() {
                Step::Event(Event::Track(track)) if track.id == self.id => {
                    let info = self.reader.info().unwrap();
                    let t = info.tracks.iter().find(|t| t.id == self.id).unwrap();
                    if let Some(range) = &track.presentation {
                        assert_eq!(range.start, t.start.unwrap().ticks);
                    }
                    announced = true;
                }
                Step::Event(Event::Packet(p)) if p.track == self.id => {
                    assert!(announced);
                    self.decoder.send(p).unwrap();
                    let trim = self.decoder.last_trim().unwrap();
                    pass.first_decoded.get_or_insert(trim.decoded.start);
                    match self.decoder.receive().unwrap() {
                        Output::Ready(b) => {
                            let t = b.pts.unwrap();
                            assert_eq!(t.time_base, self.clock);
                            let end = t.ticks + b.frames() as i64;
                            if let Some(last) = pass.ranges.last_mut()
                                && last.end == t.ticks
                            {
                                last.end = end;
                            } else {
                                pass.ranges.push(t.ticks..end);
                            }
                            pass.pcm.extend(b.channel(0).unwrap());
                        }
                        Output::NeedInput => {
                            assert!(self.decoder.last_trim().unwrap().kept.is_empty())
                        }
                        _ => panic!(),
                    }
                }
                Step::Event(_) => {}
                Step::End => break,
                Step::Read(r) => panic!("unexpected read {r:?}"),
            }
        }
        self.decoder.finish().unwrap();
        assert!(matches!(self.decoder.receive(), Ok(Output::End)));
        pass
    }

    /// After a scan.
    pub fn open_again(&mut self) {
        assert!(matches!(
            self.reader.poll(0, &self.data),
            Ok(Step::Event(Event::Info))
        ));
    }

    /// The sample rate of each part, and where its packets are without gaps.
    pub fn packets(&mut self) -> Vec<(u32, Range<i64>)> {
        let mut parts: Vec<(u32, Range<i64>)> = Vec::new();
        loop {
            let packet = match self.reader.poll(0, &self.data).unwrap() {
                Step::Event(Event::Packet(sample)) => match sample.packet {
                    AnyPacket::Audio(packet) => packet,
                    AnyPacket::Video(_) => continue,
                },
                Step::Event(_) => continue,
                Step::End => return parts,
                Step::Read(r) => panic!("unexpected read {r:?}"),
            };
            let rate = packet.stream.media.sample_rate;
            let base = TimeBase::from_sample_rate(rate);
            let samples = |ticks| {
                let from = packet.stream.time_base;
                from.rescale(ticks, base, Rounding::Nearest).unwrap()
            };
            let start = samples(packet.timing.pts.unwrap());
            let end = start + samples(packet.timing.duration.unwrap() as i64);
            match parts.last_mut() {
                Some((r, range)) if *r == rate.get() && range.end == start => range.end = end,
                _ => parts.push((rate.get(), start..end)),
            }
        }
    }

    pub fn check(&mut self, first: Pass, span: Range<i64>, history: i64) {
        assert_eq!(first.ranges, std::slice::from_ref(&span));
        let mid = span.start + (span.end - span.start) / 2 + 7;
        for pos in [mid, span.start + 1, span.end - 1, span.end, span.end + 12] {
            let pass = self.play(Some(pos));
            if pos == mid {
                assert!(pass.first_decoded.unwrap() <= mid - history);
            }
            if pos < span.end {
                assert_eq!(pass.ranges, std::slice::from_ref(&(pos..span.end)));
                assert_eq!(pass.pcm.len() as i64, span.end - pos);
            } else {
                assert!(pass.pcm.is_empty());
            }
        }
        for _ in 0..2 {
            let again = self.play(Some(0));
            assert_eq!(again.ranges, first.ranges);
            assert_eq!(again.pcm, first.pcm);
        }
    }
}

/// Compare seeks of a new reader and of one that has read the file with what
/// follows the same position from the start.
pub fn seeks_agree(data: &Bytes, rate: u32, targets: &[i64]) -> Vec<Range<i64>> {
    let mut warm = AudioFile::open(data.clone(), rate);
    let all = warm.play(None).ranges;
    for &at in targets {
        let rest = all.iter().filter(|r| r.end > at);
        let rest: Vec<_> = rest.map(|r| at.max(r.start)..r.end).collect();
        let mut cold = AudioFile::open(data.clone(), rate);
        assert_eq!(cold.play(Some(at)).ranges, rest, "first seek to {at}");
        assert_eq!(warm.play(Some(at)).ranges, rest, "later seek to {at}");
    }
    all
}
