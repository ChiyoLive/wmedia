//! Every setting is used once per interface version. The stream must decode,
//! and the effect is checked where the stream or the report shows it.
use super::*;
use wmedia_core::ColorTags;
use wmedia_h264::{BaselineInfo, bits::BitReader, nal};

/// What one run produced.
struct Seen {
    packets: Vec<Packet<Video>>,
    reports: Vec<Report>,
    units: Vec<Vec<Vec<u8>>>,
    sps: Vec<u8>,
    pps: Vec<u8>,
}

impl Seen {
    fn new(packets: Vec<Packet<Video>>, reports: Vec<Report>) -> Self {
        let split = |data: &[u8]| -> Vec<Vec<u8>> {
            nal::split_annex_b(data)
                .unwrap()
                .into_iter()
                .map(<[u8]>::to_vec)
                .collect()
        };
        let sets = split(&packets[0].stream.codec.init_data);
        assert!(sets.len() >= 2);
        Self {
            units: packets.iter().map(|p| split(&p.data)).collect(),
            packets,
            reports,
            sps: sets[0].clone(),
            pps: sets[1].clone(),
        }
    }

    /// Units of one type in each packet.
    fn count(&self, kind: u8) -> Vec<usize> {
        self.units
            .iter()
            .map(|p| p.iter().filter(|u| u[0] & 31 == kind).count())
            .collect()
    }

    fn slices(&self) -> Vec<usize> {
        let (idr, other) = (self.count(5), self.count(1));
        idr.into_iter().zip(other).map(|(a, b)| a + b).collect()
    }

    /// SEI payload types of the first packets.
    fn sei(&self, packet: usize) -> Vec<(u32, Vec<u8>)> {
        let mut found = Vec::new();
        for unit in self.units[packet].iter().filter(|u| u[0] & 31 == 6) {
            let raw = nal::unescape(&unit[1..]).unwrap();
            let mut at = 0;
            while at + 2 < raw.len() {
                let mut number = || {
                    let mut n = 0;
                    loop {
                        n += u32::from(raw[at]);
                        at += 1;
                        if raw[at - 1] != 255 {
                            return n;
                        }
                    }
                };
                let (kind, length) = (number(), number() as usize);
                found.push((kind, raw[at..at + length].to_vec()));
                at += length;
            }
        }
        found
    }

    fn has_sei(&self, kind: u32) -> bool {
        (0..self.units.len()).any(|p| self.sei(p).iter().any(|s| s.0 == kind))
    }

    fn cabac(&self) -> bool {
        let raw = nal::unescape(&self.pps[1..]).unwrap();
        let mut bits = BitReader::new(&raw);
        bits.ue().unwrap();
        bits.ue().unwrap();
        bits.flag().unwrap()
    }

    fn kinds(&self) -> String {
        self.reports
            .iter()
            .map(|r| match r.kind {
                PictureKind::Idr => 'D',
                PictureKind::I => 'I',
                PictureKind::P => 'P',
                PictureKind::B => 'B',
                PictureKind::NonReferenceP => 'p',
                PictureKind::IntraRefresh => 'R',
                _ => '?',
            })
            .collect()
    }
}

struct Case {
    name: &'static str,
    since: ApiVersion,
    tuning: Tuning,
    edit: fn(&mut H264Config),
    options: fn(u64) -> PictureOptions,
    check: fn(&Seen),
}

const COUNT: u64 = 24;
const BLOCKS: usize = 40 * 23;

fn case(name: &'static str, edit: fn(&mut H264Config), check: fn(&Seen)) -> Case {
    Case {
        name,
        since: ApiVersion::V12_2,
        tuning: Tuning::LowLatency,
        edit,
        options: |_| PictureOptions::default(),
        check,
    }
}

