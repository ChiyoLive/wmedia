//! Native input must work with no external decoder on the search path.
use std::{
    fs,
    path::PathBuf,
    process::{self, Command, Stdio},
};
use wmedia::{
    core::{
        AnyPacket, AnyStream, Bytes, Encoder, FramePool, Output, PacketTiming, Session, TimeBase,
        Timestamp, Video,
    },
    format::{
        Container, Recording,
        demux::{Event, Mp4Demuxer},
    },
    h264_enc::{EncodingMode, H264Config, H264Encoder, Profile, RateControl},
};

fn run(cmd: &mut Command) {
    let result = cmd.output().unwrap();
    assert!(
        result.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

const FRAMES: usize = 19;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wmedia-cli-{}-{name}", process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wmedia"));
        cmd.current_dir(&self.0)
            .args(["--mode", "zero", "--slices", "1"]);
        cmd
    }

    fn native(&self, args: &[&str]) -> Vec<(TimeBase, PacketTiming, Bytes)> {
        self.read(args, Stdio::null())
    }

    fn piped(&self, input: &str) -> Vec<(TimeBase, PacketTiming, Bytes)> {
        let file = fs::File::open(self.0.join(input)).unwrap();
        self.read(&["-"], file.into())
    }

    fn read(&self, args: &[&str], stdin: Stdio) -> Vec<(TimeBase, PacketTiming, Bytes)> {
        run(self
            .cli()
            .stdin(stdin)
            .env("PATH", &self.0)
            .args(args)
            .arg("out.mp4"));
        let path = self.0.join("out.mp4");
        let data = Bytes::from(fs::read(&path).unwrap());
        fs::remove_file(path).unwrap();
        let mut video = Vec::new();
        Mp4Demuxer::read(&data, |event| match event {
            Event::Track(t) => assert!(matches!(t.stream, AnyStream::Video(_))),
            Event::Packet(s) => {
                let AnyPacket::Video(p) = s.packet else {
                    panic!("unexpected audio")
                };
                video.push((p.stream.time_base, p.timing, p.data));
            }
            other => panic!("unexpected event {other:?}"),
        })
        .unwrap();
        video
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Feed one encoder to all four files. Keep its reconstructed pixels in
// presentation order so a direct I420 transcode can serve as the reference.
fn recordings(dir: &Scratch) {
    let size = Video::new(48, 48).unwrap();
    let interval = TimeBase::new(1001, 30000).unwrap();
    let config = H264Config {
        mode: EncodingMode::Recording,
        profile: Profile::High,
        b_frames: 3,
        b_pyramid: true,
        ..H264Config::basic(RateControl::Cqp(25))
    };
    let mut encoder = H264Encoder::new(config, size, interval, interval).unwrap();
    let mut pool = FramePool::new(size, FRAMES).unwrap();
    for ticks in 0..FRAMES {
        let mut frame = pool.try_acquire().unwrap();
        frame.plane_mut(0).unwrap().0.fill(20 + 10 * ticks as u8);
        for plane in [1, 2] {
            frame.plane_mut(plane).unwrap().0.fill(128);
        }
        let mut frame = frame.freeze();
        frame.pts = Some(Timestamp {
            ticks: ticks as i64,
            time_base: interval,
        });
        encoder.send(frame).unwrap();
    }
    encoder.finish().unwrap();
    let mut frames = vec![Vec::new(); FRAMES];
    let mut packets = Vec::new();
    let mut annex_b = Vec::new();
    while let Output::Ready(p) = encoder.receive().unwrap() {
        let frame = &mut frames[p.timing.pts.unwrap() as usize];
        for (plane, width) in encoder.reconstruction().unwrap().iter().zip([48, 24, 24]) {
            for row in plane.data.chunks(plane.stride).take(width) {
                frame.extend_from_slice(&row[..width]);
            }
        }
        annex_b.extend_from_slice(&p.data);
        packets.push(p);
    }
    assert_eq!(packets.len(), FRAMES);
    assert!(
        !packets.iter().map(|p| p.timing.pts).is_sorted(),
        "expected B pictures"
    );
    fs::write(dir.0.join("source.h264"), annex_b).unwrap();
    fs::write(dir.0.join("all.yuv"), frames.concat()).unwrap();
    fs::write(dir.0.join("cut.yuv"), frames[3..6].concat()).unwrap();
    // Insert a ten-frame pause after the first picture, keeping the
    // composition offsets and the compressed payloads unchanged.
    let mut paused = Recording::new(Container::Flv);
    let mut data = Vec::new();
    for (index, mut packet) in packets.iter().cloned().enumerate() {
        if index != 0 {
            packet.timing.pts = packet.timing.pts.map(|t| t + 10);
            packet.timing.dts = packet.timing.dts.map(|t| t + 10);
        }
        data.extend_from_slice(&paused.video(&packet).unwrap());
    }
    data.extend_from_slice(&paused.finish().unwrap().data);
    fs::write(dir.0.join("pause.flv"), data).unwrap();
    fs::write(dir.0.join("hold.yuv"), frames[0].repeat(3)).unwrap();
    for (kind, name) in [
        (Container::Mp4, "flat.mp4"),
        (Container::FragmentedMp4, "fragmented.mp4"),
        (Container::Flv, "video.flv"),
    ] {
        let mut mux = Recording::new(kind);
        let mut data = Vec::new();
        for p in &packets {
            data.extend_from_slice(&mux.video(p).unwrap());
        }
        data.extend_from_slice(&mux.finish().unwrap().data);
        fs::write(dir.0.join(name), data).unwrap();
    }
}

#[test]
fn drain_and_trim_reordered_video_without_ffmpeg() {
    let dir = Scratch::new("containers");
    recordings(&dir);
    let all = dir.native(&["all.yuv", "--raw", "48x48@30000/1001"]);
    let cut = dir.native(&["cut.yuv", "--raw", "48x48@30000/1001"]);
    assert_eq!((all.len(), cut.len()), (FRAMES, 3));
    for input in ["flat.mp4", "fragmented.mp4", "video.flv", "source.h264"] {
        assert!(dir.native(&[input]) == all, "{input}: full transcode");
        let args = [
            input,
            "--input-backend",
            "wmedia",
            "--start",
            "0.09",
            "--duration",
            "0.1",
        ];
        assert!(dir.native(&args) == cut, "{input}: frames 3 through 5");
    }

    fs::copy(dir.0.join("flat.mp4"), dir.0.join("renamed.bin")).unwrap();
    assert!(dir.native(&["renamed.bin"]) == all);
    assert!(dir.piped("video.flv") == all);
    assert!(dir.piped("source.h264") == all);
    let mut y4m = b"YUV4MPEG2 W48 H48 F30000:1001 Ip C420jpeg\n".to_vec();
    for frame in fs::read(dir.0.join("all.yuv"))
        .unwrap()
        .as_chunks::<{ 48 * 48 * 3 / 2 }>()
        .0
    {
        y4m.extend_from_slice(b"FRAME\n");
        y4m.extend_from_slice(frame);
    }
    fs::write(dir.0.join("renamed-y4m.bin"), y4m).unwrap();
    assert!(dir.piped("renamed-y4m.bin") == all);
    assert!(dir.native(&["renamed-y4m.bin"]) == all);
    let refused = dir
        .cli()
        .stdin(fs::File::open(dir.0.join("flat.mp4")).unwrap())
        .args(["-", "out.mp4"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("seekable file"));
    assert!(!dir.0.join("out.mp4").exists());

    let out = dir.0.join("out.mp4");
    // A truncated trailing box is seen after the initial packet probe.
    let mut broken = fs::read(dir.0.join("flat.mp4")).unwrap();
    broken.extend_from_slice(b"\0\0\0\x18");
    fs::write(dir.0.join("bad.mp4"), broken).unwrap();
    for (input, backend) in [("flat.mp4", "ffmpeg"), ("bad.mp4", "wmedia")] {
        let failed = dir
            .cli()
            .env("PATH", &dir.0)
            .args([input, "out.mp4", "--input-backend", backend])
            .output()
            .unwrap();
        assert_eq!(failed.status.code(), Some(1), "{failed:?}");
        assert!(!out.exists());
    }
    fs::write(&out, b"keep").unwrap();
    let conflict = dir.cli().args(["flat.mp4", "out.mp4"]).output().unwrap();
    assert!(!conflict.status.success());
    assert_eq!(fs::read(out).unwrap(), b"keep");
}

#[test]
fn a_clip_inside_a_capture_gap_holds_the_last_visible_picture() {
    let dir = Scratch::new("capture-gap");
    recordings(&dir);
    let reference = dir.native(&["hold.yuv", "--raw", "48x48@30000/1001"]);
    let inside = dir.native(&["pause.flv", "--start", "0.1", "--duration", "0.1"]);
    let prefix = dir.native(&["pause.flv", "--duration", "0.1"]);
    assert_eq!(reference.len(), 3);
    assert!(inside == reference && prefix == reference);
}

#[test]
fn malformed_flv_stops_without_external_fallback() {
    let dir = Scratch::new("damaged-flv");
    fs::write(
        dir.0.join("input.flv"),
        b"FLV\x01\x01\0\0\0\x09\0\0\0\0\x09\0",
    )
    .unwrap();
    let result = dir
        .cli()
        .env("PATH", &dir.0)
        .args(["input.flv", "out.mp4"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    let message = String::from_utf8_lossy(&result.stderr);
    assert!(message.contains("truncated container input"), "{message}");
    assert!(!message.contains("ffmpeg"), "{message}");
    assert!(!dir.0.join("out.mp4").exists());
}

#[test]
#[ignore = "requires ffmpeg with libx264 and AAC"]
fn external_containers_and_explicit_backend_selection() {
    let dir = Scratch::new("external");
    let ffmpeg = |args: &str| {
        run(Command::new("ffmpeg")
            .current_dir(&dir.0)
            .args(["-nostdin", "-v", "error"])
            .args(args.split_ascii_whitespace()));
    };
    ffmpeg(
        "-f lavfi -i testsrc2=size=64x48:rate=25:duration=0.36
        -f lavfi -i sine=sample_rate=48000:duration=0.36
        -c:v libx264 -threads:v 1 -bf 2 -c:a aac clip.mov",
    );
    let reference = dir.native(&["clip.mov"]);
    assert_eq!(reference.len(), 9);
    for name in ["clip.mkv", "clip.ts"] {
        ffmpeg(&format!("-i clip.mov -c copy {name}"));
        assert!(dir.native(&[name]) == reference, "{name}");
        assert!(dir.piped(name) == reference, "stdin {name}");
    }
    // Exercise an unsupported container and an unsupported codec in a
    // supported container. Forced native mode must fail even with FFmpeg.
    for input in ["clip.avi", "mpeg4.mp4"] {
        ffmpeg(&format!("-i clip.mov -an -c:v mpeg4 -threads:v 1 {input}"));
        let refused = dir
            .cli()
            .args([input, "out.mp4", "--input-backend", "wmedia"])
            .output()
            .unwrap();
        assert_eq!(refused.status.code(), Some(1));
        assert!(!dir.0.join("out.mp4").exists());
        let auto = format!("{input}.auto.264");
        let external = format!("{input}.ffmpeg.264");
        run(dir.cli().args([input, &auto]));
        run(dir
            .cli()
            .args([input, &external, "--input-backend", "ffmpeg"]));
        let expected = fs::read(dir.0.join(external)).unwrap();
        assert!(!expected.is_empty() && expected == fs::read(dir.0.join(auto)).unwrap());
    }
}
