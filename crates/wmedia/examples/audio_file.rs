//! Play, seek and replay one track. Only the host example opens a file.
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use wmedia::audio_file::FileDecoder;
use wmedia::core::{Audio, Bytes, Output, Rounding, Session, SubmitError, Timestamp};
use wmedia::format::demux::{Description, Event, MediaReader, SeekState, Step, TrackKind};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Host {
    file: File,
    reader: MediaReader,
    offset: u64,
    window: Bytes,
}

impl Host {
    fn next(&mut self) -> Result<Option<Event>> {
        loop {
            match self.reader.poll(self.offset, &self.window)? {
                Step::Event(event) => return Ok(Some(event)),
                Step::End => return Ok(None),
                Step::Read(range) => {
                    let length = usize::try_from(range.end - range.start)?;
                    if length > 64 << 20 {
                        return Err("example window limit".into());
                    }
                    let mut data = vec![0; length];
                    self.file.seek(SeekFrom::Start(range.start))?;
                    self.file.read_exact(&mut data)?;
                    self.offset = range.start;
                    self.window = data.into();
                }
            }
        }
    }

    fn play(&mut self, id: u32, from: Option<Timestamp>) -> Result<Played> {
        let mut decoder = None;
        let mut played = Played::default();
        while let Some(event) = self.next()? {
            match event {
                Event::Track(track) if track.id == id => {
                    if let Some(mut old) = decoder.take() {
                        played.drain(&mut old, true)?;
                    }
                    decoder = Some(FileDecoder::new(&track, from)?);
                }
                Event::Packet(mut sample) if sample.track == id => {
                    let d = decoder.as_mut().ok_or("packet without track")?;
                    loop {
                        match d.send(sample) {
                            Ok(()) => break,
                            Err(SubmitError::Full(retry)) => {
                                played.drain(d, false)?;
                                sample = retry;
                            }
                            Err(SubmitError::Failed(_, e)) => return Err(e.into()),
                            Err(_) => return Err("rejected audio packet".into()),
                        }
                    }
                    played.drain(d, false)?;
                }
                Event::Unsupported { track, reason } if track == id => {
                    return Err(format!("track {track} unsupported ({reason})").into());
                }
                Event::Discontinuity { track } if track.is_none_or(|t| t == id) => {
                    return Err("reset after discontinuity".into());
                }
                _ => {}
            }
        }
        if let Some(mut d) = decoder {
            played.drain(&mut d, true)?;
        }
        Ok(played)
    }
}

#[derive(Default, PartialEq)]
struct Played {
    frames: u64,
    media: Option<Audio>,
    first: Option<Timestamp>,
    end: Option<Timestamp>,
}

impl Played {
    fn drain(&mut self, d: &mut FileDecoder, eof: bool) -> Result<()> {
        if eof {
            d.finish()?;
        }
        loop {
            match d.receive()? {
                Output::Ready(pcm) => {
                    if self.media != Some(pcm.media()) {
                        println!(
                            "PCM {:?}, speakers {:?}, first trim {:?}",
                            pcm.media(),
                            d.speakers(pcm.media()),
                            d.last_trim()
                        );
                        self.media = Some(pcm.media());
                    }
                    let mut end = pcm.pts.ok_or("PCM without a timestamp")?;
                    self.first.get_or_insert(end);
                    end.ticks = end
                        .ticks
                        .checked_add(i64::try_from(pcm.frames())?)
                        .ok_or("PCM time overflow")?;
                    self.end = Some(end);
                    self.frames += pcm.frames() as u64;
                    // Forward pcm.channel(i) to the application's audio graph here.
                }
                Output::NeedInput if !eof => return Ok(()),
                Output::End if eof => return Ok(()),
                _ => return Err("unexpected decoder progress".into()),
            }
        }
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let file = File::open(
        args.next()
            .ok_or("expected PATH [relative_sample [track_id]]")?,
    )?;
    let seek = args
        .next()
        .map(|s| s.to_string_lossy().parse::<u64>())
        .transpose()?;
    let selected = args
        .next()
        .map(|s| s.to_string_lossy().parse::<u32>())
        .transpose()?;
    let reader = MediaReader::new(file.metadata()?.len());
    let mut host = Host {
        file,
        reader,
        offset: 0,
        window: Bytes::new(),
    };
    if !matches!(host.next()?, Some(Event::Info)) {
        return Err("missing info".into());
    }
    let info = host.reader.info().unwrap();
    println!(
        "{:?}, start {:?}, length {:?}, seek {:?}",
        info.format, info.start, info.duration, info.seek
    );
    for t in &info.tracks {
        let tag = t.codec_tag.map(|tag| tag.to_string()).unwrap_or_default();
        println!(
            "track {} {:?} {} start {:?}, length {:?}",
            t.id, t.kind, tag, t.start, t.duration
        );
        match &t.description {
            Description::Known(track) => {
                if let wmedia::core::AnyStream::Audio(s) = &track.stream {
                    println!(
                        "  {} {:?} clock {:?} presentation {:?}",
                        s.codec.codec.0, s.media, s.time_base, track.presentation
                    );
                }
            }
            Description::Unsupported(why) => println!("  unsupported ({why})"),
            Description::Pending => println!("  awaiting configuration"),
        }
    }
    let id = info
        .tracks
        .iter()
        .find(|t| {
            t.kind == TrackKind::Audio
                && selected.map_or_else(|| t.track().is_some(), |id| t.id == id)
        })
        .ok_or("no readable audio track")?
        .id;
    let start = info.start; // Convert to the actual output sample clock after the first pass.
    let first = host.play(id, None)?;
    println!("sequential {} frames at {:?}", first.frames, first.first);
    let clock = first
        .first
        .ok_or("missing first audio timestamp")?
        .time_base;
    let origin = start.unwrap_or(Timestamp {
        ticks: 0,
        time_base: clock,
    });
    let state = host.reader.info().unwrap().seek;
    if state == SeekState::NeedsScan {
        host.reader.scan()?;
        if !matches!(host.next()?, Some(Event::Info)) {
            return Err("scan failed".into());
        }
    }
    if host.reader.info().unwrap().seek == SeekState::Ready {
        let mut target = origin
            .rescale(clock, Rounding::Nearest)
            .ok_or("invalid start")?;
        target.ticks = match seek {
            Some(relative) => target
                .ticks
                .checked_add(i64::try_from(relative)?)
                .ok_or("seek overflow")?,
            None => {
                // Frame counts alone are not durations when the output clock changes.
                let end = first
                    .end
                    .and_then(|t| t.rescale(clock, Rounding::Nearest))
                    .ok_or("invalid end")?;
                target.ticks.midpoint(end.ticks)
            }
        };
        host.reader.seek(target)?;
        let tail = host.play(id, Some(target))?;
        println!(
            "seek {} -> {} frames at {:?}",
            target.ticks, tail.frames, tail.first
        );
    }
    host.reader.seek(origin)?;
    let replay = host.play(id, None)?;
    println!("replay {} frames", replay.frames);
    if replay != first {
        return Err("replay changed".into());
    }
    Ok(())
}