impl Case {
    fn since(mut self, since: ApiVersion) -> Self {
        self.since = since;
        self
    }
    fn quality(mut self) -> Self {
        self.tuning = Tuning::HighQuality;
        self
    }
    fn each(mut self, options: fn(u64) -> PictureOptions) -> Self {
        self.options = options;
        self
    }
}

fn b_pictures(c: &mut H264Config, count: u32, reference: BReference) {
    c.structure.anchor_distance = count + 1;
    c.structure.b_reference = reference;
}

fn rate_cases() -> Vec<Case> {
    vec![
        case(
            "constant QP",
            |c| {
                c.rate.mode = RateMode::ConstantQp;
                c.rate.constant_qp = Qp {
                    i: 20,
                    p: 30,
                    b: 33,
                };
            },
            |s| {
                assert_eq!(s.reports[0].average_qp, 20);
                assert!(s.reports[1..].iter().all(|r| r.average_qp == 30));
            },
        ),
        case(
            "CBR with one-picture VBV",
            |c| {
                c.rate.mode = RateMode::Constant;
                c.rate.bitrate = 3_000_000;
                c.rate.vbv_size = 50_000;
                c.rate.vbv_initial = 50_000;
                c.rate.low_delay_key_scale = 1;
            },
            |s| {
                let bits: usize = s.packets.iter().map(|p| p.data.len() * 8).sum();
                assert!((900_000..1_500_000).contains(&bits), "{bits}");
            },
        ),
        case(
            "VBR maximum",
            |c| {
                c.rate.mode = RateMode::Variable;
                c.rate.bitrate = 1_000_000;
                c.rate.max_bitrate = 2_000_000;
            },
            |_| {},
        ),
        case(
            "target quality",
            |c| {
                c.rate.mode = RateMode::Variable;
                c.rate.bitrate = 0;
                c.rate.max_bitrate = 50_000_000;
                c.rate.target_quality = 40.5;
            },
            |s| assert!(s.reports.iter().skip(1).all(|r| r.average_qp >= 30)),
        ),
        case(
            "QP limits",
            |c| {
                c.rate.min_qp = Some(Qp::all(35));
                c.rate.max_qp = Some(Qp::all(36));
                c.rate.initial_qp = Some(Qp::all(35));
            },
            |s| assert!(s.reports.iter().all(|r| (35..=36).contains(&r.average_qp))),
        ),
        case(
            "spatial and temporal AQ",
            |c| {
                c.rate.spatial_aq = true;
                c.rate.spatial_aq_strength = 15;
                c.rate.temporal_aq = true;
            },
            |_| {},
        ),
        case(
            "quarter pass",
            |c| c.rate.multipass = Multipass::Quarter,
            |_| {},
        ),
        case("full pass", |c| c.rate.multipass = Multipass::Full, |_| {}),
        case(
            "lookahead",
            |c| {
                c.rate.lookahead = Some(10);
                c.rate.lookahead_level = LookaheadLevel::L0;
                c.rate.adaptive_i = false;
                c.rate.adaptive_b = false;
                c.rate.strict_gop = true;
            },
            |_| {},
        )
        .quality(),
        case("non-reference P", |c| c.rate.non_reference_p = true, |_| {}),
        case(
            "zero reorder delay",
            |c| c.rate.zero_reorder_delay = true,
            |s| check_timing(&s.packets, true),
        ),
        case(
            "chroma QP offsets",
            |c| {
                c.rate.cb_qp_offset = 3;
                c.rate.cr_qp_offset = -3;
            },
            |s| assert_ne!(s.pps.len(), 0),
        ),
        case(
            "delta map",
            |c| {
                c.rate.mode = RateMode::ConstantQp;
                c.rate.constant_qp = Qp::all(30);
                c.rate.qp_map = QpMap::Delta;
            },
            |s| assert!(s.reports[1..].iter().all(|r| r.average_qp < 30)),
        )
        .each(|_| PictureOptions {
            qp_map: Some(
                (0..BLOCKS)
                    .map(|i| if i % 40 < 20 { -20 } else { 0 })
                    .collect(),
            ),
            ..Default::default()
        }),
        case(
            "QP limits before the map",
            |c| {
                c.rate.qp_map = QpMap::Delta;
                c.rate.min_qp = Some(Qp::all(30));
                c.rate.max_qp = Some(Qp::all(31));
            },
            |s| assert!(s.reports.iter().all(|r| r.average_qp < 30)),
        )
        .since(ApiVersion::V13_1)
        .each(|_| PictureOptions {
            qp_map: Some(vec![-10; BLOCKS]),
            min_qp_before_map: true,
            max_qp_before_map: true,
            ..Default::default()
        }),
        case(
            "emphasis map",
            |c| {
                c.rate.qp_map = QpMap::Emphasis;
                c.rate.spatial_aq = false;
                c.rate.temporal_aq = false;
            },
            |_| {},
        )
        .each(|_| PictureOptions {
            qp_map: Some((0..BLOCKS).map(|i| (i % 6) as i8).collect()),
            ..Default::default()
        }),
    ]
}

