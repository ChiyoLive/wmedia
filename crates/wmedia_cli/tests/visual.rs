//! Smoke tests for the local binary. No external codecs or test corpus required.
use std::{
    fs,
    path::PathBuf,
    process::{self, Command, Output},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wmedia-cli-{}-{name}", process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wmedia"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn game_tune_is_recording_only_and_legacy_spelling_matches() {
    let dir = Scratch::new("recording-game");
    for mode in ["zero", "live"] {
        let result = dir.run(&["--recording-game", "--mode", mode, "unused.y4m", "out.264"]);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("--recording-game requires"));
        let result = dir.run(&["--tune", "game", "--mode", mode, "unused.y4m", "out.264"]);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("--tune requires"));
    }
    let help = dir.run(&["--help"]);
    let usage = String::from_utf8_lossy(&help.stdout);
    assert!(usage.contains("--tune") && !usage.contains("--recording-game"));
    let raw: Vec<u8> = (0..64 * 64 * 3 / 2 * 12)
        .map(|i| ((i * 17 + i / 64 + i / 6144) % 251) as u8)
        .collect();
    fs::write(dir.0.join("input.yuv"), raw).unwrap();
    for (flag, out) in [
        ("--recording-game", "game.264"),
        ("--mode=recording", "default.264"),
    ] {
        let result = dir.run(&["--raw", "64x64@60", flag, "input.yuv", out]);
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("12 frames written"));
    }
    let result = dir.run(&[
        "--raw",
        "64x64@60",
        "--tune",
        "game",
        "input.yuv",
        "tuned.264",
    ]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        fs::read(dir.0.join("game.264")).unwrap(),
        fs::read(dir.0.join("tuned.264")).unwrap()
    );
    assert_ne!(
        fs::read(dir.0.join("game.264")).unwrap(),
        fs::read(dir.0.join("default.264")).unwrap()
    );
}

#[test]
fn padded_i420_matches_y4m_and_drains_short_clips() {
    let dir = Scratch::new("short");
    let mut y4m = b"YUV4MPEG2 W66 H64 F30000:1001 Ip C420jpeg\n".to_vec();
    let mut raw = Vec::new();
    for luma in [64, 75, 85] {
        let mut frame = vec![128; 66 * 64 * 3 / 2];
        frame[..66 * 64].fill(luma);
        raw.extend(&frame);
        y4m.extend(b"FRAME\n");
        y4m.extend(frame);
    }
    fs::write(dir.0.join("in.yuv"), raw).unwrap();
    fs::write(dir.0.join("in.y4m"), y4m).unwrap();
    for mode in ["recording", "live", "zero"] {
        let a = format!("{mode}.h264");
        let b = format!("{mode}.264");
        for result in [
            dir.run(&[
                "in.yuv",
                "--raw",
                "66x64@30000/1001",
                "--mode",
                mode,
                "-o",
                &a,
            ]),
            dir.run(&["in.y4m", "--mode", mode, &b]),
        ] {
            let log = String::from_utf8_lossy(&result.stderr);
            assert!(
                result.status.success() && log.contains("3 frames written"),
                "{log}"
            );
        }
        let bytes = fs::read(dir.0.join(a)).unwrap();
        assert!(bytes.starts_with(&[0, 0, 0, 1]));
        assert_eq!(bytes, fs::read(dir.0.join(b)).unwrap());
    }
    let result = dir.run(&["in.y4m", "-o", "test.mp4", "--crf", "25"]);
    assert!(result.status.success(), "{result:?}");
    let mp4 = fs::read(dir.0.join("test.mp4")).unwrap();
    for tag in [b"ftyp", b"avcC", b"mdat", b"moov"] {
        assert!(mp4.windows(4).any(|w| w == tag));
    }
}

#[test]
fn file_read_ahead_matches_stdin_and_propagates_late_read_errors() {
    use std::process::Stdio;

    let dir = Scratch::new("read-ahead");
    let input = dir.0.join("in.yuv");
    let mut raw: Vec<u8> = (0..66 * 64 * 3 / 2 * 48)
        .map(|i| ((i * 5 + i / 89) & 255) as u8)
        .collect();
    fs::write(&input, &raw).unwrap();
    for mode in ["live", "recording"] {
        let file = format!("{mode}-file.264");
        let stdin = format!("{mode}-stdin.264");
        let args = ["--mode", mode, "--raw", "66x64@30", "--slices", "2"];
        let mut command = Command::new(env!("CARGO_BIN_EXE_wmedia"));
        command.current_dir(&dir.0).args(args);
        let piped = command
            .args(["-", &stdin])
            .stdin(Stdio::from(fs::File::open(&input).unwrap()))
            .output()
            .unwrap();
        assert!(piped.status.success(), "{piped:?}");
        let mut options = args.to_vec();
        options.extend(["in.yuv", &file]);
        let regular = dir.run(&options);
        assert!(regular.status.success(), "{regular:?}");
        assert_eq!(
            fs::read(dir.0.join(file)).unwrap(),
            fs::read(dir.0.join(stdin)).unwrap()
        );
    }
    raw.push(1);
    fs::write(input, raw).unwrap();
    let result = dir.run(&["--mode", "live", "--raw", "66x64@30", "in.yuv", "short.mp4"]);
    assert!(!result.status.success());
    assert!(!dir.0.join("short.mp4").exists());
}

