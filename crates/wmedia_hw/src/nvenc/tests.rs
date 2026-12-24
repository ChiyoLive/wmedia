//! Tests on the local NVIDIA GPU. CI has none, so they are ignored there:
//! `cargo test -p wmedia_hw --release -- --ignored`. Some also run `ffmpeg`.
mod session;
mod settings;
mod textures;

use super::*;
use crate::d3d::{Device, Interface, Texture};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use wmedia_core::{
    BitDepth, Encoder as _, FramePool, Nv12, Output, Packet, PixelFormat, Session, TimeBase,
    Timestamp, Video,
};

const SIZE: (u32, u32) = (640, 368);

fn size(width: u32, height: u32) -> Video {
    Video {
        width: width.try_into().unwrap(),
        height: height.try_into().unwrap(),
    }
}

fn rate(fps: u32) -> TimeBase {
    TimeBase::new(1, fps).unwrap()
}

fn at(n: u64) -> Option<Timestamp> {
    Some(Timestamp {
        ticks: n as i64,
        time_base: rate(60),
    })
}

fn device() -> Device {
    Device::on_adapter(probe().unwrap()[0].adapter.luid, Interface::D3d11).unwrap()
}

/// Moving diagonal stripes with some texture.
fn sample(x: u32, y: u32, n: u64) -> u8 {
    let n = n as u32;
    (((x + 3 * n) / 8 + (y + n) / 8) % 24 * 8 + 24 + (x * 7 + y * 13) % 5) as u8
}

fn nv12(pool: &mut FramePool<Nv12>, n: u64) -> Picture {
    let (width, height) = SIZE;
    let mut frame = pool.try_acquire().expect("the encoder copies CPU frames");
    let (luma, stride) = frame.plane_mut(0).unwrap();
    for y in 0..height {
        for x in 0..width {
            luma[y as usize * stride + x as usize] = sample(x, y, n);
        }
    }
    let (chroma, stride) = frame.plane_mut(1).unwrap();
    for y in 0..height / 2 {
        for x in 0..width {
            chroma[y as usize * stride + x as usize] = 96 + (x % 2 * 64) as u8;
        }
    }
    let mut frame = frame.freeze();
    frame.pts = at(n);
    frame.into()
}

fn drain(encoder: &mut Encoder, packets: &mut Vec<Packet<Video>>, reports: &mut Vec<Report>) {
    loop {
        match encoder.receive().unwrap() {
            Output::Ready(packet) => {
                packets.push(packet);
                reports.push(encoder.report().unwrap().clone());
            }
            Output::Pending => assert!(encoder.wait(std::time::Duration::from_secs(5))),
            Output::NeedInput | Output::End => return,
        }
    }
}

fn run(
    encoder: &mut Encoder,
    count: u64,
    picture: impl FnMut(u64) -> Picture,
) -> (Vec<Packet<Video>>, Vec<Report>) {
    run_with_idr(encoder, count, None, picture)
}

fn run_with_idr(
    encoder: &mut Encoder,
    count: u64,
    idr: Option<u64>,
    mut picture: impl FnMut(u64) -> Picture,
) -> (Vec<Packet<Video>>, Vec<Report>) {
    let (mut packets, mut reports) = (Vec::new(), Vec::new());
    for n in 0..count {
        if idr == Some(n) {
            encoder.request_idr();
        }
        encoder.send(picture(n)).unwrap();
        drain(encoder, &mut packets, &mut reports);
    }
    encoder.finish().unwrap();
    drain(encoder, &mut packets, &mut reports);
    assert!(matches!(encoder.receive(), Ok(Output::End)));
    assert_eq!(packets.len() as u64, count);
    (packets, reports)
}

fn check_timing(packets: &[Packet<Video>], ordered: bool) {
    let mut display: Vec<_> = packets.iter().map(|p| p.timing.pts.unwrap()).collect();
    if ordered {
        assert!(display.is_sorted());
    }
    display.sort_unstable();
    assert_eq!(display, (0..packets.len() as i64).collect::<Vec<_>>());
    for pair in packets.windows(2) {
        assert!(pair[0].timing.dts < pair[1].timing.dts);
    }
    for packet in packets {
        assert!(
            packet.timing.dts <= packet.timing.pts,
            "{:?}",
            packet.timing
        );
    }
}

fn stream(packets: &[Packet<Video>]) -> Vec<u8> {
    packets
        .iter()
        .flat_map(|p| p.data.iter().copied())
        .collect()
}

