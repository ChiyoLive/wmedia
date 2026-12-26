//! Frozen defaults: exact streams, later overrides and colour tags.
use wmedia_core::{
    ColorTags, Encoder, Frame, FramePool, Output, Session, TimeBase, Timestamp, Video, Yuv420p,
};
use wmedia_h264::{Sps, nal};
use wmedia_h264_enc::{
    EncodingMode, H264Config, H264Encoder, Profile, RateControl, SearchTuning, Vbv,
};

mod common;
use common::{Change, rejected};

const W: usize = 320;
const H: usize = 192;
const MODES: [EncodingMode; 3] = [
    EncodingMode::ZeroLatency,
    EncodingMode::Live,
    EncodingMode::Recording,
];

fn base() -> TimeBase {
    TimeBase::new(1, 60).unwrap()
}

fn open(mode: EncodingMode, slices: u8) -> H264Encoder {
    let size = Video {
        width: (W as u32).try_into().unwrap(),
        height: (H as u32).try_into().unwrap(),
    };
    let rate = if mode == EncodingMode::Recording {
        RateControl::Crf(27)
    } else {
        RateControl::Abr {
            bitrate: 700_000,
            vbv_size: 700_000,
        }
    };
    let config = H264Config {
        slices,
        ..H264Config::preset(mode, rate)
    };
    H264Encoder::new(config, size, base(), base()).unwrap()
}

// A panning texture with a moving object, sensor noise, repeated pictures
// and one cut. Integer arithmetic keeps it identical on every platform.
fn picture(pool: &mut FramePool<Yuv420p>, n: usize) -> Frame<Yuv420p> {
    let scene = usize::from(n >= 50);
    let t = if (30..38).contains(&n) { 30 } else { n };
    let mut frame = pool.try_acquire().unwrap();
    for plane in 0..3 {
        let shift = usize::from(plane > 0);
        let (data, stride) = frame.plane_mut(plane).unwrap();
        for y in 0..H >> shift {
            for x in 0..W >> shift {
                let (px, py) = ((x << shift) + 3 * t, (y << shift) + t * scene);
                let mut v = (px * (5 + scene) / 7 + py) & 63;
                v += ((px / 16) ^ (py / 16) ^ plane) % 5 * 24;
                let (ox, oy) = ((x << shift) + W - 5 * t % W, y << shift);
                if (oy / 32) == 2 && ox % W < 40 {
                    v = 200 - (ox % 8) * 6;
                }
                let noise = (((x * 31 + y * 17 + t * 101) as u64 * 2654435761) >> 7) as usize;
                data[y * stride + x] = (v + 20 + noise % 5) as u8;
            }
        }
    }
    let mut frame = frame.freeze();
    frame.pts = Some(Timestamp {
        ticks: n as i64,
        time_base: base(),
    });
    frame
}

fn encode(e: &mut H264Encoder) -> Vec<u8> {
    packets(e).concat()
}

fn packets(e: &mut H264Encoder) -> Vec<Vec<u8>> {
    let frames = 80;
    let mut pool = FramePool::new(e.stream().media, 42).unwrap();
    let (mut sent, mut out) = (0, Vec::new());
    loop {
        match e.receive().unwrap() {
            Output::Ready(p) => {
                assert!(p.timing.dts <= p.timing.pts);
                out.push(p.data.to_vec());
            }
            Output::NeedInput if sent < frames => {
                assert!(e.send(picture(&mut pool, sent)).is_ok());
                sent += 1;
                if sent == frames {
                    e.finish().unwrap();
                }
            }
            Output::End => return out,
            other => panic!("{other:?}"),
        }
    }
}

