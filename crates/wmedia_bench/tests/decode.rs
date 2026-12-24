//! The decoder commands on a stream of the workspace encoder.
use std::{
    fs,
    path::Path,
    process::{Command, Output as Done},
};
use wmedia_core::{Encoder, FramePool, Output, Session, TimeBase, Video};
use wmedia_h264_enc::{H264Config, H264Encoder, RateControl};

const FRAMES: u8 = 6;

fn run(dir: &Path, args: &[&str]) -> Done {
    Command::new(env!("CARGO_BIN_EXE_wmedia_bench"))
        .current_dir(dir)
        .args(["dec", "h264"])
        .args(args)
        .output()
        .unwrap()
}

fn encode(dir: &Path) {
    let size = Video::new(64, 48).unwrap();
    let time = TimeBase::new(1, 30).unwrap();
    let config = H264Config::basic(RateControl::Cqp(28));
    let mut encoder = H264Encoder::new(config, size, time, time).unwrap();
    let mut pool = FramePool::new(size, 2).unwrap();
    let (mut stream, mut pictures) = (Vec::new(), Vec::new());
    for n in 0..FRAMES {
        let mut frame = pool.try_acquire().unwrap();
        for i in 0..3 {
            let (data, stride) = frame.plane_mut(i).unwrap();
            for (y, row) in data.chunks_mut(stride).enumerate() {
                for (x, v) in row.iter_mut().enumerate() {
                    *v = 60 + ((x + usize::from(n)) * 5 % 90) as u8 + (y % 40) as u8;
                }
            }
        }
        encoder.send(frame.freeze()).unwrap();
        let Output::Ready(packet) = encoder.receive().unwrap() else {
            panic!("no delay expected");
        };
        stream.extend_from_slice(&packet.data);
        let planes = encoder.reconstruction().unwrap();
        for (plane, [w, h]) in planes.iter().zip([[64, 48], [32, 24], [32, 24]]) {
            for row in plane.data.chunks(plane.stride).take(h) {
                pictures.extend_from_slice(&row[..w]);
            }
        }
    }
    encoder.finish().unwrap();
    fs::write(dir.join("a.264"), stream).unwrap();
    fs::write(dir.join("a.yuv"), &pictures).unwrap();
    fs::write(dir.join("short.yuv"), &pictures[..pictures.len() / 2]).unwrap();
    let second = 64 * 48 * 3 / 2;
    pictures[second + 64 * 2 + 5] ^= 1;
    fs::write(dir.join("b.yuv"), pictures).unwrap();
}

#[test]
fn commands_report_what_they_find() {
    let dir = std::env::temp_dir().join(format!("wmedia-decode-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    encode(&dir);

    let done = run(&dir, &["run", "a.264", "--output", "-"]);
    let text = String::from_utf8(done.stderr).unwrap();
    assert!(done.status.success(), "{text}");
    assert_eq!(done.stdout, fs::read(dir.join("a.yuv")).unwrap());
    for line in ["frames=6", "size=64x48", "damaged=0", "delay_packets=0"] {
        assert!(text.lines().any(|l| l == line), "{line}\n{text}");
    }

    assert!(run(&dir, &["compare", "a.264", "a.yuv"]).status.success());
    for (pictures, problem) in [
        ("b.yuv", "picture 1: plane 0 sample 5,2 is"),
        ("short.yuv", "more than 3 pictures"),
    ] {
        let done = run(&dir, &["compare", "a.264", pictures]);
        let text = String::from_utf8(done.stderr).unwrap();
        assert!(!done.status.success() && text.contains(problem), "{text}");
    }
    for seed in ["1", "2", "3", "4"] {
        assert!(run(&dir, &["damage", "a.264", seed]).status.success());
    }
    assert!(!run(&dir, &["run", "missing.264"]).status.success());
    assert!(!run(&dir, &["play", "a.264"]).status.success());
    fs::remove_dir_all(&dir).unwrap();
}