/// Decode Annex B with FFmpeg. Any message on standard error is a failure.
fn decode(stream: Vec<u8>, format: &str) -> Vec<u8> {
    let mut child = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "h264",
            "-i",
            "-",
            "-fps_mode",
            "passthrough",
        ])
        .args(["-pix_fmt", format, "-f", "rawvideo", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("ffmpeg must be on PATH");
    let mut input = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || input.write_all(&stream));
    let mut errors = child.stderr.take().unwrap();
    let log = std::thread::spawn(move || {
        let mut text = String::new();
        errors.read_to_string(&mut text).unwrap();
        text
    });
    let mut pixels = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut pixels)
        .unwrap();
    writer.join().unwrap().unwrap();
    let log = log.join().unwrap();
    assert!(child.wait().unwrap().success() && log.is_empty(), "{log}");
    pixels
}

/// Mean squared error of the luma of all pictures from [nv12].
fn luma_error(decoded: &[u8], count: u64) -> f64 {
    let (width, height) = (SIZE.0 as usize, SIZE.1 as usize);
    let frame = width * height * 3 / 2;
    assert_eq!(decoded.len(), frame * count as usize);
    let mut sum = 0u64;
    for (n, frame) in decoded.chunks(frame).enumerate() {
        for (i, &got) in frame[..width * height].iter().enumerate() {
            let want = sample((i % width) as u32, (i / width) as u32, n as u64);
            sum += u64::from(got.abs_diff(want)).pow(2);
        }
    }
    sum as f64 / (width * height) as f64 / count as f64
}

fn bytes(config: &sys::NV_ENC_CONFIG) -> &[u8] {
    // SAFETY: the driver and the default filled every byte that is compared.
    unsafe {
        std::slice::from_raw_parts(
            std::ptr::from_ref(config).cast(),
            size_of::<sys::NV_ENC_CONFIG>(),
        )
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn presets_survive_the_translation_byte_for_byte() {
    let device = device();
    for api in ApiVersion::ALL {
        let nvenc = Nvenc::open_with(device.clone(), api).unwrap();
        for preset in Preset::ALL {
            for tuning in [
                Tuning::HighQuality,
                Tuning::LowLatency,
                Tuning::UltraLowLatency,
                Tuning::Lossless,
            ] {
                let config = nvenc.preset(preset, tuning, PixelFormat::Nv12).unwrap();
                let again = config.write(api);
                let mut raw = sys::NV_ENC_PRESET_CONFIG {
                    version: sys::NV_ENC_PRESET_CONFIG_VER.of(api),
                    ..Default::default()
                };
                raw.presetCfg.version = sys::NV_ENC_CONFIG_VER.of(api);
                api::call!(
                    nvenc.handle,
                    nvEncGetEncodePresetConfigEx,
                    sys::NV_ENC_CODEC_H264_GUID,
                    preset.guid(),
                    tuning.raw(),
                    &mut raw,
                )
                .unwrap();
                // The driver leaves these open. The translation names the defaults.
                raw.presetCfg.profileGUID = sys::NV_ENC_CODEC_PROFILE_AUTOSELECT_GUID;
                // SAFETY: the driver filled the H.264 member.
                let h = unsafe { &mut raw.presetCfg.encodeCodecConfig.h264Config };
                h.inputBitDepth = 8;
                h.outputBitDepth = 8;
                let same = bytes(&raw.presetCfg) == bytes(&again);
                assert!(same, "{api} {preset:?} {tuning:?}");
            }
        }
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn every_version_encodes_every_preset() {
    let device = device();
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    for api in ApiVersion::ALL {
        for preset in Preset::ALL {
            for tuning in [
                Tuning::HighQuality,
                Tuning::LowLatency,
                Tuning::UltraLowLatency,
                Tuning::Lossless,
            ] {
                let nvenc = Nvenc::open_with(device.clone(), api).unwrap();
                let config = nvenc.preset(preset, tuning, PixelFormat::Nv12).unwrap();
                let mut encoder = nvenc
                    .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
                    .unwrap();
                let (packets, _) = run(&mut encoder, 20, |n| nv12(&mut pool, n));
                check_timing(&packets, false);
                assert!(packets[0].flags.random_access);
                let error = luma_error(&decode(stream(&packets), "nv12"), 20);
                let limit = if tuning == Tuning::Lossless {
                    0.0
                } else {
                    30.0
                };
                assert!(error <= limit, "{api} {preset:?} {tuning:?} {error}");
            }
        }
    }
}
