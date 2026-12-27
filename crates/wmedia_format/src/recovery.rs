use crate::{
    Patch, Recording, TrackReport,
    journal::{self, Block, Events, HeaderError, crc32},
    mp4,
};
use std::{ops::Range, time::Duration};
use wmedia_core::Bytes;

/// Most bytes of the media file to ask for at once.
const PART: u64 = 1 << 20;

/// Why a recording cannot be recovered. Keep both files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoverError {
    /// The start of the journal is missing or damaged.
    NotAJournal,
    /// The journal has a version that this library does not know.
    Version(u32),
    /// The media file does not belong to this journal, or its start is
    /// damaged.
    Session,
    /// No checkpoint with a picture agrees with the media file.
    Nothing,
    /// The bytes do not have the length of [Recovery::next_read].
    Length,
    /// [Recovery::next_read] still asks for bytes.
    Unchecked,
    /// An intact journal says something that cannot be.
    Malformed,
}

impl std::fmt::Display for RecoverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAJournal => "not a journal, or its start is damaged",
            Self::Version(v) => return write!(f, "unknown journal version {v}"),
            Self::Session => "the media file belongs to another recording",
            Self::Nothing => "no checkpoint agrees with the media file",
            Self::Length => "unexpected number of media bytes",
            Self::Unchecked => "the media file has not been checked yet",
            Self::Malformed => "the journal contradicts itself",
        })
    }
}
impl std::error::Error for RecoverError {}

/// How to complete the media file. Nothing has been changed yet.
#[derive(Clone, Debug)]
pub struct Recovered {
    /// Cut the media file to this length.
    pub media: u64,
    /// Then append these bytes.
    pub data: Bytes,
    /// Then make the file durable and write this, and the file is complete.
    /// It is needed if a finish or an earlier recovery has written its own.
    pub patch: Patch,
    /// All sound tracks that were added, also those that are omitted.
    pub tracks: Vec<TrackReport>,
    /// Playing time of the file.
    pub duration: Duration,
    /// Bytes of the media file that are cut off. They include what a finish
    /// or an earlier recovery has appended.
    pub lost_media: u64,
    /// Intact checkpoints that could not be used, because their media is
    /// missing or damaged.
    pub lost_checkpoints: u64,
}

/// Completes a flat MP4 from its journal. It does not read or write files.
///
/// Pass the bytes that [Self::next_read] asks for to [Self::check] until it
/// returns None. Then [Self::finish] makes the index. The result only depends
/// on the last good checkpoint, so all of this can be repeated.
pub struct Recovery<'a> {
    session: [u8; 16],
    /// Start of the media file as it was written first, and whether the file
    /// agrees with it.
    header: Vec<u8>,
    checked: bool,
    /// Bytes in it that a finish or a recovery replaces.
    reserved: Range<usize>,
    file: u64,
    /// Checkpoints that may be good, and all intact ones.
    blocks: Vec<Block<'a>>,
    intact: usize,
    /// The block whose media is checked, how far, and the checksum of that.
    test: Option<(usize, u64, u32)>,
}

impl<'a> Recovery<'a> {
    /// Read a journal. `file` is the length of the media file.
    pub fn new(journal: &'a [u8], file: u64) -> Result<Self, RecoverError> {
        let (session, blocks) = journal::read(journal).map_err(|e| match e {
            HeaderError::Damaged => RecoverError::NotAJournal,
            HeaderError::Version(v) => RecoverError::Version(v),
        })?;
        let mut blocks: Vec<_> = blocks.collect();
        let intact = blocks.len();
        let mut writer = mp4::Writer::new(Some(session));
        let header = writer.header(None);
        let reserved = writer.reserved as usize..header.len();
        let good = |b: &Block| b.media <= file && (b.media == 0 || b.media > header.len() as u64);
        blocks.truncate(blocks.iter().take_while(|b| good(b)).count());
        let mut recovery = Self {
            session,
            header,
            checked: false,
            reserved,
            file,
            blocks,
            intact,
            test: None,
        };
        recovery.test_last()?;
        Ok(recovery)
    }

    /// Number of the recording from [Journal::session](crate::Journal).
    pub fn session(&self) -> [u8; 16] {
        self.session
    }

    fn start(&self, block: usize) -> u64 {
        block.checked_sub(1).map_or(0, |i| self.blocks[i].media)
    }

    /// Check the last block with media next.
    fn test_last(&mut self) -> Result<(), RecoverError> {
        let last = (0..self.blocks.len())
            .rev()
            .find(|&i| self.blocks[i].media > self.start(i))
            .ok_or(RecoverError::Nothing)?;
        self.test = Some((last, self.start(last), 0));
        Ok(())
    }

    /// Bytes of the media file to pass to [Self::check], at most 1 MiB. First
    /// the start of the file, then what came with the last checkpoint. Only
    /// if that is damaged, the checkpoint before follows.
    pub fn next_read(&self) -> Option<Range<u64>> {
        if !self.checked {
            return Some(0..self.header.len() as u64);
        }
        let (block, at, _) = self.test?;
        Some(at..self.blocks[block].media.min(at + PART))
    }