fn structure_cases() -> Vec<Case> {
    vec![
        case(
            "GOP",
            |c| c.set_gop(6),
            |s| assert_eq!(s.kinds(), "DPPPPP".repeat(4)),
        ),
        case(
            "open I pictures",
            |c| {
                c.structure.gop_length = 6;
                c.structure.idr_period = 12;
            },
            |s| assert_eq!(s.kinds(), "DPPPPPIPPPPP".repeat(2)),
        ),
        case(
            "intra only",
            |c| {
                c.structure.anchor_distance = 0;
            },
            |s| assert!(!s.kinds().contains(['P', 'B']), "{}", s.kinds()),
        ),
        case(
            "B 1",
            |c| b_pictures(c, 1, BReference::Disabled),
            |s| {
                check_timing(&s.packets, false);
                assert!(s.kinds().starts_with("DPBPB"), "{}", s.kinds());
            },
        )
        .quality(),
        case(
            "B 2 middle",
            |c| b_pictures(c, 2, BReference::Middle),
            |s| check_timing(&s.packets, false),
        )
        .quality(),
        case(
            "B 3 each",
            |c| b_pictures(c, 3, BReference::Each),
            |s| check_timing(&s.packets, false),
        )
        .quality(),
        case(
            "B 3 middle",
            |c| b_pictures(c, 3, BReference::Middle),
            |s| check_timing(&s.packets, false),
        )
        .quality(),
        case(
            "B 7 middle",
            |c| b_pictures(c, 7, BReference::Middle),
            |s| check_timing(&s.packets, false),
        )
        .quality(),
        case(
            "B 7 each",
            |c| b_pictures(c, 7, BReference::Each),
            |s| check_timing(&s.packets, false),
        )
        .quality(),
        case(
            "B with lookahead",
            |c| {
                b_pictures(c, 4, BReference::Middle);
                c.rate.lookahead = Some(16);
                c.rate.adaptive_b = true;
            },
            |s| check_timing(&s.packets, false),
        )
        .quality(),
        case(
            "hierarchical B",
            |c| {
                b_pictures(c, 3, BReference::Disabled);
                c.structure.hierarchical_b = true;
            },
            |s| check_timing(&s.packets, false),
        )
        .quality(),
        case(
            "temporal filter",
            |c| {
                b_pictures(c, 4, BReference::Middle);
                c.structure.temporal_filter = TemporalFilter::Level4;
            },
            |s| check_timing(&s.packets, false),
        )
        .quality()
        .since(ApiVersion::V13_0),
        case(
            "references",
            |c| {
                c.structure.max_references = 4;
                c.structure.references_l0 = 2;
            },
            |_| {},
        ),
        case(
            "long-term reference",
            |c| {
                c.structure.long_term = Some(LongTerm {
                    frames: 2,
                    automatic: false,
                });
            },
            |s| {
                assert_eq!(s.reports[3].long_term, Some(1));
                assert_eq!(s.reports[8].long_term_used, 2);
            },
        )
        .each(|n| PictureOptions {
            mark_long_term: (n == 3).then_some(1),
            use_long_term: (n == 8).then_some(2),
            ..Default::default()
        }),
        case(
            "periodic intra refresh",
            |c| {
                c.set_gop(INFINITE);
                c.structure.intra_refresh = Some(IntraRefresh {
                    period: 10,
                    duration: 5,
                });
                c.structure.single_slice_intra_refresh = true;
                c.headers.recovery_point = true;
            },
            |s| {
                assert!(s.slices().iter().all(|&n| n == 1));
                assert_eq!(s.count(5).iter().sum::<usize>(), 1);
                assert!(s.has_sei(6));
            },
        ),
        case(
            "intra refresh on request",
            |c| {
                c.set_gop(INFINITE);
                c.structure.intra_refresh = Some(IntraRefresh {
                    period: 1000,
                    duration: 5,
                });
                c.headers.recovery_point = true;
            },
            |s| assert!(s.sei(7).iter().any(|m| m.0 == 6)),
        )
        .each(|n| PictureOptions {
            intra_refresh: (n == 7).then_some(5),
            ..Default::default()
        }),
        case(
            "temporal layers",
            |c| {
                c.structure.temporal_svc = true;
                c.structure.hierarchical_p = true;
                c.structure.temporal_layers = 3;
                c.structure.max_temporal_layers = 3;
                c.structure.max_references = 4;
                c.headers.scalability_info = true;
            },
            |s| {
                assert_eq!(s.reports.iter().map(|r| r.temporal_layer).max(), Some(2));
                assert!(s.count(14).iter().all(|&n| n > 0));
                assert!(s.has_sei(24));
            },
        ),
        case(
            "temporal layers without prefix",
            |c| {
                c.structure.temporal_svc = true;
                c.structure.hierarchical_p = true;
                c.structure.temporal_layers = 2;
                c.structure.max_temporal_layers = 2;
                c.structure.max_references = 4;
                c.headers.omit_svc_prefix = true;
            },
            |s| assert!(s.count(14).iter().all(|&n| n == 0)),
        ),
        case(
            "weighted prediction",
            |c| c.structure.weighted_prediction = true,
            |s| {
                // A second picture parameter set switches it per picture.
                let sets = &s.packets[0].stream.codec.init_data;
                assert_eq!(nal::split_annex_b(sets).unwrap().len(), 3);
            },
        ),
        case(
            "manual types",
            |c| c.structure.manual_types = true,
            |s| {
                assert_eq!(s.kinds(), "DPPPPPPPPPPPDPPPPPPPPPPP");
            },
        )
        .each(|n| PictureOptions {
            manual: Some(Manual {
                kind: if n % 12 == 0 {
                    PictureKind::Idr
                } else {
                    PictureKind::P
                },
                order: (n % 12 * 2) as u32,
                reference: true,
            }),
            ..Default::default()
        }),
        case(
            "forced pictures",
            |c| c.set_gop(INFINITE),
            |s| {
                assert_eq!(s.kinds(), "DPPIPPDPPPPPPPPPPPPPPPPP");
            },
        )
        .each(|n| PictureOptions {
            force: match n {
                3 => Some(Force::Intra),
                6 => Some(Force::Idr),
                _ => None,
            },
            ..Default::default()
        }),
        case("reference distance", |_| {}, |_| {})
            .since(ApiVersion::V13_1)
            .each(|n| PictureOptions {
                reference_distance: i32::from(n > 0),
                ..Default::default()
            }),
    ]
}

