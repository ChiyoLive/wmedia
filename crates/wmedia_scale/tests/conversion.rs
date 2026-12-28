//! Public API tests for the CPU converter.
use wmedia_core::PixelFormat::{Bgra, Nv12 as N, Rgba as R, Yuv420p as I};
use wmedia_core::{
    AnyFrame, ColorTags, FramePool, Nv12, PixelFormat, Plane, PlaneMut, Rgba, TimeBase, Timestamp,
    Video, Yuv420p,
};
use wmedia_scale::{Alpha, Error, Image, Options, Plan, Side, Source};

const HD: ColorTags = ColorTags::BT709;
const SD: ColorTags = ColorTags::BT601_525;
const RGB: ColorTags = ColorTags {
    matrix: 0,
    full_range: true,
    ..HD
};
const FORMATS: [PixelFormat; 4] = [I, N, R, Bgra];

fn size(w: u32, h: u32) -> Video {
    Video::new(w, h).unwrap()
}
fn p(data: &[u8], stride: usize) -> Plane<'_> {
    Plane { data, stride }
}
fn q(data: &mut [u8], stride: usize) -> PlaneMut<'_> {
    PlaneMut { data, stride }
}
fn discard() -> Options {
    Options {
        alpha: Alpha::Discard,
        ..Default::default()
    }
}

#[test]
fn s1_odd_layout_short_strides_offsets_and_sentinels() {
    let s = size(5, 3);
    let a = Image::new(s, I);
    let b = Image::new(s, N);
    let pack = Plan::new(a, b, Options::default()).unwrap();
    let split = Plan::new(b, a, Options::default()).unwrap();
    assert_eq!(pack.output().color, None);
    for pad in [0, 137, 255] {
        let mut y = [pad; 21];
        y[..5].fill(29);
        y[8..13].fill(33);
        y[16..].fill(57);
        let u = [10, 20, 30, pad, pad, 40, 50, 60];
        let v = [110, 120, 130, pad, 140, 150, 160];
        let mut yy = [201; 23];
        let mut uv = [201; 16];
        pack.convert(
            &[p(&y, 8), p(&u, 5), p(&v, 4)],
            &mut [q(&mut yy[1..22], 8), q(&mut uv[1..15], 8)],
        )
        .unwrap();
        assert_eq!(
            uv,
            [
                201, 10, 110, 20, 120, 30, 130, 201, 201, 40, 140, 50, 150, 60, 160, 201
            ]
        );
        assert_eq!(yy[0], 201);
        assert_eq!(yy[22], 201);
        assert_eq!(yy[6..9], [201; 3]);
        assert_eq!(yy[14..17], [201; 3]);
        let (mut l, mut cb, mut cr) = ([0; 15], [0; 6], [0; 6]);
        split
            .convert(
                &[p(&yy[1..], 8), p(&uv[1..], 8)],
                &mut [q(&mut l, 5), q(&mut cb, 3), q(&mut cr, 3)],
            )
            .unwrap();
        assert_eq!(l, [[29; 5], [33; 5], [57; 5]].concat().as_slice());
        assert_eq!(cb, [10, 20, 30, 40, 50, 60]);
        assert_eq!(cr, [110, 120, 130, 140, 150, 160]);
    }
}

fn planes(i: Image) -> Vec<Vec<u8>> {
    (0..i.format.planes())
        .map(|n| {
            let (w, h) = i.format.shape(i.size, n).unwrap();
            vec![0; w * h]
        })
        .collect()
}
fn apply(plan: &Plan, src: &[Plane<'_>]) -> Vec<Vec<u8>> {
    let dest = plan.output();
    let mut data = planes(dest);
    let mut views: Vec<_> = data
        .iter_mut()
        .enumerate()
        .map(|(i, d)| q(d, dest.format.shape(dest.size, i).unwrap().0))
        .collect();
    plan.convert(src, &mut views).unwrap();
    data
}
fn borrow(i: Image, data: &[Vec<u8>]) -> Vec<Plane<'_>> {
    data.iter()
        .enumerate()
        .map(|(n, d)| p(d, i.format.shape(i.size, n).unwrap().0))
        .collect()
}