    /// Compare a part of the media file with the journal.
    pub fn check(&mut self, bytes: &[u8]) -> Result<(), RecoverError> {
        let wanted = self.next_read().ok_or(RecoverError::Length)?;
        if bytes.len() as u64 != wanted.end - wanted.start {
            return Err(RecoverError::Length);
        }
        if !self.checked {
            // The patch of a finish can be there, or a part of it.
            let mut start = bytes.to_vec();
            start[self.reserved.clone()].copy_from_slice(&self.header[self.reserved.clone()]);
            if start != self.header {
                return Err(RecoverError::Session);
            }
            self.checked = true;
            return Ok(());
        }
        if let Some((block, at, sum)) = &mut self.test {
            *at = wanted.end;
            let mut bytes = bytes;
            if wanted.start == 0 {
                // The journal knows the start without the patch. A block with
                // media is longer than that.
                *sum = crc32(*sum, &self.header);
                bytes = &bytes[self.header.len()..];
            }
            *sum = crc32(*sum, bytes);
            let Block {
                media, sum: all, ..
            } = self.blocks[*block];
            if *at == media {
                let (block, good) = (*block, *sum == all);
                self.test = None;
                if !good {
                    self.blocks.truncate(block);
                    self.test_last()?;
                }
            }
        }
        Ok(())
    }

    /// Make the index for everything up to the last good checkpoint. Tracks
    /// that had not ended then end with their last unit there.
    pub fn finish(self) -> Result<Recovered, RecoverError> {
        if self.next_read().is_some() {
            return Err(RecoverError::Unchecked);
        }
        let mut recording = Recording::replayed(self.session);
        for block in &self.blocks {
            for event in Events(block.events) {
                (event.and_then(|e| recording.replay(e))).ok_or(RecoverError::Malformed)?;
            }
            if recording.media() != block.media {
                return Err(RecoverError::Malformed);
            }
        }
        let media = recording.media();
        let lost_checkpoints = (self.intact - self.blocks.len()) as u64;
        // The tables are all that is needed now.
        drop(self.blocks);
        let (end, duration) = recording.end().map_err(|_| RecoverError::Malformed)?;
        Ok(Recovered {
            media,
            data: end.data,
            patch: end.patch.ok_or(RecoverError::Malformed)?,
            tracks: end.tracks,
            duration,
            lost_media: self.file - media,
            lost_checkpoints,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Journal,
        journal::{Event, Log},
    };

    const SESSION: [u8; 16] = [7; 16];

    fn finish(events: &[Event], file: &[u8]) -> Result<Recovered, RecoverError> {
        let mut log = Log::new(Journal {
            session: SESSION,
            keep_index: false,
        });
        events.iter().for_each(|&e| log.event(e));
        log.media(file);
        let journal = log.checkpoint(file.len() as u64);
        let mut recovery = Recovery::new(&journal, file.len() as u64)?;
        while let Some(range) = recovery.next_read() {
            recovery.check(&file[range.start as usize..range.end as usize])?;
        }
        recovery.finish()
    }

    /// A journal with good checksums can still be wrong, for example after a
    /// mistake in this library. It gives an error or a file, but no panic.
    #[test]
    fn contradictions_are_refused() {
        let good = [
            Event::Track {
                rate: 48_000,
                channels: 2,
                default: false,
                first_valid: Some(0),
                name: "a",
            },
            Event::Start {
                time_base: (1, 60),
                size: (64, 64),
                origin: 0,
                shown: 2,
                entry: &[0; 100],
            },
            Event::Picture {
                key: true,
                size: 10,
                step: 0,
                delay: 2,
                duration: 1,
            },
            Event::Sound {
                id: 2,
                anchor: 0,
                start: 1600,
            },
            Event::Unit { id: 2, size: 5 },
            Event::Unit { id: 2, size: 6 },
            Event::End {
                id: 2,
                end: Some(2000),
            },
        ];
        let mut file = mp4::Writer::new(Some(SESSION)).header(None);
        file.resize(file.len() + 10 + 5 + 6 + 3 * 8, 1);
        let end = finish(&good, &file).unwrap();
        assert_eq!(end.media, file.len() as u64);

        // Leave out, repeat or move one.
        for i in 0..good.len() {
            for j in 0..=good.len() {
                let mut events = good.to_vec();
                let event = events.remove(i);
                let _ = finish(&events, &file);
                events.insert(j.min(events.len()), event);
                let _ = finish(&events, &file);
                events.insert(i, event);
                // Only another track or the same end again are possible.
                assert!(
                    finish(&events, &file).is_err()
                        || matches!(event, Event::End { .. } | Event::Track { .. })
                );
            }
        }
        // Numbers that do not fit.
        let extremes = [
            i64::MIN,
            i64::MIN + 1,
            -1,
            0,
            1,
            1601,
            i64::MAX - 1,
            i64::MAX,
        ];
        for a in extremes {
            for b in extremes {
                let (long, short) = (a as u64, b as u32);
                let change = |at: usize, event| {
                    let mut events = good;
                    events[at] = event;
                    let _ = finish(&events, &file);
                };
                change(
                    0,
                    Event::Track {
                        rate: long as u32,
                        channels: short,
                        default: true,
                        first_valid: Some(a),
                        name: "\0",
                    },
                );
                for time_base in [(1, 60), (short, 1), (1, short), (long as u32, short)] {
                    change(
                        1,
                        Event::Start {
                            time_base,
                            size: (64, 64),
                            origin: a,
                            shown: b,
                            entry: &[],
                        },
                    );
                }
                change(
                    2,
                    Event::Picture {
                        key: false,
                        size: 10,
                        step: long,
                        delay: short,
                        duration: short,
                    },
                );
                let (id, start) = (2, b);
                change(
                    3,
                    Event::Sound {
                        id,
                        anchor: a,
                        start,
                    },
                );
                let end = Some(a);
                change(6, Event::End { id: short, end });
                change(6, Event::End { id, end });
                change(4, Event::Unit { id: short, size: 5 });
            }
        }
    }
}
