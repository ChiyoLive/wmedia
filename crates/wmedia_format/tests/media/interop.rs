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
#[ignore = "requires ffmpeg with libx264"]
fn rotation_of_a_phone() {
    let (file, _) = generate("upright.mp4", "");
    for (degrees, wanted) in [("90", 270), ("-90", 90), ("180", 180)] {
        let path = file.0.with_extension(format!("{degrees}.mp4"));
        run(Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-display_rotation", degrees, "-i"])
            .arg(&file.0)
            .args(["-c", "copy"])
            .arg(&path));
        let turned = Fixture(path);
        let data: Bytes = fs::read(&turned.0).unwrap().into();
        let info = Source::new(&data).open(&mut MediaReader::new(data.len() as u64));
        assert_eq!(info.tracks[0].rotation, Some(wanted));
    }
}