#[test]
fn s2_independent_color_patches_and_inverse() {
    let colors = [
        [0, 0, 0],
        [255, 255, 255],
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
    ];
    let bt601 = [
        [16, 128, 128],
        [235, 128, 128],
        [81, 90, 240],
        [145, 54, 34],
        [41, 240, 110],
    ];
    let bt709 = [
        [16, 128, 128],
        [235, 128, 128],
        [63, 102, 240],
        [173, 42, 26],
        [32, 240, 118],
    ];
    for (tags, refs, kr, kb) in [(SD, bt601, 0.299, 0.114), (HD, bt709, 0.2126, 0.0722)] {
        for packed in [R, Bgra] {
            for fmt in [I, N] {
                let src = Image::new(size(2, 2), packed);
                let dst = Image::new(src.size, fmt).with_color(tags);
                let fwd = Plan::new(src, dst, discard()).unwrap();
                let inv = Plan::new(dst, src, Options::default()).unwrap();
                assert_eq!(
                    inv.output().color,
                    Some(ColorTags {
                        matrix: 0,
                        full_range: true,
                        ..tags
                    })
                );
                for ([r, g, b], want) in colors.into_iter().zip(refs) {
                    let bytes = if packed == R {
                        [r, g, b, 255]
                    } else {
                        [b, g, r, 255]
                    }
                    .repeat(4);
                    let yuv = apply(&fwd, &[p(&bytes, 8)]);
                    let y = yuv[0][0];
                    assert_eq!(yuv[0], vec![y; 4]);
                    let u = yuv[1][0];
                    let v = *yuv.last().unwrap().last().unwrap();
                    for (a, b) in [y, u, v].into_iter().zip(want) {
                        assert!(a.abs_diff(b) <= 1);
                    }
                    let y = (y as f64 - 16.) * 255. / 219.;
                    let red = y + (v as f64 - 128.) * (1. - kr) * 255. / 112.;
                    let blue = y + (u as f64 - 128.) * (1. - kb) * 255. / 112.;
                    let green = (y - red * kr - blue * kb) / (1. - kr - kb);
                    let mut expect = [red, green, blue, 255.].map(|n| n.round() as u8);
                    if packed == Bgra {
                        expect.swap(0, 2);
                    }
                    let out = apply(&inv, &borrow(dst, &yuv));
                    for (a, b) in out[0].iter().zip(expect.repeat(4)) {
                        assert!(a.abs_diff(b) <= 1);
                    }
                }
            }
        }
    }
}

#[test]
fn s2_full_range_gray_and_chroma_phase() {
    let s = size(256, 1);
    let dst = Image::new(s, N).with_color(ColorTags {
        full_range: true,
        ..HD
    });
    let plan = Plan::new(Image::new(s, R), dst, discard()).unwrap();
    let data: Vec<_> = (0..=255).flat_map(|n| [n, n, n, 255]).collect();
    let out = apply(&plan, &[p(&data, 1024)]);
    assert_eq!(out[0], (0..=255).collect::<Vec<_>>());
    assert_eq!(out[1], vec![128; 256]);
    let src = Image {
        size: size(4, 1),
        ..dst
    };
    let inverse = Plan::new(src, Image::new(src.size, R), Options::default()).unwrap();
    let out = apply(&inverse, &[p(&[128; 4], 4), p(&[96, 128, 160, 128], 4)]);
    for (rgba, u) in out[0].as_chunks::<4>().0.iter().zip([-32., -16., 16., 32.]) {
        assert_eq!(rgba[0], 128);
        assert_eq!(rgba[2], (128.0_f64 + u * 1.8556).round() as u8);
        assert_eq!(rgba[3], 255);
    }
}

#[test]
fn s3_all_pairs_preserve_uniform_samples_on_odd_and_even_edges() {
    for src in FORMATS {
        for dst in FORMATS {
            for (a, b) in [
                (size(1, 1), size(1, 1)),
                (size(5, 4), size(5, 4)),
                (size(3, 2), size(7, 5)),
                (size(7, 5), size(3, 2)),
            ] {
                let image = |s, f: PixelFormat| {
                    Image::new(s, f).with_color(if f.chroma().is_some() { HD } else { RGB })
                };
                let samples = |img: Image| {
                    let mut data = planes(img);
                    if img.format.chroma().is_some() {
                        data[0].fill(235);
                        for c in &mut data[1..] {
                            c.fill(128);
                        }
                    } else {
                        data[0].fill(255);
                    }
                    data
                };
                let (i, o) = (image(a, src), image(b, dst));
                let plan = Plan::new(i, o, discard()).unwrap();
                assert_eq!(plan.passthrough(), i == o);
                assert_eq!(apply(&plan, &borrow(i, &samples(i))), samples(o));
            }
        }
    }
}