fn hash(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf29ce484222325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

// These streams are what applications get by default. A pure speedup must
// not change them. After an intended change, repeat the quality comparison
// before updating the numbers.
#[cfg(feature = "rayon")]
use wmedia_h264_enc::Threads;

#[cfg(feature = "rayon")]
#[test]
fn default_streams_are_frozen() {
    let mut actual = Vec::new();
    for mode in MODES {
        let streams = [1, 4].map(|threads| {
            let pool = rayon_core::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap();
            let mut e = open(mode, 4);
            e.change(|c| c.threads = Threads::pool(pool.into()))
                .unwrap();
            encode(&mut e)
        });
        assert!(streams[0] == streams[1], "{mode:?} depends on threads");
        let single = encode(&mut open(mode, 1));
        actual.push((
            streams[0].len(),
            hash(&streams[0]),
            single.len(),
            hash(&single),
        ));
    }
    // Bytes and FNV-1a hash with four slices, then with one.
    let expected = [
        (136049, 0xf6442f15b13b3b14, 128510, 0xe855ceda9f6a7061),
        (115791, 0xe9d568bace3be62f, 109680, 0x64cc64f613c79969),
        (104756, 0x807fffb1a1f9426c, 94531, 0xd8c34531a1a6b3e2),
    ];
    assert_eq!(actual, expected);
}

#[test]
fn defaults_can_be_changed_before_the_first_frame() {
    for mode in MODES {
        let mut e = open(mode, 1);
        assert_eq!(e.config().mode, mode);
        assert_eq!(e.config().search, SearchTuning::preset(mode));
        let mut t = e.config().search;
        t.motion.early_exit_divisor = 8;
        e.change(|c| c.search = t).unwrap();
        if mode != EncodingMode::ZeroLatency {
            e.change(|c| (c.b_frames, c.b_pyramid) = (0, false))
                .unwrap();
        }
        assert_eq!(e.config().search, t);
        assert!(!encode(&mut e).is_empty());
    }
}

#[test]
fn colour_tags_survive_layout_changes_and_reset() {
    let parse = |data: &[u8]| {
        let sps = nal::split_annex_b(data)
            .unwrap()
            .into_iter()
            .find(|n| n[0] & 31 == 7)
            .unwrap();
        Sps::read(sps).unwrap()
    };
    for mode in MODES {
        let mut e = open(mode, 1);
        assert_eq!(parse(&e.stream().codec.init_data).color(), None);
        e.change(|c| c.color = Some(ColorTags::BT709)).unwrap();
        let info = parse(&e.stream().codec.init_data);
        assert_eq!(info.color(), Some(ColorTags::BT709));
        assert_eq!(info.interval(), Some(base()));
        // Reordering publishes another layout and must keep the tags.
        if mode != EncodingMode::ZeroLatency {
            e.change(|c| c.b_pyramid = false).unwrap();
            assert_eq!(
                parse(&e.stream().codec.init_data).color(),
                Some(ColorTags::BT709)
            );
            e.change(|c| c.b_pyramid = true).unwrap();
        }
        assert_eq!(parse(&encode(&mut e)).color(), Some(ColorTags::BT709));
        assert_eq!(rejected(e.change(|c| c.color = None)), "colour");
        e.reset().unwrap();
        assert_eq!(e.config().color, Some(ColorTags::BT709));
        e.change(|c| c.color = None).unwrap();
        // Without the tags the stream is the untouched default again.
        assert!(encode(&mut e) == encode(&mut open(mode, 1)));
    }
}

// Bits beyond a steady refill in the worst run of packets.
fn worst_burst(packets: &[Vec<u8>], bitrate: u32) -> f64 {
    let refill = f64::from(bitrate) / 60.;
    let (mut debt, mut worst) = (0f64, 0f64);
    for p in packets {
        debt += p.len() as f64 * 8.;
        worst = worst.max(debt);
        debt = (debt - refill).max(0.);
    }
    worst
}

#[test]
fn maximum_bitrate_bounds_every_burst() {
    let (bitrate, limit) = (
        300_000,
        Vbv {
            bitrate: 600_000,
            buffer_bits: 50_000,
        },
    );
    for mode in [EncodingMode::ZeroLatency, EncodingMode::Live] {
        let start = |vbv_size| {
            let size = open(mode, 1).stream().media;
            let rate = RateControl::Abr { bitrate, vbv_size };
            let config = H264Config {
                slices: 4,
                ..H264Config::preset(mode, rate)
            };
            H264Encoder::new(config, size, base(), base()).unwrap()
        };
        let mut e = start(1_200_000);
        let free = packets(&mut e);
        assert_eq!(
            rejected(e.change(|c| c.max_bitrate = Some(limit))),
            "maximum bitrate"
        );
        e.reset().unwrap();
        e.change(|c| c.max_bitrate = Some(limit)).unwrap();
        let runs = vec![packets(&mut e)];
        #[cfg(feature = "rayon")]
        let mut runs = runs;
        #[cfg(feature = "rayon")]
        for threads in [1, 4] {
            let pool = rayon_core::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap();
            let mut e = start(1_200_000);
            e.change(|c| c.max_bitrate = Some(limit)).unwrap();
            e.change(|c| c.threads = Threads::pool(pool.into()))
                .unwrap();
            runs.push(packets(&mut e));
        }
        assert!(worst_burst(&free, limit.bitrate) > f64::from(limit.buffer_bits));
        for run in &runs {
            assert!(worst_burst(run, limit.bitrate) <= f64::from(limit.buffer_bits));
            assert!(worst_burst(run, bitrate) <= 1_200_000.);
        }
        assert!(runs.len() < 3 || runs[1] == runs[2]);
        // Longer bursts may still exceed the target.
        assert!(worst_burst(&runs[0], bitrate) > f64::from(limit.buffer_bits));
        e.reset().unwrap();
        assert_eq!(rejected(e.set_bitrate(limit.bitrate + 1)), "bitrate");
        e.change(|c| c.max_bitrate = None).unwrap();
        assert!(packets(&mut e) == free);
    }
    let mut crf = open(EncodingMode::Recording, 1);
    assert_eq!(
        rejected(crf.change(|c| c.max_bitrate = Some(limit))),
        "maximum bitrate"
    );
}

#[test]
fn zero_latency_profiles_and_constrained_high_sps() {
    let parse_sps = |data: &[u8]| {
        let sps = nal::split_annex_b(data)
            .unwrap()
            .into_iter()
            .find(|n| n[0] & 31 == 7)
            .unwrap();
        Sps::read(sps).unwrap()
    };
    let size = Video {
        width: (W as u32).try_into().unwrap(),
        height: (H as u32).try_into().unwrap(),
    };
    let rate = RateControl::Abr {
        bitrate: 700_000,
        vbv_size: 700_000,
    };

    // Default ZeroLatency uses Constrained High (640cXX) with immediate output.
    let high_cfg = H264Config {
        slices: 4,
        ..H264Config::preset(EncodingMode::ZeroLatency, rate)
    };
    let mut high = H264Encoder::new(high_cfg, size, base(), base()).unwrap();
    let sps = parse_sps(&high.stream().codec.init_data);
    assert_eq!(sps.profile, 100);
    assert_eq!(sps.constraints, 0x0c);
    let restrictions = sps.vui.unwrap().restrictions.unwrap();
    assert_eq!(restrictions.reorder_frames, 0);
    assert_eq!(restrictions.buffered_frames, 1);

    let mut pool = FramePool::new(size, 2).unwrap();
    for i in 0..8 {
        assert!(matches!(high.receive().unwrap(), Output::NeedInput));
        high.send(picture(&mut pool, i)).unwrap();
        assert!(matches!(high.receive().unwrap(), Output::Ready(_)));
    }

    // Explicit Baseline preset reproduces the exact frozen Constrained Baseline streams.
    for (slices, expected_len, expected_hash) in [
        (4, 133117, 0x27fbd69ed2f1431c),
        (1, 128274, 0x73420b8d52a7589f),
    ] {
        let cfg = H264Config {
            slices,
            ..H264Config::preset_with_profile(EncodingMode::ZeroLatency, Profile::Baseline, rate)
                .unwrap()
        };
        let mut enc = H264Encoder::new(cfg, size, base(), base()).unwrap();
        assert_eq!(parse_sps(&enc.stream().codec.init_data).profile, 66);
        let bytes = encode(&mut enc);
        assert_eq!((bytes.len(), hash(&bytes)), (expected_len, expected_hash));
    }

    // Unsupported mode/profile combinations are rejected.
    assert!(H264Config::preset_with_profile(EncodingMode::Live, Profile::Baseline, rate).is_err());
    assert!(
        H264Config::preset_with_profile(
            EncodingMode::Recording,
            Profile::Baseline,
            RateControl::Crf(27)
        )
        .is_err()
    );
    assert!(
        H264Config::preset_with_profile(EncodingMode::ZeroLatency, Profile::Main, rate).is_err()
    );
}
