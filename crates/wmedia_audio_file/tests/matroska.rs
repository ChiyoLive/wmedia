//! File-level audio timing, independently of the muxer's reported Duration.
use std::ops::Range;
use wmedia_audio_file::FileDecoder;
use wmedia_core::{Bytes, Output, Rounding, Session, TimeBase, Timestamp};
use wmedia_format::demux::{Description, Event, MediaReader, SeekState, Step, TrackKind};

fn elem(id: u32, payload: impl AsRef<[u8]>) -> Vec<u8> {
    let payload = payload.as_ref();
    let id = id.to_be_bytes();
    let used = id.iter().position(|&b| b != 0).unwrap();
    let size = (1u64 << 56 | payload.len() as u64).to_be_bytes();
    [&id[used..], &size, payload].concat()
}

fn file(codec: &str, private: &[u8], delay: u64, blocks: Vec<u8>) -> Bytes {
    let track = [
        elem(0xd7, [1]),
        elem(0x83, [2]),
        elem(0x86, codec),
        elem(0x63a2, private),
        elem(0x56aa, delay.to_be_bytes()),
        elem(0x56bb, 350_000_000u64.to_be_bytes()),
    ]
    .concat();
    let segment = [
        elem(0x1549a966, []),
        elem(0x1654ae6b, elem(0xae, track)),
        elem(0x1f43b675, [elem(0xe7, [0]), blocks].concat()),
    ]
    .concat();
    let doc = if codec == "A_OPUS" {
        "webm"
    } else {
        "matroska"
    };
    [
        elem(0x1a45dfa3, elem(0x4282, doc)),
        elem(0x18538067, segment),
    ]
    .concat()
    .into()
}

fn block(ms: i16, data: &[u8], padding: i64) -> Vec<u8> {
    let [a, b] = ms.to_be_bytes();
    let mut group = elem(0xa1, [&[0x81, a, b, 0][..], data].concat());
    if padding != 0 {
        group.extend(elem(0x75a2, padding.to_be_bytes()));
    }
    elem(0xa0, group)
}

struct AudioFile {
    reader: MediaReader,
    data: Bytes,
    id: u32,
    decoder: FileDecoder,
    clock: TimeBase,
}

#[derive(Default)]
struct Pass {
    first_decoded: Option<i64>,
    ranges: Vec<Range<i64>>,
    pcm: Vec<f32>,
}