#[test]
fn s3_centers_and_straight_alpha() {
    let src = Image::new(size(2, 2), R);
    let dst = Image::new(size(1, 1), R);
    let shrink = Plan::new(src, dst, Options::default()).unwrap();
    let ramp: Vec<_> = [0, 64, 128, 192]
        .into_iter()
        .flat_map(|n| [n, n, n, 255])
        .collect();
    assert_eq!(apply(&shrink, &[p(&ramp, 8)])[0], [96, 96, 96, 255]);
    let pair = [255, 0, 0, 0, 0, 0, 255, 255].repeat(2);
    assert_eq!(apply(&shrink, &[p(&pair, 8)])[0], [0, 0, 255, 128]);
    assert_eq!(
        apply(&shrink, &[p(&[99, 15, 80, 0].repeat(4), 8)])[0],
        [0; 4]
    );
    let swap = Plan::new(src, Image::new(src.size, Bgra), Options::default()).unwrap();
    assert_eq!(
        apply(&swap, &[p(&pair, 8)])[0],
        [0, 0, 255, 0, 255, 0, 0, 255].repeat(2)
    );
    let enlarge = Plan::new(src, Image::new(size(5, 3), Bgra), Options::default()).unwrap();
    let pixels = apply(&enlarge, &[p(&ramp, 8)]);
    for (at, v) in [(0, 0), (4, 64), (7, 96), (10, 128), (14, 192)] {
        assert_eq!(pixels[0][at * 4..at * 4 + 4], [v, v, v, 255]);
    }
}

#[test]
fn s3_hd_stride_and_phase_match_independent_reference() {
    let src = Image::new(size(1920, 1080), N).with_color(HD);
    let dst = Image::new(size(640, 360), R);
    let plan = Plan::new(src, dst, Options::default()).unwrap();
    assert!(plan.workspace_bytes() < 640 * 360);
    let pattern = |w: usize, h: usize| {
        (0..2048 * h)
            .map(|at| {
                if at % 2048 < w {
                    (at % 2048 * 17 + at / 2048 * 11) as u8
                } else {
                    17
                }
            })
            .collect::<Vec<_>>()
    };
    let y = pattern(1920, 1080);
    let uv = pattern(1920, 540);
    let mut total = 0u64;
    let mut peak = 0;
    let mut out = vec![0; 640 * 360 * 4];
    for (n, rgba) in out.chunks_mut(4).enumerate() {
        let (x, y0) = (3 * (n % 640) + 1, 3 * (n / 640) + 1);
        let chroma = |c| {
            let (cx, cy) = (x as f64 / 2. - 0.25, y0 as f64 / 2. - 0.25);
            let (u, v) = (cx as usize, cy as usize);
            let at = |i: usize, j: usize| uv[(v + j) * 2048 + 2 * (u + i) + c] as f64;
            let (a, b) = (cx.fract(), cy.fract());
            (1. - b) * ((1. - a) * at(0, 0) + a * at(1, 0))
                + b * ((1. - a) * at(0, 1) + a * at(1, 1))
        };
        let l = (y[y0 * 2048 + x] as f64 - 16.) * 255. / 219.;
        let r = l + (chroma(1) - 128.) * 255. * 0.7874 / 112.;
        let b = l + (chroma(0) - 128.) * 255. * 0.9278 / 112.;
        let g = (l - 0.2126 * r - 0.0722 * b) / 0.7152;
        rgba.copy_from_slice(&[r, g, b, 255.].map(|v| v.round() as u8));
    }
    let reference = out.clone();
    for pad in [0, 255] {
        out.fill(pad);
        plan.convert(&[p(&y, 2048), p(&uv, 2048)], &mut [q(&mut out, 2560)])
            .unwrap();
        for (a, b) in out.iter().zip(&reference) {
            let err = a.abs_diff(*b);
            total += err as u64;
            peak = peak.max(err);
        }
    }
    println!(
        "HD NV12 to RGBA max {peak}, mean {:.7}",
        total as f64 / (2 * out.len()) as f64
    );
    assert!(peak <= 1);
}