#[test]
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn worker_placement_preserves_each_slice_layout() {
    let dir = Scratch::new("affinity");
    let raw: Vec<u8> = (0..64 * 128 * 3 / 2 * 14)
        .map(|i| ((i * 7 + i / 61) & 255) as u8)
        .collect();
    fs::write(dir.0.join("in.yuv"), raw).unwrap();
    for slices in ["4", "8"] {
        let normal = format!("normal-{slices}.264");
        let system = format!("system-{slices}.264");
        let mut args = vec![
            "in.yuv",
            "--raw",
            "64x128@30",
            "--mode",
            "live",
            "--slices",
            slices,
            &normal,
        ];
        let a = dir.run(&args);
        assert!(a.status.success(), "{a:?}");
        args.pop();
        args.extend(["--system-scheduling", &system]);
        let b = dir.run(&args);
        assert!(b.status.success(), "{b:?}");
        assert!(!String::from_utf8_lossy(&b.stderr).contains("slice workers, affinity"));
        assert_eq!(
            fs::read(dir.0.join(normal)).unwrap(),
            fs::read(dir.0.join(system)).unwrap()
        );
    }
}

#[test]
fn raw_video_uses_time_based_idr_spacing() {
    let dir = Scratch::new("keyframes");
    for (fps, short, long) in [("60", 120, 240), ("30000/1001", 59, 119)] {
        let frames = long + 2;
        fs::write(dir.0.join("in.yuv"), vec![128; 64 * 64 * 3 / 2 * frames]).unwrap();
        for (mode, limit) in [("zero", short), ("live", short), ("recording", long)] {
            let output = format!("{mode}-{long}.264");
            let result = dir.run(&[
                "in.yuv",
                "--raw",
                &format!("64x64@{fps}"),
                "--mode",
                mode,
                &output,
            ]);
            let log = String::from_utf8_lossy(&result.stderr);
            assert!(result.status.success(), "{log}");
            assert!(log.contains(&format!("max GOP {limit} frames")), "{log}");
            let stream = fs::read(dir.0.join(output)).unwrap();
            // Only the slice starting at macroblock zero has a leading one bit.
            let pictures: Vec<_> = stream
                .windows(5)
                .filter(|n| n[..3] == [0, 0, 1] && n[4] & 128 != 0)
                .map(|n| n[3] & 31)
                .filter(|&kind| matches!(kind, 1 | 5))
                .collect();
            assert_eq!(pictures.len(), frames);
            for (index, kind) in pictures.into_iter().enumerate() {
                assert_eq!(kind == 5, index % limit == 0, "{mode} {fps} frame {index}");
            }
        }
    }
}

#[test]
fn invalid_options_fail_before_opening_input() {
    let dir = Scratch::new("options");
    for options in [
        &["--mode", "unknown"][..],
        &["--slices", "0"],
        &["--slices", "17"],
        &["--mode", "live", "--crf", "27"],
        &["--bitrate", "4M"],
        &["--mode", "zero", "--bitrate", "0"],
        &["--crf", "52"],
        &["--crf", "22", "--crf", "27"],
        &["--duration", "NaN"],
        &["-o", "second.mp4"],
    ] {
        let mut args = vec!["missing.mov", "out.mp4"];
        args.extend_from_slice(options);
        let result = dir.run(&args);
        assert_eq!(result.status.code(), Some(2), "{args:?} {result:?}");
    }
}

#[test]
fn errors_leave_no_partial_file_and_keep_existing_output() {
    let dir = Scratch::new("errors");
    fs::write(dir.0.join("in.yuv"), vec![128; 64 * 64 * 3 / 2 + 1]).unwrap();
    let out = dir.0.join("out.mp4");
    let args = [
        "in.yuv",
        "--raw",
        "64x64@30",
        "--mode",
        "zero",
        "--bitrate",
        "500k",
        "-o",
        "out.mp4",
    ];
    let result = dir.run(&args);
    assert!(!result.status.success() && !out.exists());
    fs::write(&out, b"keep").unwrap();
    assert!(!dir.run(&args).status.success());
    assert_eq!(fs::read(out).unwrap(), b"keep");
}
