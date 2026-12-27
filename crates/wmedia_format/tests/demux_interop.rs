//! Compare the native demuxers with an independent reader. Only these
//! opt-in tests use files or external tools. All inputs are synthetic.
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    process::Command,
    sync::{Arc, LazyLock},
};
use wmedia_core::{AnyPacket, AnyStream, Bytes, PacketTiming, TimeBase, Video};
use wmedia_format::demux::{Event, FlvDemuxer, MatroskaDemuxer, Mp4Demuxer, MpegTsDemuxer, Step};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn run(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

// A reduced FFmpeg build can still exercise all four containers with
// H.264 and AAC. Skip only optional encoders missing from this build.
fn has_encoder(name: &str) -> bool {
    static ENCODERS: LazyLock<String> =
        LazyLock::new(|| run(Command::new("ffmpeg").args(["-v", "error", "-encoders"])));
    let found = ENCODERS
        .lines()
        .any(|line| line.split_ascii_whitespace().nth(1) == Some(name));
    if !found {
        eprintln!("Skipping fixtures that require FFmpeg encoder {name}");
    }
    found
}

fn generate(name: &str, codec: &str, options: &[&str]) -> Option<Fixture> {
    let path = std::env::temp_dir().join(format!("wmedia_demux_{}_{name}", std::process::id()));
    let encoder = match codec {
        "h264" => "-c:v libx264 -bf 2 -sc_threshold 0 -x264-params b-adapt=0 -c:a aac",
        "h265" => {
            "-c:v libx265 -bf 2 -x265-params log-level=error:pools=none:frame-threads=1 -c:a aac"
        }
        "av1" => "-c:v libaom-av1 -cpu-used 8 -lag-in-frames 0 -crf 36 -b:v 0 -c:a aac",
        "vp8" => "-c:v libvpx -auto-alt-ref 0 -c:a libopus",
        "vp9" => "-c:v libvpx-vp9 -auto-alt-ref 0 -c:a libopus",
        _ => unreachable!(),
    };
    let result = Command::new("ffmpeg")
        .args(["-n", "-nostdin", "-v", "error", "-filter_threads", "1"])
        .args(["-f", "lavfi", "-i"])
        .arg("testsrc2=size=96x64:rate=25:duration=0.64")
        .args(["-f", "lavfi", "-i"])
        .arg("sine=frequency=440:sample_rate=48000:duration=0.64")
        .args(["-threads:v", "1", "-g", "8"])
        .args(encoder.split_ascii_whitespace())
        .args(options)
        .arg(&path)
        .output()
        .unwrap();
    let fixture = Fixture(path);
    if !result.status.success() {
        let error = String::from_utf8_lossy(&result.stderr);
        // Older builds may have these encoders but only the legacy FLV muxer.
        if name.ends_with(".flv")
            && codec != "h264"
            && (error.contains("not compatible with flv")
                || error.contains("not currently supported in container"))
        {
            eprintln!("Skipping {name}, FFmpeg lacks enhanced FLV support");
            return None;
        }
        panic!("failed to generate {name}: {error}");
    }
    Some(fixture)
}

#[derive(PartialEq)]
struct Packet {
    video: bool,
    id: u32,
    base: TimeBase,
    timing: PacketTiming,
    key: bool,
    data: Bytes,
    alpha: Option<Bytes>,
    // Samples to drop from the end of the decoded packet.
    padding: i64,
}

fn movie_ranges(data: &Bytes, mut emit: impl FnMut(Event)) {
    let size = data.len() as u64;
    let mut demux = Mp4Demuxer::new(size);
    let (mut offset, mut window) = (0, Bytes::new());
    for _ in 0..1000 {
        match demux.poll(offset, &window).unwrap() {
            Step::Read(range) => {
                assert!(range.start < range.end && range.end <= size, "{range:?}");
                offset = range.start;
                window = data.slice(range.start as usize..range.end as usize);
            }
            Step::Event(event) => emit(event),
            Step::End => return,
        }
    }
    panic!("demuxer did not finish in 1000 steps");
}

fn is_transport(name: &str) -> bool {
    name.ends_with(".ts") || name.ends_with(".m2ts")
}

fn demux(data: &Bytes, name: &str, codec: &str, split: bool) -> Vec<Packet> {
    let mut packets = Vec::new();
    let mut tracks = HashMap::new();
    let mut emit = |event| match event {
        Event::Track(track) => {
            match &track.stream {
                AnyStream::Video(stream) => {
                    assert_eq!(stream.media, Video::new(96, 64).unwrap());
                    assert_eq!(stream.codec.codec.0, codec);
                    assert_eq!(track.alpha, name.starts_with("alpha"));
                    if codec == "av1" {
                        assert_eq!(stream.codec.framing, wmedia_av1::UNITS);
                        let config =
                            wmedia_av1::Av1Record::read(stream.codec.init_data.clone()).unwrap();
                        assert_eq!(config.size, stream.media);
                    }
                    if matches!(codec, "h264" | "h265") {
                        let framing = if is_transport(name) {
                            "annex-b"
                        } else {
                            "length-prefixed"
                        };
                        assert_eq!(stream.codec.framing.0, format!("{codec}/{framing}"));
                        assert!(!stream.codec.init_data.is_empty());
                    }
                }
                AnyStream::Audio(stream) => {
                    assert_eq!(stream.media.sample_rate.get(), 48_000);
                    assert_eq!(stream.media.channels.get(), 1);
                    let framing = if name.ends_with(".webm") || codec == "vp9" {
                        "opus/packet"
                    } else {
                        "aac/raw"
                    };
                    assert_eq!(stream.codec.framing.0, framing);
                }
            }
            tracks.insert(track.id, track);
        }
        Event::Packet(sample) => {
            let track = &tracks[&sample.track];
            let (video, base, timing, flags, data) = match (sample.packet, &track.stream) {
                (AnyPacket::Video(p), AnyStream::Video(stream)) => {
                    assert!(Arc::ptr_eq(&p.stream, stream));
                    (true, stream.time_base, p.timing, p.flags, p.data)
                }
                (AnyPacket::Audio(p), AnyStream::Audio(stream)) => {
                    assert!(Arc::ptr_eq(&p.stream, stream));
                    (false, stream.time_base, p.timing, p.flags, p.data)
                }
                _ => panic!("packet kind changed"),
            };
            assert_eq!(sample.alpha.is_some(), track.alpha);
            if let Some(alpha) = &sample.alpha {
                assert!(!alpha.is_empty());
            }
            // Matroska tells it for the packet, MP4 with the end of the track.
            let padding = match &track.presentation {
                Some(range) => {
                    assert_eq!(sample.discard_padding_ns, 0);
                    let duration = timing.duration.unwrap() as i64;
                    (timing.pts.unwrap() + duration - range.end).max(0)
                }
                None => sample.discard_padding_ns * 48_000 / 1_000_000_000,
            };
            packets.push(Packet {
                video,
                id: sample.track,
                base,
                timing,
                key: flags.random_access,
                data,
                alpha: sample.alpha,
                padding,
            });
        }
        other => panic!("{name}: unexpected event {other:?}"),
    };
    let chunk = if split { 1 } else { data.len() };
    if is_transport(name) {
        let mut reader = MpegTsDemuxer::new();
        if name.ends_with(".m2ts") {
            // FFmpeg writes ADTS AAC as private PES in its Blu-ray layout.
            reader = reader.with_private_stream_type(0x1100, 0x0f);
        }
        for bytes in data.chunks(chunk) {
            reader.push(bytes, &mut emit).unwrap();
        }
        reader.finish(&mut emit).unwrap();
    } else if name.ends_with(".flv") {
        let mut reader = FlvDemuxer::new();
        for start in (0..data.len()).step_by(chunk) {
            let bytes = data.slice(start..(start + chunk).min(data.len()));
            reader.push(bytes, &mut emit).unwrap();
        }
        reader.finish(&mut emit).unwrap();
    } else if name.ends_with(".webm") || name.ends_with(".mkv") {
        let mut reader = MatroskaDemuxer::new();
        for start in (0..data.len()).step_by(chunk) {
            let bytes = data.slice(start..(start + chunk).min(data.len()));
            reader.push(bytes, &mut emit).unwrap();
        }
        reader.finish(&mut emit).unwrap();
    } else if split {
        movie_ranges(data, &mut emit);
    } else {
        Mp4Demuxer::read(data, &mut emit).unwrap();
    }
    assert_eq!(tracks.len(), 2, "{name}");
    packets
}

// FFprobe prints 16 bytes per row followed by an ASCII preview.
fn payload(packet: &str) -> Vec<u8> {
    packet
        .lines()
        .filter(|line| line.as_bytes().get(8) == Some(&b':'))
        .flat_map(|line| line[10..49].split_ascii_whitespace())
        .flat_map(|word| word.as_bytes().as_chunks::<2>().0)
        .map(|hex| u8::from_str_radix(std::str::from_utf8(hex).unwrap(), 16).unwrap())
        .collect()
}

fn check(name: &str, codec: &str, options: &[&str]) {
    let Some(file) = generate(name, codec, options) else {
        return;
    };
    let data = Bytes::from(fs::read(&file.0).unwrap());
    let packets = demux(&data, name, codec, false);
    assert!(
        packets == demux(&data, name, codec, true),
        "{name}: split input changed output"
    );

    let probe = run(Command::new("ffprobe")
        .args(["-v", "error", "-show_data", "-show_entries"])
        .arg("packet=codec_type,pts_time,dts_time,duration_time,flags,size,data:packet_side_data=discard_padding")
        .arg(&file.0));
    let mut video = packets.iter().filter(|p| p.video);
    let mut audio = packets.iter().filter(|p| !p.video).peekable();
    assert_eq!(video.clone().count(), 16);
    assert!(audio.clone().count() >= 30);
    if codec == "h264" {
        assert!(
            !video.clone().map(|p| p.timing.pts).is_sorted(),
            "missing B frames"
        );
    }

    let matroska = name.ends_with(".mkv") || name.ends_with(".webm");
    let ts = is_transport(name);
    let mut frame = 0;
    for (index, packet) in probe.split("[PACKET]").skip(1).enumerate() {
        let field = |key: &str| packet.lines().find_map(|line| line.strip_prefix(key));
        // Enhanced FLV can announce audio before the video configuration.
        let p = match field("codec_type=").unwrap() {
            "video" => video.next(),
            "audio" => audio.next(),
            _ => panic!("unexpected stream"),
        }
        .unwrap_or_else(|| panic!("{name}: missing packet {index}"));
        let bytes = payload(packet);
        assert_eq!(
            bytes.len(),
            field("size=").unwrap().parse::<usize>().unwrap()
        );
        // Wmedia exposes raw AAC. FFprobe retains the ADTS headers in TS.
        let start = if ts && !p.video { 7 } else { 0 };
        assert!(
            p.data == bytes[start..],
            "{name}: payload of packet {index}"
        );
        assert_eq!(
            p.key,
            field("flags=").unwrap().starts_with('K'),
            "{name}: packet {index}"
        );

        let (num, den) = p.base.ratio();
        let seconds = |ticks: i64| ticks as f64 * f64::from(num) / f64::from(den);
        // FFprobe rounds Matroska CodecDelay to whole milliseconds.
        let tolerance = if matroska && !p.video {
            0.000501
        } else {
            0.000001
        };
        let compare = |key, actual: f64| {
            let expected = field(key).unwrap().parse::<f64>().unwrap();
            assert!(
                (actual - expected).abs() <= tolerance,
                "{name}: packet {index} {key}{actual}, expected {expected}"
            );
        };
        compare("pts_time=", seconds(p.timing.pts.unwrap()));
        if matroska && p.video {
            assert_eq!(p.timing.dts, None);
        } else if name == "signed.mp4" && p.video {
            // Negative composition offsets are legal. FFprobe shifts DTS to
            // keep it below PTS. The demuxer returns the actual stts clock.
            assert_eq!(seconds(p.timing.dts.unwrap()), f64::from(frame) / 25.0);
        } else {
            compare("dts_time=", seconds(p.timing.dts.unwrap()));
        }
        if name.ends_with(".flv") {
            // FLV tags carry a millisecond timestamp but no duration.
            assert_eq!(p.base, TimeBase::new(1, 1000).unwrap());
            assert_eq!(p.timing.duration, None);
        } else if name.ends_with(".mkv") && !p.video {
            // FFprobe may report N/A for the first Matroska AAC packet.
            // AAC-LC contributes 1024 samples, even when the container
            // stores timestamps at millisecond resolution.
            let duration = seconds(p.timing.duration.unwrap() as i64);
            assert!((duration - 1024.0 / 48_000.0).abs() < 1e-9);
        } else if !matroska
            && !ts
            && !p.video
            && let Some(next) = audio.peek()
        {
            // A fragment can stretch its first AAC sample to align tracks.
            // Measure its duration from consecutive decode timestamps.
            let ticks = next.timing.dts.unwrap() - p.timing.dts.unwrap();
            assert_eq!(p.timing.duration, Some(ticks.try_into().unwrap()));
        } else if !ts || !p.video {
            compare("duration_time=", seconds(p.timing.duration.unwrap() as i64));
        }
        if let Some(padding) = field("discard_padding=") {
            assert_eq!(p.padding, padding.parse::<i64>().unwrap(), "{name}");
        }
        frame += i32::from(p.video);
    }
    assert!(
        video.next().is_none() && audio.next().is_none(),
        "{name}: extra packet"
    );
}

#[test]
#[ignore = "requires ffmpeg with libx264 and ffprobe"]
fn mp4_mov_and_fragments() {
    check("tail.mp4", "h264", &[]);
    check("fast.mp4", "h264", &["-movflags", "+faststart"]);
    check(
        "signed.mp4",
        "h264",
        &["-movflags", "+negative_cts_offsets"],
    );
    check("clip.mov", "h264", &[]);
    check("hybrid.mp4", "h264", &["-movflags", "+frag_keyframe"]);
    check(
        "frag.mp4",
        "h264",
        &["-movflags", "+frag_keyframe+empty_moov+default_base_moof"],
    );
}

#[test]
#[ignore = "requires ffmpeg with libx264 and ffprobe"]
fn flv_with_b_frames_and_aac() {
    check("clip.flv", "h264", &[]);
}

#[test]
#[ignore = "requires ffmpeg with enhanced FLV output and ffprobe"]
fn enhanced_flv() {
    if has_encoder("libx265") {
        check("hevc.flv", "h265", &[]);
    }
    if has_encoder("libaom-av1") {
        check("av1.flv", "av1", &[]);
    }
    if has_encoder("libvpx-vp9") && has_encoder("libopus") {
        check("vp9.flv", "vp9", &[]);
    }
}

#[test]
#[ignore = "requires ffmpeg with libx264 and ffprobe"]
fn matroska_with_b_frames() {
    check("clip.mkv", "h264", &[]);
    check("live.mkv", "h264", &["-live", "1"]);
}

#[test]
#[ignore = "requires ffmpeg with libvpx, libopus and ffprobe"]
fn vp8_vp9_with_opus() {
    if !has_encoder("libopus") {
        return;
    }
    let alpha = ["-vf", "format=yuva420p,fade=t=in:alpha=1:nb_frames=16"];
    if has_encoder("libvpx-vp9") {
        check("vp9.mp4", "vp9", &[]);
        check("plain.webm", "vp9", &[]);
        check("alpha.webm", "vp9", &alpha);
    }
    if has_encoder("libvpx") {
        check("alpha8.webm", "vp8", &alpha);
    }
}

#[test]
#[ignore = "requires ffmpeg with libx264 and ffprobe"]
fn mpeg_ts_with_adts() {
    check("clip.ts", "h264", &[]);
    check("clip.m2ts", "h264", &["-mpegts_m2ts_mode", "1"]);
}

#[test]
#[ignore = "requires ffmpeg with libx265 and ffprobe"]
fn hevc_with_aac() {
    if !has_encoder("libx265") {
        return;
    }
    check("hevc.mp4", "h265", &["-tag:v", "hvc1"]);
    check("hevc.mov", "h265", &["-tag:v", "hvc1"]);
    check("hevc.mkv", "h265", &[]);
    check("hevc.ts", "h265", &[]);
}

#[test]
#[ignore = "requires ffmpeg with libaom and ffprobe"]
fn av1_in_mp4_matroska_and_webm() {
    if !has_encoder("libaom-av1") {
        return;
    }
    check("av1.mp4", "av1", &[]);
    check("av1.mkv", "av1", &[]);
    if has_encoder("libopus") {
        check("av1.webm", "av1", &["-c:a", "libopus"]);
    }
}