#[test]
fn s4_pool_and_dynamic_frames_keep_metadata_and_independent_slots() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Plan>();
    let s = size(5, 3);
    let src = Image::new(s, R).with_color(RGB);
    let dst = Image::new(s, I).with_color(HD);
    let plan = Plan::new(src, dst, discard()).unwrap();
    let mut input = FramePool::<Rgba>::new(s, 1).unwrap();
    let mut output = FramePool::<Yuv420p>::new(s, 2).unwrap();
    let mut writer = input.try_acquire().unwrap();
    writer.plane_mut(0).unwrap().0.fill(255);
    let mut frame = writer.freeze();
    frame.color = Some(RGB);
    frame.pts = Some(Timestamp {
        ticks: -17,
        time_base: TimeBase::new(1001, 30000).unwrap(),
    });
    frame.damaged = true;
    let first = plan.frame(&frame, output.try_acquire().unwrap()).unwrap();
    assert_eq!(first.color, Some(HD));
    assert_eq!(first.pts, frame.pts);
    assert!(first.damaged);
    let mut held = AnyFrame::from(frame);
    held.color = Some(ColorTags { transfer: 9, ..RGB });
    assert!(matches!(
        plan.frame(&held, output.try_acquire().unwrap()),
        Err(Error::Changed(Side::Input, _))
    ));
    held.color = None;
    assert!(
        plan.frame(&held, output.try_acquire().unwrap())
            .unwrap()
            .damaged
    );
    let second = Source::new(src, &[p(&[0; 60], 20)]).unwrap();
    let second = plan.frame(second, output.try_acquire().unwrap()).unwrap();
    assert!(output.try_acquire().is_none());
    assert!(!second.damaged);
    assert_eq!(first.view().plane(0).unwrap().data[0], 235);
    assert_eq!(second.view().plane(0).unwrap().data[0], 16);
    let mut wrong = FramePool::<Nv12>::new(s, 1).unwrap();
    assert!(matches!(
        plan.frame(&held, wrong.try_acquire().unwrap()),
        Err(Error::Changed(Side::Output, _))
    ));
}

#[test]
fn s5_reject_all_bad_planes_before_writes_and_recover() {
    let (i, n) = (Image::new(size(5, 3), I), Image::new(size(5, 3), N));
    let plan = Plan::new(i, n, Options::default()).unwrap();
    let mut l = [11; 21];
    let mut uv = [12; 14];
    let mut src = [p(&[32; 21], 8), p(&[128; 8], 5), p(&[128; 6], 4)];
    let mut run = |s: &[Plane<'_>], stride: usize, len: usize| {
        plan.convert(s, &mut [q(&mut l, 8), q(&mut uv[..len], stride)])
    };
    assert_eq!(run(&src, 8, 14), Err(Error::Length(Side::Input, 2)));
    assert_eq!(run(&src[..2], 8, 14), Err(Error::Planes(Side::Input, I, 2)));
    src[2] = p(&[128; 7], 4);
    assert_eq!(run(&src, 8, 13), Err(Error::Length(Side::Output, 1)));
    assert_eq!(run(&src, 5, 14), Err(Error::Stride(Side::Output, 1)));
    assert_eq!(
        run(&src, usize::MAX, 14),
        Err(Error::Overflow(Side::Output, 1))
    );
    assert_eq!(l, [11; 21]);
    assert_eq!(uv, [12; 14]);
    plan.convert(&src, &mut [q(&mut l, 8), q(&mut uv, 8)])
        .unwrap();
    assert_eq!((l[0], uv[13]), (32, 128));
}

#[test]
fn s5_reject_invalid_plans() {
    assert!(Video::new(0, 2).is_none());
    let s = size(3, 3);
    let r = Image::new(s, R);
    let i = Image::new(s, I);
    let error = |a, b, opts| Plan::new(a, b, opts).err().unwrap();
    let huge = size(u32::MAX, u32::MAX);
    assert_eq!(
        error(Image::new(huge, R), r, discard()),
        Error::Dimensions(huge)
    );
    assert_eq!(
        error(Image::new(s, PixelFormat::P010), i, discard()),
        Error::Unsupported(PixelFormat::P010)
    );
    assert_eq!(error(i, r, discard()), Error::MissingColor);
    assert_eq!(
        error(r, i.with_color(HD), Options::default()),
        Error::Alpha(Alpha::Preserve)
    );
    let premul = Options {
        alpha: Alpha::Premultiplied,
        ..Default::default()
    };
    assert_eq!(error(r, r, premul), Error::Alpha(Alpha::Premultiplied));
    assert_eq!(
        error(i.with_color(HD), i.with_color(SD), discard()),
        Error::ColorChange
    );
    assert_eq!(
        error(r.with_color(RGB), i.with_color(SD), discard()),
        Error::ColorChange
    );
    let invalid = ColorTags { matrix: 14, ..HD };
    assert_eq!(
        error(i.with_color(invalid), r, discard()),
        Error::Color(invalid)
    );
    assert_eq!(
        error(i.with_color(HD), r.with_color(HD), discard()),
        Error::Color(HD)
    );
}

