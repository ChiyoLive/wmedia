//! Life of a session: input formats, changes while encoding, waking, limits.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::task::{Wake, Waker};
use std::time::{Duration, Instant};
use wmedia_core::{AnyFrame, Bytes, Chroma, ColorTags, SharedPlane, SubmitError};
use wmedia_format::{Container, Recording};
use wmedia_h264::{Sps, nal};

/// Red, green, blue and grey quarters.
pub(super) const COLORS: [[u8; 3]; 4] =
    [[200, 30, 30], [30, 180, 40], [40, 50, 210], [120, 120, 120]];

pub(super) fn quarter(x: u32, y: u32) -> usize {
    usize::from(x >= SIZE.0 / 2) + 2 * usize::from(y >= SIZE.1 / 2)
}

/// An image whose quarters hold these samples, as Y, U, V or R, G, B.
fn quarters(format: PixelFormat, colors: &[[u8; 3]; 4]) -> Image {
    painted(format, SIZE, |x, y| colors[quarter(x, y)])
}

fn painted(format: PixelFormat, whole: (u32, u32), at: impl Fn(u32, u32) -> [u8; 3]) -> Image {
    let whole_size = size(whole.0, whole.1);
    let planes: Vec<_> = samples(format, whole, at)
        .into_iter()
        .enumerate()
        .map(|(i, data)| SharedPlane {
            data: Bytes::from(data),
            stride: format.shape(whole_size, i).unwrap().0,
        })
        .collect();
    Image::Frame(AnyFrame::from_planes(format, whole_size, &planes).unwrap())
}

/// The planes of an image without padding.
pub(super) fn samples(
    format: PixelFormat,
    whole: (u32, u32),
    at: impl Fn(u32, u32) -> [u8; 3],
) -> Vec<Vec<u8>> {
    let (width, height) = whole;
    let mut planes = vec![Vec::new(); format.planes()];
    for y in 0..height {
        for x in 0..width {
            let [a, b, c] = at(x, y);
            let word = |low: u8, middle: u8, high: u8| {
                let wide = |n: u8| u32::from(n) * 1023 / 255;
                (wide(low) | wide(middle) << 10 | wide(high) << 20 | 3 << 30).to_le_bytes()
            };
            match format {
                PixelFormat::Nv12 | PixelFormat::Yuv420p => {
                    planes[0].push(a);
                    if (x | y) & 1 == 0 {
                        planes[1].push(b);
                        planes[if format == PixelFormat::Nv12 { 1 } else { 2 }].push(c);
                    }
                }
                // Ten bits in the upper part of each word.
                PixelFormat::P010 => {
                    planes[0].extend([0, a]);
                    if (x | y) & 1 == 0 {
                        planes[1].extend([0, b, 0, c]);
                    }
                }
                PixelFormat::Yuv444p => {
                    for (plane, n) in planes.iter_mut().zip([a, b, c]) {
                        plane.push(n);
                    }
                }
                PixelFormat::Ayuv => planes[0].extend([c, b, a, 255]),
                PixelFormat::Bgra => planes[0].extend([c, b, a, 255]),
                PixelFormat::Rgba => planes[0].extend([a, b, c, 255]),
                PixelFormat::Bgr10A2 => planes[0].extend(word(c, b, a)),
                PixelFormat::Rgb10A2 => planes[0].extend(word(a, b, c)),
                _ => unreachable!(),
            }
        }
    }
    planes
}

/// Decoded Y, U and V in the middle of each quarter.
pub(super) fn middles(decoded: &[u8]) -> [[u8; 3]; 4] {
    let (width, height) = (SIZE.0 as usize, SIZE.1 as usize);
    std::array::from_fn(|q| {
        let at = (height / 4 + q / 2 * height / 2) * width + width / 4 + q % 2 * width / 2;
        std::array::from_fn(|plane| decoded[plane * width * height + at])
    })
}

pub(super) fn convert(rgb: [u8; 3], red: f64, blue: f64, full: bool) -> [f64; 3] {
    let [r, g, b] = rgb.map(|n| f64::from(n) / 255.0);
    let y = red * r + (1.0 - red - blue) * g + blue * b;
    let (u, v) = ((b - y) / (2.0 - 2.0 * blue), (r - y) / (2.0 - 2.0 * red));
    if full {
        [y * 255.0, u * 255.0 + 128.0, v * 255.0 + 128.0]
    } else {
        [y * 219.0 + 16.0, u * 224.0 + 128.0, v * 224.0 + 128.0]
    }
}