fn coding_cases() -> Vec<Case> {
    vec![
        case(
            "Baseline",
            |c| {
                c.profile = Profile::Baseline;
                c.coding.entropy = Entropy::Cavlc;
                c.coding.adaptive_transform = AdaptiveTransform::Disabled;
            },
            |s| {
                assert_eq!(s.sps[1], 66);
                assert!(!s.cabac());
            },
        ),
        case(
            "Main",
            |c| {
                c.profile = Profile::Main;
                c.coding.entropy = Entropy::Cabac;
            },
            |s| {
                assert_eq!(s.sps[1], 77);
                assert!(s.cabac());
            },
        ),
        case(
            "High",
            |c| c.profile = Profile::High,
            |s| assert_eq!(s.sps[1], 100),
        ),
        case(
            "Constrained High",
            |c| c.profile = Profile::ConstrainedHigh,
            |s| {
                assert_eq!((s.sps[1], s.sps[2] & 0x0c), (100, 0x0c));
            },
        ),
        case(
            "CAVLC in High",
            |c| c.coding.entropy = Entropy::Cavlc,
            |s| assert!(!s.cabac()),
        ),
        case(
            "level",
            |c| c.level = Some(41),
            |s| assert_eq!(s.sps[3], 41),
        ),
        case(
            "8×8 transform",
            |c| c.coding.adaptive_transform = AdaptiveTransform::Enabled,
            |_| {},
        ),
        case(
            "no deblocking",
            |c| c.coding.deblocking = Deblocking::Off,
            |_| {},
        ),
        case(
            "deblocking inside slices",
            |c| {
                c.coding.deblocking = Deblocking::InsideSlices;
                c.coding.slices = Slices::Count(4);
            },
            |s| assert!(s.slices().iter().all(|&n| n == 4)),
        ),
        case(
            "slice rows",
            |c| c.coding.slices = Slices::Rows(6),
            |s| assert!(s.slices().iter().all(|&n| n == 4)),
        ),
        case(
            "slice blocks",
            |c| c.coding.slices = Slices::Blocks(400),
            |s| assert!(s.slices().iter().all(|&n| n == 3)),
        ),
        case(
            "slice count per picture",
            |c| c.coding.slices = Slices::Count(2),
            |s| {
                assert_eq!(s.slices()[4], 2);
                assert_eq!(s.slices()[5], 5);
            },
        )
        .each(|n| PictureOptions {
            slices: (n >= 5).then_some(Slices::Count(5)),
            ..Default::default()
        }),
        case(
            "intra slice",
            |c| {
                c.coding.slices = Slices::Count(4);
                c.motion_statistics = true;
            },
            |s| {
                assert!(s.reports[9].intra_blocks >= 200);
                assert_eq!(
                    s.reports[9].intra_blocks + s.reports[9].inter_blocks,
                    BLOCKS as u32
                );
            },
        )
        .each(|n| PictureOptions {
            intra_slices: if n == 9 { vec![1] } else { vec![] },
            ..Default::default()
        }),
        case(
            "constrained pictures",
            |c| {
                c.coding.constrained_encoding = true;
                c.coding.slices = Slices::Count(4);
            },
            |_| {},
        )
        .each(|n| PictureOptions {
            constrained: n % 2 == 1,
            ..Default::default()
        }),
        case(
            "constrained intra",
            |c| c.coding.constrained_intra = true,
            |_| {},
        ),
        case(
            "motion precision",
            |c| c.coding.motion_precision = MotionPrecision::Full,
            |_| {},
        ),
        case(
            "direct modes",
            |c| {
                b_pictures(c, 2, BReference::Disabled);
                c.coding.direct = DirectMode::Temporal;
            },
            |_| {},
        )
        .quality(),
        case(
            "row statistics",
            |c| c.statistics = Statistics::Rows,
            |s| {
                for (packet, report) in s.packets.iter().zip(&s.reports) {
                    assert_eq!(report.statistics.len(), 23);
                    let bits: u32 = report.statistics.iter().map(|r| r.bits).sum();
                    assert!(bits > 0 && bits as usize <= packet.data.len() * 8 + 512);
                }
            },
        ),
        case(
            "motion statistics",
            |c| c.motion_statistics = true,
            |s| {
                for report in &s.reports {
                    assert_eq!(report.intra_blocks + report.inter_blocks, BLOCKS as u32);
                }
            },
        ),
        case(
            "motion hints",
            |c| {
                c.motion_hints = Some([
                    HintCounts {
                        b16x16: 1,
                        ..Default::default()
                    },
                    HintCounts::default(),
                ]);
            },
            |_| {},
        )
        .each(|n| PictureOptions {
            motion_hints: (n > 0).then(|| MotionHints {
                counts: [
                    HintCounts {
                        b16x16: 1,
                        ..Default::default()
                    },
                    HintCounts::default(),
                ],
                hints: vec![
                    MotionHint {
                        x: 3,
                        y: 1,
                        last_of_part: true,
                        last_of_block: true,
                        ..Default::default()
                    };
                    BLOCKS
                ],
                distance: [1, 0],
            }),
            ..Default::default()
        }),
    ]
}