#[test]
fn s7_yuy2_pairs_odd_rejection_and_guard_bytes() {
    use wmedia_scale::Yuy2Plan;
    let dst = Image::new(size(4, 2), R);
    assert!(matches!(
        Yuy2Plan::new(size(3, 2), HD, dst, Options::default()),
        Err(Error::OddWidth(_))
    ));
    let plan = Yuy2Plan::new(
        dst.size,
        ColorTags {
            full_range: true,
            ..HD
        },
        dst,
        Options::default(),
    )
    .unwrap();
    assert_eq!(plan.output().color, Some(RGB));
    let src = [
        70, 112, 90, 136, 110, 144, 130, 120, 249, 17, 0, 128, 127, 128, 190, 128, 255, 128,
    ];
    let mut out = [51; 35];
    assert_eq!(
        plan.convert(p(&src[..17], 10), q(&mut out, 19)),
        Err(Error::Length(Side::Input, 0))
    );
    assert_eq!(out, [51; 35]);
    plan.convert(p(&src, 10), q(&mut out, 19)).unwrap();
    assert_eq!(out[16..19], [51; 3]);
    let mut errors = Vec::new();
    for (x, (l, u, v)) in [
        (70., -16., 8.),
        (90., -8., 4.),
        (110., 8., -4.),
        (130., 16., -8.),
    ]
    .into_iter()
    .enumerate()
    {
        let red = l + 1.5748 * v;
        let blue = l + 1.8556 * u;
        let green = (l - 0.2126 * red - 0.0722 * blue) / 0.7152;
        for (c, n) in [red, green, blue, 255.0_f64].into_iter().enumerate() {
            errors.push(out[4 * x + c].abs_diff(n.round() as u8));
        }
    }
    for (x, n) in [0, 127, 190, 255].into_iter().enumerate() {
        assert_eq!(out[19 + 4 * x..23 + 4 * x], [n, n, n, 255]);
    }
    report("YUY2", &errors);
}

fn report(case: &str, errors: &[u8]) {
    let peak = *errors.iter().max().unwrap();
    let mean = errors.iter().map(|&v| v as usize).sum::<usize>() as f64 / errors.len() as f64;
    println!("{case} max {peak}, mean {mean:.7}");
    assert!(peak <= 1);
}

#[test]
fn s7_straight_yuva_preserves_hidden_colors_and_prevents_bleeding() {
    use wmedia_scale::Filter;
    let src = Image::new(size(3, 1), PixelFormat::Yuva420p).with_color(ColorTags {
        full_range: true,
        ..HD
    });
    let dst = Image::new(src.size, R);
    let planes = [
        p(&[255, 64, 64], 3),
        p(&[128; 2], 2),
        p(&[128; 2], 2),
        p(&[0, 128, 255], 3),
    ];
    let plan = Plan::new(src, dst, Options::default()).unwrap();
    assert_eq!(
        apply(&plan, &planes)[0],
        [255, 255, 255, 0, 64, 64, 64, 128, 64, 64, 64, 255]
    );
    for filter in [Filter::Bilinear, Filter::Bicubic] {
        let enlarged = Image::new(size(7, 3), Bgra);
        let plan = Plan::new(
            src,
            enlarged,
            Options {
                filter,
                ..Default::default()
            },
        )
        .unwrap();
        let out = apply(&plan, &planes);
        assert_eq!(out[0][..4], [0; 4]);
        assert_eq!(out[0][12..16], [64, 64, 64, 128]);
        for c in out[0].as_chunks::<4>().0 {
            assert_eq!(c[..3], [if c[3] == 0 { 0 } else { 64 }; 3]);
        }
    }
    let mut a = [1; 12];
    assert_eq!(
        plan.convert(&planes[..3], &mut [q(&mut a, 12)]),
        Err(Error::Planes(Side::Input, PixelFormat::Yuva420p, 3))
    );
    assert_eq!(a, [1; 12]);
    assert!(matches!(
        Plan::new(dst, src, discard()),
        Err(Error::Unsupported(PixelFormat::Yuva420p))
    ));
}