fn encode_quarters(
    format: PixelFormat,
    colors: &[[u8; 3]; 4],
    edit: impl Fn(&mut H264Config),
) -> [[u8; 3]; 4] {
    let nvenc = Nvenc::open(device()).unwrap();
    let mut config = nvenc
        .preset(Preset::P4, Tuning::LowLatency, format)
        .unwrap();
    config.rate.mode = RateMode::ConstantQp;
    config.rate.constant_qp = Qp::all(8);
    config.coding.depth = BitDepth::Eight;
    edit(&mut config);
    let mut encoder = nvenc
        .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
        .unwrap();
    let (packets, _) = run(&mut encoder, 2, |n| {
        Picture::new(quarters(format, colors), at(n))
    });
    middles(&decode(stream(&packets), "yuv444p"))
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn every_input_format_keeps_its_colors() {
    let formats = probe().unwrap()[0].h264.clone().unwrap().formats;
    for format in formats {
        let seen = encode_quarters(format, &COLORS, |_| {});
        println!("{format:?} {seen:?}");
        if format.chroma().is_some() {
            for (seen, want) in seen.iter().flatten().zip(COLORS.iter().flatten()) {
                assert!(seen.abs_diff(*want) <= 2, "{format:?} {seen} {want}");
            }
            continue;
        }
        for (name, color) in [
            ("none", None),
            ("709", Some(ColorTags::BT709)),
            ("601", Some(ColorTags::BT601_525)),
            ("2020", Some(ColorTags::BT2020)),
            (
                "709 full",
                Some(ColorTags {
                    full_range: true,
                    ..ColorTags::BT709
                }),
            ),
        ] {
            let ten_bit = matches!(format, PixelFormat::Bgr10A2 | PixelFormat::Rgb10A2);
            for chroma in [Chroma::Yuv420, Chroma::Yuv444] {
                if ten_bit && chroma == Chroma::Yuv444 {
                    continue;
                }
                let seen = encode_quarters(format, &COLORS, |c| {
                    c.vui.color = color;
                    c.coding.chroma = chroma;
                });
                let mut best = Vec::new();
                for (matrix, red, blue) in [
                    ("601", 0.299, 0.114),
                    ("709", 0.2126, 0.0722),
                    ("2020", 0.2627, 0.0593),
                ] {
                    for full in [false, true] {
                        let error = COLORS
                            .iter()
                            .zip(&seen)
                            .flat_map(|(rgb, seen)| {
                                let want = convert(*rgb, red, blue, full);
                                (0..3).map(move |i| (want[i] - f64::from(seen[i])).abs())
                            })
                            .fold(0.0, f64::max);
                        best.push((error, matrix, full));
                    }
                }
                best.sort_by(|a, b| a.0.total_cmp(&b.0));
                println!("{format:?} tags {name} {chroma:?}: {:?}", &best[..2]);
                // The tags choose the conversion. Without tags it is BT.601.
                let matrix = if name == "none" {
                    "601"
                } else {
                    &name[..name.len().min(4)]
                };
                assert_eq!(
                    (best[0].1, best[0].2),
                    (matrix.trim_end(), name == "709 full")
                );
                assert!(best[0].0 < 1.5, "{best:?}");
            }
        }
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn both_plane_orders_keep_the_colors() {
    let offered = probe().unwrap()[0].h264.clone().unwrap().plane_orders;
    for order in [PlaneOrder::Yv12, PlaneOrder::Iyuv] {
        assert!(offered.contains(&order));
        // Without lookahead, see PlaneOrder::Iyuv.
        let seen = encode_quarters(PixelFormat::Yuv420p, &COLORS, |c| c.plane_order = order);
        for (seen, want) in seen.iter().flatten().zip(COLORS.iter().flatten()) {
            assert!(seen.abs_diff(*want) <= 2, "{order:?} {seen} {want}");
        }
    }
    let nvenc = Nvenc::open(device()).unwrap();
    let mut config = nvenc
        .preset(Preset::P4, Tuning::LowLatency, PixelFormat::Yuv420p)
        .unwrap();
    assert_eq!(config.plane_order, PlaneOrder::Yv12);
    let mut encoder = nvenc
        .encoder(config.clone(), size(SIZE.0, SIZE.1), rate(60), rate(60))
        .unwrap();
    config.plane_order = PlaneOrder::Iyuv;
    let changed = encoder.reconfigure(config, size(SIZE.0, SIZE.1), rate(60), false);
    assert!(matches!(changed, Err(Error::Invalid { setting, .. }) if setting == "plane order"));
}

/// Universal lost the device with 320x180, yuv420p and lookahead. Which sizes
/// fail depends on the layout in memory, so try several.
pub(super) const SMALL: [(u32, u32); 8] = [
    (160, 180),
    (192, 180),
    (320, 180),
    (320, 192),
    (176, 144),
    (224, 144),
    (208, 96),
    (400, 240),
];

pub(super) fn small_encoder(device: &Device, format: PixelFormat, whole: (u32, u32)) -> Encoder {
    let nvenc = Nvenc::open(device.clone()).unwrap();
    let mut config = nvenc
        .preset(Preset::P4, Tuning::LowLatency, format)
        .unwrap();
    config.rate.mode = RateMode::Variable;
    config.rate.bitrate = 1_000_000;
    config.rate.max_bitrate = 2_000_000;
    config.rate.spatial_aq = true;
    config.rate.lookahead = Some(8);
    config.coding.depth = BitDepth::Eight;
    nvenc
        .encoder(config, size(whole.0, whole.1), rate(60), rate(60))
        .unwrap()
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn small_pictures_work_with_lookahead() {
    let formats = probe().unwrap()[0].h264.clone().unwrap().formats;
    for format in formats {
        for small in SMALL {
            // A new device each time, so that nothing hides a lost one.
            run(&mut small_encoder(&device(), format, small), 24, |n| {
                let image = painted(format, small, |x, y| [sample(x, y, n), 110, 140]);
                Picture::new(image, at(n))
            });
        }
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn versions_mix_between_threads() {
    let device = device();
    std::thread::scope(|scope| {
        for api in ApiVersion::ALL {
            let device = device.clone();
            scope.spawn(move || {
                let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
                for _ in 0..60 {
                    let nvenc = Nvenc::open_with(device.clone(), api).unwrap();
                    let config = nvenc
                        .preset(Preset::P1, Tuning::LowLatency, PixelFormat::Nv12)
                        .unwrap();
                    let mut encoder = nvenc
                        .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
                        .unwrap();
                    run(&mut encoder, 2, |n| nv12(&mut pool, n));
                }
            });
        }
    });
}

fn encoder(edit: impl Fn(&mut H264Config)) -> Encoder {
    let nvenc = Nvenc::open(device()).unwrap();
    let mut config = nvenc
        .preset(Preset::P4, Tuning::LowLatency, PixelFormat::Nv12)
        .unwrap();
    config.rate.mode = RateMode::Constant;
    config.rate.bitrate = 8_000_000;
    config.set_keyframe_interval(INFINITE);
    edit(&mut config);
    nvenc
        .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
        .unwrap()
}

/// Pictures that need the whole bitrate.
fn noise(pool: &mut FramePool<Nv12>, n: u64) -> Picture {
    let mut frame = pool.try_acquire().unwrap();
    let mut state = n as u32 + 1;
    let (luma, _) = frame.plane_mut(0).unwrap();
    for sample in luma {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *sample = 96 + (state >> 26) as u8;
    }
    frame.plane_mut(1).unwrap().0.fill(128);
    let mut frame = frame.freeze();
    frame.pts = at(n);
    frame.into()
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn bitrate_and_frame_rate_change_while_encoding() {
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    let mut encoder = encoder(|_| {});
    let (mut packets, mut reports) = (Vec::new(), Vec::new());
    let mut sizes = Vec::new();
    for step in 0..3u64 {
        match step {
            1 => encoder.set_bitrate(1_500_000).unwrap(),
            2 => {
                let config = encoder.config().clone();
                encoder
                    .reconfigure(config, encoder.size(), rate(30), false)
                    .unwrap();
            }
            _ => {}
        }
        let before: usize = packets.iter().map(|p: &Packet<Video>| p.data.len()).sum();
        for n in 0..90 {
            encoder.send(noise(&mut pool, step * 90 + n)).unwrap();
            drain(&mut encoder, &mut packets, &mut reports);
        }
        let after: usize = packets.iter().map(|p| p.data.len()).sum();
        sizes.push((after - before) * 8 / 90);
    }
    println!("bits per picture {sizes:?}");
    assert!((100_000..170_000).contains(&sizes[0]), "{sizes:?}");
    assert!((15_000..40_000).contains(&sizes[1]), "{sizes:?}");
    assert!((35_000..70_000).contains(&sizes[2]), "{sizes:?}");
    // Only the first picture is IDR, so receivers continue without a break.
    assert_eq!(packets.iter().filter(|p| p.flags.random_access).count(), 1);
    decode(stream(&packets), "nv12");
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn picture_size_changes_with_a_new_stream_description() {
    let small = size(320, 192);
    let mut encoder = encoder(|c| c.max_size = Some(size(SIZE.0, SIZE.1)));
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    let mut small_pool = FramePool::<Nv12>::new(small, 1).unwrap();
    let (mut packets, mut reports) = (Vec::new(), Vec::new());
    let first = Arc::clone(encoder.stream());
    for n in 0..15 {
        if n == 5 || n == 10 {
            let config = encoder.config().clone();
            let next = if n == 5 { small } else { first.media };
            encoder.reconfigure(config, next, rate(60), false).unwrap();
        }
        let picture = if (5..10).contains(&n) {
            let mut frame = small_pool.try_acquire().unwrap().freeze();
            frame.pts = at(n);
            frame.into()
        } else {
            nv12(&mut pool, n)
        };
        encoder.send(picture).unwrap();
        drain(&mut encoder, &mut packets, &mut reports);
    }
    for (n, packet) in packets.iter().enumerate() {
        assert_eq!(packet.flags.random_access, n % 5 == 0);
        let media = if (5..10).contains(&n) {
            small
        } else {
            first.media
        };
        assert_eq!(packet.stream.media, media);
        let sets = nal::split_annex_b(&packet.stream.codec.init_data).unwrap();
        assert_eq!(Sps::read(sets[0]).unwrap().size(), Some(media));
        if n % 5 == 0 {
            // The description is what the stream carries.
            let units = nal::split_annex_b(&packet.data).unwrap();
            assert!(units.contains(&sets[0]) && units.contains(&sets[1]));
        }
    }
    // Without a maximum the size is fixed.
    let mut fixed = self::encoder(|_| {});
    let config = fixed.config().clone();
    assert!(matches!(
        fixed.reconfigure(config, small, rate(60), false),
        Err(Error::Invalid {
            setting: "picture size",
            ..
        })
    ));
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn lost_pictures_are_not_referenced_again() {
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    let mut encoder = encoder(|c| c.structure.max_references = 4);
    let (mut packets, mut reports) = (Vec::new(), Vec::new());
    for n in 0..12 {
        if n == 6 {
            encoder.invalidate_reference(5).unwrap();
            assert!(encoder.invalidate_reference(6).is_err());
        }
        encoder.send(nv12(&mut pool, n)).unwrap();
        drain(&mut encoder, &mut packets, &mut reports);
    }
    assert_eq!(reports[6].kind, PictureKind::P);
    // Leaving out the lost picture must not disturb any later one. FFmpeg
    // reports the gap in frame numbers, so compare the pixels of the end.
    packets.remove(5);
    let pixels = decode_quietly(stream(&packets));
    let frame = (SIZE.0 * SIZE.1 * 3 / 2) as usize;
    let last = &pixels[pixels.len() - frame..];
    let (width, luma) = (SIZE.0 as usize, (SIZE.0 * SIZE.1) as usize);
    let worst = last[..luma]
        .iter()
        .enumerate()
        .map(|(i, n)| n.abs_diff(sample((i % width) as u32, (i / width) as u32, 11)))
        .max();
    assert!(worst < Some(60), "{worst:?}");
}

fn decode_quietly(stream: Vec<u8>) -> Vec<u8> {
    let path = std::env::temp_dir().join(format!("wmedia_nvenc_{}.h264", std::process::id()));
    std::fs::write(&path, stream).unwrap();
    let output = Command::new("ffmpeg")
        .args(["-v", "quiet", "-i"])
        .arg(&path)
        .args([
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "nv12",
            "-f",
            "rawvideo",
            "-",
        ])
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    output.stdout
}

struct Count(AtomicUsize);

impl Wake for Count {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn a_waker_is_called_for_each_packet() {
    let count = Arc::new(Count(AtomicUsize::new(0)));
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    let mut encoder = encoder(|_| {});
    encoder.set_waker(&Waker::from(Arc::clone(&count)));
    for n in 0..20 {
        encoder.send(nv12(&mut pool, n)).unwrap();
        let before = count.0.load(Ordering::SeqCst);
        match encoder.receive().unwrap() {
            Output::Ready(_) => continue,
            Output::Pending => {}
            other => panic!("{other:?}"),
        }
        let end = Instant::now() + Duration::from_secs(5);
        while count.0.load(Ordering::SeqCst) == before {
            assert!(Instant::now() < end, "not woken");
            std::thread::yield_now();
        }
        assert!(matches!(encoder.receive(), Ok(Output::Ready(_))));
    }
    assert!(count.0.load(Ordering::SeqCst) > 0);
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn reset_starts_a_new_sequence() {
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    for quality in [false, true] {
        let mut encoder = encoder(|c| {
            c.queue = 8;
            if quality {
                c.structure.anchor_distance = 4;
                c.structure.b_reference = BReference::Middle;
                c.rate.lookahead = Some(8);
            }
        });
        for round in 0..3 {
            // Leave pictures in the encoder, also held back ones.
            for n in 0..5 {
                encoder.send(nv12(&mut pool, 100 + n)).unwrap();
            }
            if round == 1 {
                encoder.finish().unwrap();
                assert!(matches!(
                    encoder.send(nv12(&mut pool, 0)),
                    Err(SubmitError::Finished(_))
                ));
            }
            encoder.reset().unwrap();
            assert!(matches!(encoder.receive(), Ok(Output::NeedInput)));
            let (packets, _) = run(&mut encoder, 20, |n| nv12(&mut pool, n));
            check_timing(&packets, false);
            assert!(packets[0].flags.random_access);
            assert!(luma_error(&decode(stream(&packets), "nv12"), 20) < 60.0);
            encoder.reset().unwrap();
        }
        // Dropping with pictures in flight must not hang or crash.
        for n in 0..5 {
            encoder.send(nv12(&mut pool, n)).unwrap();
        }
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn a_full_queue_returns_the_picture() {
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    let mut encoder = encoder(|c| c.queue = 2);
    let mut sent = 0;
    let returned = loop {
        match encoder.send(nv12(&mut pool, sent)) {
            Ok(()) => sent += 1,
            Err(SubmitError::Full(picture)) => break picture,
            Err(other) => panic!("{other:?}"),
        }
    };
    assert_eq!((sent, returned.pts), (2, at(2)));
    assert!(encoder.wait(Duration::from_secs(5)));
    assert!(matches!(encoder.receive(), Ok(Output::Ready(_))));
    encoder.send(returned).unwrap();
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn refused_settings_are_named() {
    let caps = probe().unwrap()[0].h264.clone().unwrap();
    let refuse = |edit: fn(&mut H264Config)| {
        let nvenc = Nvenc::open(device()).unwrap();
        let mut config = nvenc
            .preset(Preset::P4, Tuning::LowLatency, PixelFormat::Nv12)
            .unwrap();
        edit(&mut config);
        nvenc
            .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
            .err()
    };
    type Edit = fn(&mut H264Config);
    let conflicts: [(&str, Edit); 6] = [
        ("intra refresh", |c| {
            c.structure.gop_length = 60;
            c.structure.intra_refresh = Some(IntraRefresh {
                period: 9,
                duration: 3,
            });
        }),
        ("long-term references", |c| {
            c.structure.anchor_distance = 2;
            c.structure.long_term = Some(LongTerm {
                frames: 1,
                automatic: false,
            });
        }),
        ("filler data", |c| {
            c.rate.mode = RateMode::Variable;
            c.headers.filler = true;
        }),
        ("lossless", |c| c.coding.lossless = true),
        ("input format", |c| c.coding.chroma = Chroma::Yuv444),
        ("target quality", |c| c.rate.target_quality = 60.0),
    ];
    for (name, edit) in conflicts {
        assert!(
            matches!(refuse(edit), Some(Error::Invalid { setting, .. }) if setting == name),
            "{name}"
        );
    }
    if !caps.ten_bit {
        assert_eq!(
            refuse(|c| c.coding.depth = BitDepth::Ten),
            Some(Error::Unsupported {
                setting: "10-bit H.264"
            })
        );
    }
    if !caps.monochrome {
        assert_eq!(
            refuse(|c| c.coding.monochrome = true),
            Some(Error::Unsupported {
                setting: "monochrome coding"
            })
        );
    }
    // The software renderer has a Direct3D device but no encoder.
}

#[test]
#[ignore = "requires an NVIDIA GPU and briefly takes every encoder session"]
fn the_session_limit_is_a_separate_error() {
    let device = device();
    let mut open = Vec::new();
    let error = loop {
        let started = Nvenc::open(device.clone()).and_then(|nvenc| {
            let config = nvenc.preset(Preset::P1, Tuning::LowLatency, PixelFormat::Nv12)?;
            nvenc.encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
        });
        match started {
            Ok(encoder) => open.push(encoder),
            Err(error) => break Some(error),
        }
        if open.len() == 32 {
            break None;
        }
    };
    // Closing one session makes room again.
    println!("{} sessions, then {error:?}", open.len());
    open.pop();
    Nvenc::open(device).unwrap();
    assert!(matches!(error, None | Some(Error::SessionLimit)));
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn packets_fit_the_mp4_muxer() {
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    type Edit = fn(&mut H264Config);
    let edits: [(Tuning, Edit); 3] = [
        (Tuning::HighQuality, |_| {}),
        (Tuning::LowLatency, |c| {
            c.headers.repeat_parameter_sets = true
        }),
        (Tuning::LowLatency, |c| {
            c.structure.weighted_prediction = true
        }),
    ];
    for (index, (tuning, edit)) in edits.into_iter().enumerate() {
        let nvenc = Nvenc::open(device()).unwrap();
        let mut config = nvenc.preset(Preset::P4, tuning, PixelFormat::Nv12).unwrap();
        config.rate.mode = RateMode::ConstantQp;
        config.rate.constant_qp = Qp::all(20);
        config.vui.color = Some(ColorTags::BT709);
        config.set_keyframe_interval(10);
        edit(&mut config);
        let mut encoder = nvenc
            .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
            .unwrap();
        let (packets, _) = run(&mut encoder, 30, |n| nv12(&mut pool, n));
        let mut recording = Recording::new(Container::Mp4);
        let mut file = Vec::new();
        for packet in &packets {
            file.extend_from_slice(&recording.video(packet).unwrap());
        }
        file.extend_from_slice(&recording.finish().unwrap().data);
        let path =
            std::env::temp_dir().join(format!("wmedia_nvenc_{}_{index}.mp4", std::process::id()));
        std::fs::write(&path, file).unwrap();
        let output = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args([
                "-fps_mode",
                "passthrough",
                "-pix_fmt",
                "nv12",
                "-f",
                "rawvideo",
                "-",
            ])
            .output()
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(
            output.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(luma_error(&output.stdout, 30) < 30.0);
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn a_new_bitrate_respects_the_maximum_and_needs_rate_control() {
    let refused = |result: Result<(), Error>| match result {
        Err(Error::Invalid { setting, .. }) => setting,
        other => panic!("{other:?}"),
    };
    let mut variable = encoder(|c| {
        c.rate.mode = RateMode::Variable;
        c.rate.bitrate = 4_000_000;
        c.rate.max_bitrate = 6_000_000;
    });
    assert_eq!(refused(variable.set_bitrate(6_000_001)), "maximum bitrate");
    assert_eq!(variable.config().rate.bitrate, 4_000_000);
    variable.set_bitrate(6_000_000).unwrap();
    assert_eq!(variable.config().rate.bitrate, 6_000_000);
    assert_eq!(variable.config().rate.max_bitrate, 6_000_000);
    let mut constant = encoder(|c| {
        c.rate.mode = RateMode::ConstantQp;
    });
    refused(constant.set_bitrate(1_000_000));
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn an_idr_request_waits_for_an_accepted_picture() {
    let manual = |kind, order| PictureOptions {
        manual: Some(Manual {
            kind,
            order,
            reference: true,
        }),
        ..Default::default()
    };
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    let mut encoder = encoder(|c| c.structure.manual_types = true);
    let (mut packets, mut reports) = (Vec::new(), Vec::new());
    let mut send = |encoder: &mut Encoder, n, options| {
        let result = encoder.send(Picture {
            options,
            ..nv12(&mut pool, n)
        });
        drain(encoder, &mut packets, &mut reports);
        result.is_ok()
    };
    assert!(send(&mut encoder, 0, manual(PictureKind::Idr, 0)));
    encoder.request_idr();
    assert!(!send(&mut encoder, 1, manual(PictureKind::P, 2)));
    assert!(send(&mut encoder, 1, manual(PictureKind::Idr, 0)));
    assert!(send(&mut encoder, 2, manual(PictureKind::P, 2)));
    encoder.finish().unwrap();
    drain(&mut encoder, &mut packets, &mut reports);
    let access: Vec<_> = packets.iter().map(|p| p.flags.random_access).collect();
    assert_eq!(access, [true, true, false]);
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn a_requested_idr_closes_the_gop_behind_the_lookahead() {
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    let count = 80;
    for (lookahead, distance, adaptive) in [
        (None, 1, false),
        (None, 4, false),
        (Some(8), 4, false),
        (Some(20), 4, true),
        (Some(28), 3, true),
    ] {
        let held = u64::from(lookahead.unwrap_or(0)) + distance as u64;
        // Every place within a group of B pictures, also twice in a row.
        for asked in [vec![17], vec![18], vec![19], vec![20], vec![30, 31]] {
            let case = format!("{lookahead:?} {distance} {adaptive} {asked:?}");
            let mut encoder = encoder(|c| {
                c.structure.anchor_distance = distance;
                if distance > 1 {
                    c.structure.b_reference = BReference::Middle;
                }
                c.rate.lookahead = lookahead;
                c.rate.adaptive_b = adaptive;
            });
            let (mut packets, mut reports) = (Vec::new(), Vec::new());
            let mut waited = Vec::new();
            for n in 0..count {
                if asked.contains(&n) {
                    encoder.request_idr();
                }
                encoder.send(nv12(&mut pool, n)).unwrap();
                let from = packets.len();
                drain(&mut encoder, &mut packets, &mut reports);
                for p in &packets[from..] {
                    let at = p.timing.pts.unwrap() as u64;
                    if asked.contains(&at) {
                        waited.push(n - at);
                    }
                }
            }
            encoder.finish().unwrap();
            drain(&mut encoder, &mut packets, &mut reports);
            assert_eq!(packets.len() as u64, count);
            check_timing(&packets, false);
            // Exactly the pictures sent next, whatever waited before them.
            let keys: Vec<_> = packets
                .iter()
                .filter(|p| p.flags.random_access)
                .map(|p| p.timing.pts.unwrap() as u64)
                .collect();
            assert_eq!(keys, [&[0], &asked[..]].concat(), "{case}");
            for &key in &asked {
                let at = |p: &Packet<Video>| p.timing.pts.unwrap() as u64;
                let place = packets.iter().position(|p| at(p) == key).unwrap();
                assert!(packets[..place].iter().all(|p| at(p) < key), "{case}");
                assert!(packets[place..].iter().all(|p| at(p) >= key), "{case}");
                // Both sides decode alone and completely.
                for (part, first) in [(&packets[..place], 0), (&packets[place..], key)] {
                    let sets = &part[0].stream.codec.init_data;
                    let pixels = decode([sets, &stream(part)[..]].concat(), "nv12");
                    let frame = (SIZE.0 * SIZE.1 * 3 / 2) as usize;
                    assert_eq!(pixels.len(), frame * part.len(), "{case}");
                    let want = sample(0, 0, first);
                    assert!(pixels[0].abs_diff(want) < 40, "{case}");
                }
            }
            assert_eq!(waited.len(), asked.len(), "{case}");
            // A group that the next request cuts short delays it by one more.
            let most = held + asked.len() as u64 - 1;
            assert!(waited.iter().all(|&n| n <= most), "{case} {waited:?}");
            println!("{case}: {waited:?} pictures later");
        }
    }
}