impl AudioFile {
    fn open(data: Bytes, rate: u32) -> Self {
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

    fn play(&mut self, at: Option<i64>) -> Pass {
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
                    assert_eq!(
                        track.presentation.as_ref().unwrap().start,
                        t.start.unwrap().ticks
                    );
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

    fn check(&mut self, first: Pass, span: Range<i64>, history: i64) {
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

const OPUS: &[u8] = b"OpusHead\x01\x018\x01\x80\xbb\x00\x00\x00\x00\x00";
const SILENCE: &[u8] = &[0xf8, 0xff, 0xfe];
const AAC: &[u8] = &[1, 0x18, 0x20, 7];

#[test]
fn opus_delay_rounding_preroll_and_end_padding() {
    for offset in [0, 100] {
        let mut blocks = Vec::new();
        for i in 0..51 {
            let ms = offset + i * 20 + i16::from(i > 0);
            let pad = if i == 50 { 13_229_167 } else { 0 }; // 635 samples
            blocks.extend(block(ms, SILENCE, pad));
        }
        let mut f = AudioFile::open(file("A_OPUS", OPUS, 6_500_000, blocks), 48000);
        let start = i64::from(offset) * 48;
        let first = f.play(None);
        assert_eq!(first.first_decoded, Some(start - 312));
        f.check(first, start..start + 48013, 350 * 48);
        let track = &f.reader.info().unwrap().tracks[0];
        let len = track.duration.unwrap();
        assert_eq!(
            len.time_base
                .rescale(len.ticks as i64, f.clock, Rounding::Nearest),
            Some(48013)
        );
    }
}

#[test]
fn aac_44100_negative_start_and_rounded_blocks() {
    let mut blocks = Vec::new();
    for i in 0..101 {
        let ms = (i * 10240 / 441) as i16;
        blocks.extend(block(ms, AAC, 0));
    }
    let mut f = AudioFile::open(file("A_AAC", &[0x12, 0x08], 23_219_955, blocks), 44100);
    let first = f.play(None);
    assert_eq!(first.first_decoded, Some(-1024));
    f.check(first, 0..102400, 350 * 441 / 10);
}

#[test]
fn partial_negative_pts_signed_padding_and_a_real_gap() {
    let blocks = [
        block(-10, AAC, 0),
        block(11, AAC, 0),
        block(50, AAC, -1_000_000),
        block(71, AAC, 2_000_000),
    ]
    .concat();
    let mut f = AudioFile::open(file("A_AAC", &[0x11, 0x88], 0, blocks), 48000);
    assert_eq!(f.play(None).ranges, [0..1568, 2448..4352]);
    assert_eq!(
        f.play(Some(1600)).ranges,
        std::slice::from_ref(&(2448..4352))
    );
    assert_eq!(f.play(Some(0)).ranges, [0..1568, 2448..4352]);
}

#[test]
#[ignore = "requires ffmpeg with libx264, AAC, libvpx and libopus"]
fn mixed_files_with_cues() {
    for (ext, video, audio, samples, history) in [
        ("mkv", "libx264", "aac", 144 * 1024, 1024),
        ("mkv", "libx264", "libopus", 144013, 3840),
        ("webm", "libvpx-vp9", "libopus", 144013, 3840),
    ] {
        let path = std::env::temp_dir().join(format!("wmedia_audio_{}.{ext}", std::process::id()));
        let result = std::process::Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=96x64:rate=25:duration=3",
            ])
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=sample_rate=48000:duration=4",
                "-af",
            ])
            .arg(format!("atrim=end_sample={samples}"))
            .args(["-c:v", video, "-g", "25", "-c:a", audio])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let data = std::fs::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let mut f = AudioFile::open(data.into(), 48000);
        assert_eq!(f.reader.info().unwrap().seek, SeekState::Ready);
        // Older muxers leave a whole AAC priming unit in the file without
        // declaring CodecDelay. There is then no edit authorizing its removal.
        let first = f.play(None);
        let extra = match (audio, first.first_decoded.unwrap()) {
            ("aac", 0) => 1024,
            ("aac", -1024) | ("libopus", -312) => 0,
            (_, at) => panic!("unexpected {audio} first packet at {at}"),
        };
        f.check(first, 0..samples + extra, history);
    }
}

#[test]
fn opus_lace_uses_individual_lengths_and_shared_padding() {
    // Two packets of equal size, 20 ms then 10 ms. The last 15 ms
    // belong to padding, including the entire second packet.
    let mut lace = vec![0x81, 0, 0, 4, 1];
    lace.extend(SILENCE);
    lace.extend([0xf0, 0xff, 0xfe]);
    let group = elem(
        0xa0,
        [
            elem(0xa1, lace),
            elem(0x9b, [30]),
            elem(0x75a2, 15_000_000i64.to_be_bytes()),
        ]
        .concat(),
    );
    let mut f = AudioFile::open(file("A_OPUS", OPUS, 6_500_000, group), 48000);
    let pass = f.play(None);
    assert_eq!(pass.ranges, std::slice::from_ref(&(0..408)));
    assert_eq!(f.play(Some(407)).pcm.len(), 1);
    assert_eq!(
        f.reader.info().unwrap().tracks[0].duration.unwrap().ticks,
        8_500_000
    );
    assert_eq!(f.play(Some(0)).pcm, pass.pcm);
}

#[test]
fn seek_beyond_a_gap_keeps_the_new_sample_phase() {
    let mut blocks = block(0, AAC, 0);
    for i in 0..100 {
        blocks.extend(block(50 + (i * 1024 / 48) as i16, AAC, 0));
    }
    let mut f = AudioFile::open(file("A_AAC", &[0x11, 0x88], 0, blocks), 48000);
    let end = 2400 + 100 * 1024;
    assert_eq!(f.play(None).ranges, [0..1024, 2400..end]);
    assert_eq!(f.play(Some(end - 1)).pcm.len(), 1);
    assert!(f.play(Some(end)).pcm.is_empty());
}