#[test]
fn s7_bt2020_color_bars() {
    let s = size(12, 2);
    let mut errors = Vec::new();
    let bars = [
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [0, 255, 255],
        [255, 0, 255],
        [255, 255, 0],
    ];
    let line: Vec<_> = bars
        .into_iter()
        .flat_map(|[r, g, b]| [r, g, b, 255].repeat(2))
        .collect();
    for full_range in [true, false] {
        let tags = ColorTags {
            full_range,
            ..ColorTags::BT2020
        };
        let src = Image::new(s, R);
        let dst = Image::new(s, N).with_color(tags);
        let plan = Plan::new(src, dst, discard()).unwrap();
        let yuv = apply(&plan, &[p(&line.repeat(2), 48)]);
        for (x, rgb) in bars.into_iter().enumerate() {
            let [r, g, b] = rgb.map(|n| n as f64 / 255.);
            let l = 0.2627 * r + 0.6780 * g + 0.0593 * b;
            let y = if full_range { 255. * l } else { 16. + 219. * l };
            let span = if full_range { 255. } else { 224. };
            let u = 128. + span * (b - l) / 1.8814;
            let v = 128. + span * (r - l) / 1.4746;
            for (got, want) in [yuv[0][2 * x], yuv[1][2 * x], yuv[1][2 * x + 1]]
                .into_iter()
                .zip([y, u, v])
            {
                errors.push(got.abs_diff(want.round() as u8));
            }
        }
        let inverse = Plan::new(dst, src, Options::default()).unwrap();
        assert_eq!(
            inverse.output().color,
            Some(ColorTags {
                matrix: 0,
                full_range: true,
                ..tags
            })
        );
    }
    report("BT.2020", &errors);
}

#[test]
fn s7_bicubic_matches_double_precision_piecewise_kernel() {
    use wmedia_scale::Filter;
    fn kernel(x: f64) -> f64 {
        let x = x.abs();
        if x <= 1. {
            1.5 * x.powi(3) - 2.5 * x * x + 1.
        } else if x < 2. {
            -0.5 * x.powi(3) + 2.5 * x * x - 4. * x + 2.
        } else {
            0.
        }
    }
    let mut errors = Vec::new();
    let ramp = [7, 156, 43, 90, 123, 209, 39, 0, 255, 78, 33, 129];
    let data: Vec<_> = ramp.into_iter().flat_map(|v| [v, v, v, 255]).collect();
    for (w, h) in [(17, 9), (2, 2), (3, 5)] {
        let src = Image::new(size(4, 3), R);
        let dst = Image::new(size(w, h), Bgra);
        let plan = Plan::new(
            src,
            dst,
            Options {
                filter: Filter::Bicubic,
                ..Default::default()
            },
        )
        .unwrap();
        let out = apply(&plan, &[p(&data, 16)]);
        for y in 0..h {
            for x in 0..w {
                let px = (x as f64 + 0.5) * 4. / w as f64 - 0.5;
                let py = (y as f64 + 0.5) * 3. / h as f64 - 0.5;
                let mut value = 0.;
                for j in -2isize..=4 {
                    for i in -2isize..=5 {
                        let k = (4 * j.clamp(0, 2) + i.clamp(0, 3)) as usize;
                        value += ramp[k] as f64 * kernel(px - i as f64) * kernel(py - j as f64);
                    }
                }
                let at = ((y * w + x) * 4) as usize;
                errors.push(out[0][at].abs_diff(value.round() as u8));
                assert_eq!(out[0][at + 3], 255);
            }
        }
    }
    report("bicubic", &errors);
}

#[test]
fn half_scale_rounds_once_across_blocks_and_tails() {
    for width in [2, 14, 16, 18, 30, 32, 34, 66] {
        let src = Image::new(size(2 * width, 12), I);
        let dst = Image::new(size(width, 6), I);
        let mut input = planes(src);
        for (n, plane) in input.iter_mut().enumerate() {
            for (k, byte) in plane.iter_mut().enumerate() {
                *byte = (k * 47 + n * 59 + k / 7) as u8;
            }
        }
        let plan = Plan::new(src, dst, Options::default()).unwrap();
        let output = apply(&plan, &borrow(src, &input));
        for (n, plane) in output.iter().enumerate() {
            let row = src.format.shape(src.size, n).unwrap().0;
            for (k, &value) in plane.iter().enumerate() {
                let at = k / (row / 2) * row * 2 + k % (row / 2) * 2;
                let total: u16 = [0, 1, row, row + 1]
                    .map(|d| u16::from(input[n][at + d]))
                    .iter()
                    .sum();
                assert_eq!(value, ((total + 2) / 4) as u8);
            }
        }
    }
}
