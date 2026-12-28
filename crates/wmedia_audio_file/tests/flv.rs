//! FLV and some MPEG-TS files round the time of each packet to milliseconds.
//! Most packets of AAC do not last whole milliseconds.
mod common;

use common::{AudioFile, seeks_agree};
use std::ops::Range;
use wmedia_core::Bytes;
use wmedia_format::demux::SeekState;

const AAC: &[u8] = &[0xaf, 1, 1, 0x18, 0x20, 7];
const OPUS: &[u8] = b"\x91Opus\xf8\xff\xfe";
const CONFIGS: [(u32, [u8; 4]); 2] = [
    (48000, [0xaf, 0, 0x11, 0x88]),
    (44100, [0xaf, 0, 0x12, 0x08]),
];

fn tag(kind: u8, ms: f64, body: &[u8]) -> Vec<u8> {
    let len = (body.len() as u32).to_be_bytes();
    let [high, a, b, c] = (ms.round() as u32).to_be_bytes();
    let head = [kind, len[1], len[2], len[3], a, b, c, high, 0, 0, 0];
    let size = (body.len() as u32 + 11).to_be_bytes();
    [&head[..], body, &size].concat()
}

const HEAD: &[u8] = b"FLV\x01\x04\0\0\0\x09\0\0\0\0";

/// Sound alone. Each part has a sequence header, the length of a unit in
/// milliseconds and the time of each unit.
fn file(start: &[u8], unit: &[u8], times: &[f64]) -> Bytes {
    let mut out = [HEAD, &tag(8, 0., start)].concat();
    for &ms in times {
        out.extend(tag(8, ms, unit));
    }
    out.into()
}

fn run(start: f64, unit: f64, count: u32) -> impl Iterator<Item = f64> {
    (0..count).map(move |i| start + f64::from(i) * unit)
}

#[test]
fn units_follow_each_other_on_the_sample_clock() {
    for (rate, config) in CONFIGS {
        let unit = 1_024_000. / f64::from(rate);
        // With pictures the sound of a file often starts later.
        for first in [0., 46.] {
            let times: Vec<_> = run(first, unit, 60).collect();
            let start = (first * f64::from(rate) / 1000.).round() as i64;
            let whole: Range<_> = start..start + 60 * 1024;
            let targets = [0, 1015, 1024, 2048, 3072, 24000, 48000].map(|at| start + at);
            let all = seeks_agree(&file(&config, AAC, &times), rate, &targets);
            assert_eq!(all, [whole]);
        }
    }
}

#[test]
fn a_gap_stays_where_it_is() {
    for (rate, config) in CONFIGS {
        let unit = 1_024_000. / f64::from(rate);
        // All phases of a unit in steps of a quarter of a millisecond.
        for phase in 0..96 {
            let gap = 700. + f64::from(phase) / 4.;
            let times: Vec<_> = run(0., unit, 20).chain(run(gap, unit, 40)).collect();
            let data = file(&config, AAC, &times);
            // A scan finds the gap, so a seek behind it is exact.
            let all = seeks_agree(&data, rate, &[1000, 25_000, 40_000, 60_000]);
            assert_eq!(all.len(), 2, "{all:?}");
            assert_eq!(all[0], 0..20 * 1024);
            assert_eq!(all[1].end - all[1].start, 40 * 1024);
            let start = all[1].start as f64 * 1000. / f64::from(rate);
            assert!((start - gap).abs() <= 1.5, "{start} {gap}");
        }
    }
}

#[test]
fn opus_packets_keep_their_length() {
    // The first time is rounded in the other direction than the others.
    let times: Vec<_> = [0.].into_iter().chain(run(21., 20., 80)).collect();
    let start = [&b"\x90Opus"[..], b"OpusHead\x01\x01\0\0\x80\xbb\0\0\0\0\0"].concat();
    let data = file(&start, OPUS, &times);
    assert_eq!(
        seeks_agree(&data, 48000, &[0, 959, 960, 40_001]),
        std::slice::from_ref(&(0..81 * 960))
    );
}

#[test]
fn a_new_sample_rate_has_its_own_grid() {
    let [(_, first), (_, second)] = CONFIGS;
    let mut data = [HEAD, &tag(8, 0., &first)].concat();
    for ms in run(0., 1024. / 48., 45) {
        data.extend(tag(8, ms, AAC));
    }
    data.extend(tag(8, 960., &second));
    for ms in run(960., 1024. / 44.1, 60) {
        data.extend(tag(8, ms, AAC));
    }
    let data = Bytes::from(data);
    let mut file = AudioFile::open(data, 48000);
    let mut starts = Vec::new();
    for scanned in [false, true] {
        assert_eq!(file.reader.info().unwrap().seek, {
            if scanned {
                SeekState::Ready
            } else {
                SeekState::NeedsScan
            }
        });
        let parts = file.packets();
        assert_eq!(parts.len(), 2);
        for (part, (rate, units)) in parts.iter().zip([(48000, 45), (44100, 60)]) {
            assert_eq!(part.0, rate);
            assert_eq!(part.1.end - part.1.start, units * 1024);
        }
        starts.push(parts);
        if !scanned {
            file.reader.scan().unwrap();
            file.open_again();
        }
    }
    assert_eq!(starts[0], starts[1]);
}

/// Real sound, so that a wrong start of the decoder shows as well.
#[test]
#[ignore = "requires ffmpeg with libx264"]
fn sound_after_a_seek_is_the_same() {
    let dir = std::env::temp_dir().join(format!("wmedia_flv_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ffmpeg = |args: &str| {
        let mut command = std::process::Command::new("ffmpeg");
        command.args(["-nostdin", "-y", "-v", "error"]);
        let done = command.args(args.split(' ')).current_dir(&dir).status();
        assert!(done.unwrap().success(), "{args}");
    };
    for rate in [48000, 44100] {
        ffmpeg(&format!(
            "-f lavfi -i color=s=64x64:r=30:d=2 -f lavfi -i anoisesrc=r={rate}:a=0.3:d=2 \
             -c:v libx264 -g 20 -c:a aac source.mp4"
        ));
        ffmpeg("-i source.mp4 -vn -c copy sound.flv");
        ffmpeg("-i source.mp4 -c copy both.flv");
        ffmpeg("-i source.mp4 -c copy source.ts");
        // It keeps the milliseconds of FLV.
        ffmpeg("-i both.flv -c copy rounded.ts");
        // It begins with an empty configuration of AAC.
        ffmpeg("-i source.ts -c copy again.flv");
        let files = [
            "sound.flv",
            "both.flv",
            "source.ts",
            "rounded.ts",
            "again.flv",
        ];
        for name in files {
            let data = Bytes::from(std::fs::read(dir.join(name)).unwrap());
            let all = AudioFile::open(data.clone(), rate).play(None);
            let [whole] = &all.ranges[..] else {
                panic!("{name} at {rate} Hz: {:?}", all.ranges);
            };
            for offset in (0..whole.end - whole.start).step_by(4999) {
                let pass = AudioFile::open(data.clone(), rate).play(Some(whole.start + offset));
                let rest = whole.start + offset..whole.end;
                assert_eq!(pass.ranges, std::slice::from_ref(&rest), "{name}");
                let same = |(a, b): (&f32, &f32)| (a - b).abs() < 1e-6;
                let mut pairs = pass.pcm.iter().zip(&all.pcm[offset as usize..]);
                assert!(pairs.all(same), "{name} at {rate} Hz from {offset}");
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
