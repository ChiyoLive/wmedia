//! Files from FFmpeg, whose reader also tells what to expect.
use super::*;
use std::{fs, path::PathBuf, process::Command};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn run(command: &mut Command) -> String {
    let out = command.output().unwrap();
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{command:?}\n{errors}");
    String::from_utf8(out.stdout).unwrap()
}

/// Eight seconds with B pictures, a keyframe each second and two languages.
fn generate(name: &str, options: &str) -> (Fixture, Bytes) {
    let path = std::env::temp_dir().join(format!("wmedia_media_{}_{name}", std::process::id()));
    run(Command::new("ffmpeg")
        .args(["-y", "-nostdin", "-v", "error"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=96x64:rate=25:duration=8",
        ])
        .args(["-f", "lavfi", "-i"])
        .arg("sine=frequency=440:sample_rate=48000:duration=8")
        .args("-map 0:v -map 1:a -c:v libx264 -bf 2 -g 25 -c:a aac".split(' '))
        .args(options.split_ascii_whitespace())
        .arg(&path));
    let data = fs::read(&path).unwrap().into();
    (Fixture(path), data)
}

/// Start and duration of the file in seconds.
fn probe(file: &Fixture) -> (f64, f64) {
    let text = run(Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=start_time,duration"])
        .args(["-of", "csv=p=0"])
        .arg(&file.0));
    let mut fields = text.trim().split(',').map(|f| f.parse().unwrap());
    (fields.next().unwrap(), fields.next().unwrap())
}

fn compare(name: &str, options: &str, preroll: i64, slack: f64) -> MediaInfo {
    let (file, data) = generate(name, options);
    println!("{name}");
    let (info, all) = check(&data, MediaReader::new, preroll);
    let (start, duration) = probe(&file);
    let start = if info.format == Format::Matroska {
        // FFprobe can include decoder preroll in format.start_time.
        let first = all.values().map(|track| track[0].pts).min().unwrap() as f64 / 1e9;
        if start < 0.0 {
            assert!(
                (first - start).abs() <= slack,
                "{name}: packet {first}, {start}"
            );
        }
        start.max(0.0)
    } else {
        start
    };
    let ours = info.start.unwrap().ticks as f64 / 1e9;
    assert!(
        (ours - start).abs() <= slack,
        "{name}: start {ours}, {start}"
    );
    let ours = info.duration.unwrap().duration().as_secs_f64();
    assert!(
        (ours - duration).abs() <= slack,
        "{name}: {ours}, {duration}"
    );
    assert_eq!(all.values().next().unwrap().len(), 200);
    info
}

#[test]
#[ignore = "requires ffmpeg with libx264 and ffprobe"]
fn mp4() {
    let tags = "-metadata:s:a:0 language=jpn -metadata:s:a:0 handler_name=配音";
    for (name, options, format) in [
        ("tail.mp4", "", Format::Mp4),
        ("fast.mp4", "-movflags +faststart", Format::Mp4),
        ("no-edits.mp4", "-use_editlist 0", Format::Mp4),
        ("clip.mov", "", Format::Mp4),
        (
            "empty.mp4",
            "-movflags +frag_keyframe+empty_moov",
            Format::FragmentedMp4,
        ),
        (
            "mixed.mp4",
            "-movflags +frag_keyframe",
            Format::FragmentedMp4,
        ),
        (
            "delay.mp4",
            "-movflags +frag_keyframe+delay_moov+default_base_moof",
            Format::FragmentedMp4,
        ),
        (
            "dash.mp4",
            "-movflags +frag_keyframe+global_sidx+default_base_moof",
            Format::FragmentedMp4,
        ),
        (
            "bare.mp4",
            "-movflags +frag_keyframe+empty_moov+skip_trailer",
            Format::FragmentedMp4,
        ),
        (
            "pieces.mp4",
            "-movflags +empty_moov+default_base_moof -frag_duration 300000",
            Format::FragmentedMp4,
        ),
    ] {
        // FFmpeg counts the start of the pictures twice in a file with sidx.
        let slack = if name == "dash.mp4" { 0.081 } else { 0.045 };
        let info = compare(name, &format!("{tags} {options}"), AAC, slack);
        assert_eq!(info.format, format, "{name}");
        assert_eq!(info.tracks[1].language.as_deref(), Some("jpn"), "{name}");
        if name != "clip.mov" {
            assert_eq!(info.tracks[1].name.as_deref(), Some("配音"), "{name}");
        }
        assert_eq!(info.tracks[0].frame_rate, Some((25, 1)), "{name}");
    }
}