fn header_cases() -> Vec<Case> {
    vec![
        case(
            "colour description",
            |c| {
                c.vui.color = Some(ColorTags {
                    full_range: true,
                    ..ColorTags::BT709
                });
            },
            |s| {
                let info = BaselineInfo::read(&s.sps).unwrap();
                assert_eq!(
                    info.color,
                    Some(ColorTags {
                        full_range: true,
                        ..ColorTags::BT709
                    })
                );
            },
        ),
        case(
            "other VUI fields",
            |c| {
                c.vui.overscan = Some(true);
                c.vui.chroma_location = Some((1, 1));
                c.vui.bitstream_restriction = true;
                c.vui.timing = Some((1, 100));
            },
            |s| {
                assert_eq!(
                    BaselineInfo::read(&s.sps).unwrap().interval,
                    TimeBase::new(1, 50)
                )
            },
        ),
        case(
            "repeated parameter sets",
            |c| {
                c.set_gop(8);
                c.headers.repeat_parameter_sets = true;
            },
            |s| assert_eq!(s.count(7).iter().sum::<usize>(), 3),
        ),
        case(
            "parameter sets on request",
            |c| c.set_gop(INFINITE),
            |s| {
                assert_eq!((s.count(7)[4], s.count(7)[5]), (0, 1));
            },
        )
        .each(|n| PictureOptions {
            parameter_sets: n == 5,
            force: (n == 5).then_some(Force::Idr),
            ..Default::default()
        }),
        case(
            "parameter set numbers",
            |c| {
                c.headers.sps_id = 3;
                c.headers.pps_id = 5;
            },
            |s| {
                let raw = nal::unescape(&s.pps[1..]).unwrap();
                let mut bits = BitReader::new(&raw);
                assert_eq!((bits.ue().unwrap(), bits.ue().unwrap()), (5, 3));
            },
        ),
        case(
            "access unit delimiter",
            |c| c.headers.access_unit_delimiter = true,
            |s| {
                assert!(s.units.iter().all(|p| p[0][0] & 31 == 9));
            },
        ),
        case(
            "timing messages",
            |c| {
                c.headers.buffering_period = true;
                c.headers.picture_timing = true;
            },
            |s| assert!(s.has_sei(0) && s.has_sei(1)),
        ),
        case(
            "time code",
            |c| {
                c.headers.picture_timing = true;
                c.headers.time_code = true;
            },
            |s| {
                assert!(
                    s.sei(2).iter().find(|m| m.0 == 1).unwrap().1.len()
                        > s.sei(3).iter().find(|m| m.0 == 1).unwrap().1.len()
                )
            },
        )
        .each(|n| PictureOptions {
            time_code: (n == 2).then_some(TimeCode {
                display: DisplayStructure::Frame,
                clocks: [Clock {
                    hours: 1,
                    minutes: 2,
                    seconds: 3,
                    frame: 4,
                    ..Default::default()
                }; 3],
            }),
            ..Default::default()
        }),
        case(
            "frame packing",
            |c| c.headers.frame_packing = FramePacking::SideBySide,
            |s| assert!(s.has_sei(45)),
        ),
        case(
            "variable frame rate",
            |c| c.headers.variable_frame_rate = true,
            |_| {},
        ),
        case(
            "filler data",
            |c| {
                c.rate.mode = RateMode::Constant;
                c.rate.bitrate = 40_000_000;
                c.rate.vbv_size = 40_000_000 / 60;
                c.headers.filler = true;
                c.rate.min_qp = Some(Qp::all(40));
            },
            |s| assert!(s.count(12).iter().sum::<usize>() > 0),
        ),
        case(
            "own SEI message",
            |_| {},
            |s| {
                let payload: Vec<u8> = (0..300).map(|i| (i % 4 == 0) as u8).collect();
                assert!(s.sei(4).contains(&(5, payload)));
                assert!(!s.has_sei(6));
            },
        )
        .each(|n| PictureOptions {
            sei: if n == 4 {
                vec![Sei {
                    kind: 5,
                    payload: (0..300).map(|i| (i % 4 == 0) as u8).collect(),
                }]
            } else {
                vec![]
            },
            ..Default::default()
        }),
        case(
            "own SEI message on a B picture",
            |c| b_pictures(c, 3, BReference::Middle),
            |s| {
                for (i, report) in s.reports.iter().enumerate() {
                    assert!(
                        s.sei(i).contains(&(5, vec![report.picture as u8 + 1; 20])),
                        "{i} {}",
                        report.picture
                    );
                }
            },
        )
        .quality()
        .each(|n| PictureOptions {
            sei: vec![Sei {
                kind: 5,
                payload: vec![n as u8 + 1; 20],
            }],
            ..Default::default()
        }),
    ]
}