#[test]
#[ignore = "requires ffmpeg with libx264 and ffprobe"]
fn flv() {
    for (name, options, seek) in [
        ("plain.flv", "", SeekState::NeedsScan),
        (
            "table.flv",
            "-flvflags add_keyframe_index",
            SeekState::Ready,
        ),
    ] {
        let (_, data) = generate(name, options);
        let info = Source::new(&data).open(&mut MediaReader::new(data.len() as u64));
        assert_eq!(info.seek, seek, "{name}");
        // FFmpeg counts the duration from zero and not from the start.
        let info = compare(name, options, AAC, 0.062);
        assert_eq!(info.format, Format::Flv);
        assert_eq!(info.tracks[0].frame_rate, Some((25, 1)), "{name}");
    }
}

#[test]
#[ignore = "requires ffmpeg with libx264 and ffprobe"]
fn mpeg_ts() {
    for (name, options) in [
        ("plain.ts", ""),
        ("blu-ray.m2ts", "-mpegts_m2ts_mode 1"),
        ("late.ts", "-muxdelay 0 -output_ts_offset 95440"),
        (
            "large.ts",
            "-b:v 20M -minrate 20M -maxrate 20M -bufsize 40M -g 100 -x264opts nal-hrd=cbr",
        ),
    ] {
        let options = format!("{options} -metadata:s:a:0 language=jpn");
        // Its clock overflows, which FFmpeg shows in another way.
        if name == "late.ts" {
            let (_, data) = generate(name, &options);
            let (info, _) = check(&data, MediaReader::new, AAC);
            let length = info.duration.unwrap().duration().as_secs_f64();
            assert!((8.0..8.1).contains(&length), "{length}");
            continue;
        }
        let info = compare(name, &options, AAC, 0.045);
        assert_eq!(info.format, Format::MpegTs);
        assert_eq!(info.seek, SeekState::Ready);
        assert_eq!(info.duration.unwrap().precision, Precision::Estimated);
        assert_eq!(info.tracks[1].language.as_deref(), Some("jpn"), "{name}");
    }
}

#[test]
#[ignore = "requires ffmpeg with libx264, libvpx and libopus, and ffprobe"]
fn matroska() {
    let tags = "-metadata:s:a:0 language=jpn -metadata:s:a:0 title=配音 -disposition:v:0 default -disposition:a:0 0";
    let opus = 201_000_000;
    let vp9 = "-c:v libvpx-vp9 -deadline realtime -cpu-used 8 -c:a libopus";
    for (name, options, preroll, seek) in [
        ("tail.mkv", "", AAC, SeekState::Ready),
        ("front.mkv", "-cues_to_front 1", AAC, SeekState::Ready),
        (
            "space.mkv",
            "-reserve_index_space 5000",
            AAC,
            SeekState::Ready,
        ),
        ("live.mkv", "-live 1", AAC, SeekState::NeedsScan),
        (
            "small.mkv",
            "-cluster_time_limit 100",
            AAC,
            SeekState::Ready,
        ),
        ("vp9.webm", vp9, opus, SeekState::Ready),
    ] {
        let options = format!("{tags} {options}");
        let (_, data) = generate(name, &options);
        let info = Source::new(&data).open(&mut MediaReader::new(data.len() as u64));
        assert_eq!(info.seek, seek, "{name}");
        let wanted = match seek {
            SeekState::Ready => Some(Precision::Declared),
            _ => None,
        };
        assert_eq!(info.duration.map(|d| d.precision), wanted, "{name}");
        if name == "live.mkv" {
            // FFmpeg does not tell the duration of such a file either.
            let (info, _) = check(&data, MediaReader::new, preroll);
            let end = info.duration.unwrap().duration().as_secs_f64();
            assert!((8.0..8.1).contains(&end), "{end}");
            continue;
        }
        let info = compare(name, &options, preroll, 0.002);
        assert_eq!(info.format, Format::Matroska);
        let track = &info.tracks[1];
        assert_eq!(track.language.as_deref(), Some("jpn"), "{name}");
        assert_eq!(track.name.as_deref(), Some("配音"), "{name}");
        assert_eq!((track.enabled, track.default), (Some(true), Some(false)));
        assert_eq!(info.tracks[0].default, Some(true));
        assert_eq!(info.tracks[0].frame_rate, Some((25, 1)), "{name}");
    }
}

#[test]
#[ignore = "requires ffmpeg with libx264"]
fn rotation_of_a_phone() {
    let (file, _) = generate("upright.mp4", "");
    let all = [("90", 270), ("-90", 90), ("180", 180)];
    let all = all.map(|(degrees, wanted)| ["mp4", "mkv"].map(|kind| (kind, degrees, wanted)));
    for (kind, degrees, wanted) in all.into_iter().flatten() {
        let path = file.0.with_extension(format!("{degrees}.{kind}"));
        run(Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-display_rotation", degrees, "-i"])
            .arg(&file.0)
            .args(["-c", "copy"])
            .arg(&path));
        let turned = Fixture(path);
        let data: Bytes = fs::read(&turned.0).unwrap().into();
        let info = Source::new(&data).open(&mut MediaReader::new(data.len() as u64));
        assert_eq!(info.tracks[0].rotation, Some(wanted), "{kind}");
    }
}