/// Run cases and report all failures together.
fn try_all(cases: &[Case]) {
    let device = device();
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    let mut failures = Vec::new();
    for api in ApiVersion::ALL {
        for case in cases {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let nvenc = Nvenc::open_with(device.clone(), api).unwrap();
                let mut config = nvenc
                    .preset(Preset::P4, case.tuning, PixelFormat::Nv12)
                    .unwrap();
                config.rate.bitrate = 8_000_000;
                config.rate.max_bitrate = 12_000_000;
                (case.edit)(&mut config);
                let encoder = nvenc.encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60));
                let mut picture = |n| Picture {
                    options: (case.options)(n),
                    ..nv12(&mut pool, n)
                };
                if api < case.since {
                    let error = match encoder {
                        Err(error) => error,
                        Ok(mut encoder) => {
                            match (0..2).find_map(|n| encoder.send(picture(n)).err()) {
                                Some(wmedia_core::SubmitError::Failed(_, error)) => error,
                                other => panic!("accepted on {api}: {other:?}"),
                            }
                        }
                    };
                    assert!(
                        matches!(error, Error::NeedsNewerApi { needs, using, .. } if needs == case.since && using == api)
                    );
                    return;
                }
                let mut encoder = encoder.unwrap_or_else(|e| panic!("{e}"));
                let (packets, reports) = run(&mut encoder, COUNT, picture);
                let error = luma_error(&decode(stream(&packets), "nv12"), COUNT);
                assert!(error < 400.0, "decoded error {error}");
                (case.check)(&Seen::new(packets, reports));
            }));
            if outcome.is_err() {
                failures.push(format!("{api} {}", case.name));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn rate_control_settings() {
    try_all(&rate_cases());
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn structure_settings() {
    try_all(&structure_cases());
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn coding_settings() {
    try_all(&coding_cases());
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn header_settings() {
    try_all(&header_cases());
}
