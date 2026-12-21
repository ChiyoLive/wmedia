//! Compare both function tables against direct pixel formulas, including
//! discontiguous rows and borders with no accessible byte after the last pixel.
#![cfg(not(target_arch = "wasm32"))]
use proptest::prelude::*;
use wmedia_core::Plane;
use wmedia_dsp::h264::{DspFns, Plane8, Sampling};

const SIDE: usize = 23;
const STRIDE: usize = 29;
const LEN: usize = STRIDE * (SIDE - 1) + SIDE;

fn view(data: &[u8], stride: usize, w: usize, h: usize) -> Plane8<'_> {
    Plane8::new(Plane { data, stride }, w, h).unwrap()
}

fn pixel(data: &[u8], x: i32, y: i32) -> i32 {
    let clamp = |i: i32| i.clamp(0, SIDE as i32 - 1) as usize;
    i32::from(data[clamp(y) * STRIDE + clamp(x)])
}

// Independent half-pel lattice. Compute diagonals as a 36-term dot product.
fn luma(data: &[u8], x: usize, y: usize) -> i32 {
    let (a, b) = ((x / 4) as i32, (y / 4) as i32);
    let taps = [1, -5, 20, 20, -5, 1];
    let half = |i: i32, j: i32| {
        let mut sum = 0;
        for (r, fy) in taps.iter().enumerate() {
            for (c, fx) in taps.iter().enumerate() {
                let weight = |phase, index, f| {
                    if phase == 2 {
                        f
                    } else if index == 2 + phase / 4 {
                        32
                    } else {
                        0
                    }
                };
                let w = weight(i, c as i32, *fx) * weight(j, r as i32, *fy);
                sum += w * pixel(data, a + c as i32 - 2, b + r as i32 - 2);
            }
        }
        ((sum + 512) >> 10).clamp(0, 255)
    };
    let (dx, dy) = ((x % 4) as i32, (y % 4) as i32);
    if dx % 2 == 0 && dy % 2 == 0 {
        return half(dx, dy);
    }
    let (first, second) = if dx % 2 != 0 && dy % 2 != 0 {
        (half(2, dy / 2 * 4), half(dx / 2 * 4, 2))
    } else {
        (half(dx & !1, dy & !1), half((dx + 1) & !1, (dy + 1) & !1))
    };
    (first + second + 1) / 2
}

fn chroma(data: &[u8], x: usize, y: usize) -> i32 {
    let (a, b) = ((x / 8) as i32, (y / 8) as i32);
    let (dx, dy) = ((x % 8) as i32, (y % 8) as i32);
    let p = pixel(data, a, b) * (8 - dx) * (8 - dy)
        + pixel(data, a + 1, b) * dx * (8 - dy)
        + pixel(data, a, b + 1) * (8 - dx) * dy
        + pixel(data, a + 1, b + 1) * dx * dy;
    (p + 32) / 64
}

#[test]
fn chroma_macroblock_matches_every_phase_including_short_last_row() {
    let data: Vec<_> = (0..LEN).map(|i| ((i * 31) ^ (i * i / 7)) as u8).collect();
    let reference = view(&data, STRIDE, SIDE, SIDE);
    for table in [DspFns::scalar(), DspFns::detect()] {
        for (x, y) in [(0, 0), (14, 14), (15, 15), (15, 7), (3, 15)] {
            for phase in 0..64 {
                let (a, b) = (x * 8 + phase % 8, y * 8 + phase / 8);
                let expected = std::array::from_fn(|k| {
                    std::array::from_fn(|i| {
                        chroma(
                            &data,
                            a + 8 * (4 * (k % 2) + i % 4),
                            b + 8 * (4 * (k / 2) + i / 4),
                        )
                    })
                });
                assert_eq!(table.chroma_8x8(reference, [a, b]), Some(expected));
            }
        }
        assert_eq!(table.chroma_8x8(reference, [16 * 8, 0]), None);
        assert_eq!(table.chroma_8x8(reference, [0, 16 * 8]), None);
    }
}

#[test]
fn chroma_dc_is_separate_and_only_ac_tiles_are_written() {
    // Tile constants exercise signed DC. Add an asymmetric impulse to
    // each requested tile to cover all combinations of AC mask bits.
    let pred = [[128; 8]; 8];
    for mask in 0..16u8 {
        let mut src =
            std::array::from_fn(|y| std::array::from_fn(|x| [0, 100, 133, 255][y / 4 * 2 + x / 4]));
        for i in 0..4 {
            if mask & (1 << i) != 0 {
                src[i / 2 * 4 + 1][i % 2 * 4 + 2] ^= 255;
            }
        }
        let q = wmedia_dsp::h264::Quant4::new([13107, 8066, 5243], 15).unwrap();
        for table in [DspFns::scalar(), DspFns::detect()] {
            let mut out = [[i32::MIN; 16]; 4];
            let (dc, bits) = table.chroma_levels(&src, &pred, q, &mut out);
            assert_eq!(bits, mask);
            for i in 0..4 {
                let block = std::array::from_fn::<_, 16, _>(|j| {
                    i32::from(src[i / 2 * 4 + j / 4][i % 2 * 4 + j % 4]) - 128
                });
                assert_eq!(dc[i], block.iter().sum::<i32>());
                if mask & (1 << i) == 0 {
                    assert_eq!(out[i], [i32::MIN; 16]);
                } else {
                    assert_eq!(out[i][0], 0);
                    assert!(out[i][1..].iter().any(|&v| v != 0));
                }
            }
        }
    }
}

#[test]
fn every_interpolation_phase_at_borders_and_interior() {
    let data: Vec<_> = (0..LEN).map(|i| ((i * 101) ^ (i * i / 11)) as u8).collect();
    let reference = view(&data, STRIDE, SIDE, SIDE);
    for table in [DspFns::scalar(), DspFns::detect()] {
        for (x, y) in [(0, 0), (19, 19), (0, 19), (19, 0), (7, 6)] {
            for phase in 0..64 {
                let (a, b) = (x * 8 + phase % 8, y * 8 + phase / 8);
                let expected =
                    std::array::from_fn(|i| chroma(&data, a + 8 * (i % 4), b + 8 * (i / 4)));
                assert_eq!(table.chroma_4x4(reference, [a, b]), Some(expected));
                if phase < 16 {
                    let (a, b) = (x * 4 + phase % 4, y * 4 + phase / 4);
                    let expected =
                        std::array::from_fn(|i| luma(&data, a + 4 * (i % 4), b + 4 * (i / 4)));
                    assert_eq!(table.luma_4x4(reference, [a, b]), Some(expected));
                }
            }
        }
    }
}

#[test]
fn selects_expected_motion_table() {
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    let neon = std::arch::is_aarch64_feature_detected!("neon");
    #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
    let neon = false;
    #[cfg(target_arch = "x86_64")]
    let avx2 = std::is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    let avx2 = false;
    assert_eq!(
        !std::ptr::eq(DspFns::detect(), DspFns::scalar()),
        neon || avx2
    );
}

fn check_interior(data: &[u8], src: &[u8], height: usize, limit: u32) {
    let scalar = DspFns::scalar();
    let detected = DspFns::detect();
    // Exactly the required halo, with the last tap on the final byte.
    let reference = view(data, 21, 21, height + 5);
    let source = view(src, 16, 16, height);
    for phase in 0..16 {
        let pos = [8 + phase % 4, 8 + phase / 4];
        for sampling in [Sampling::Full, Sampling::Staggered] {
            let exact = scalar
                .luma_sad(source, reference, pos, sampling, u32::MAX)
                .unwrap();
            for cap in [0, limit, exact.saturating_sub(1), exact, u32::MAX] {
                assert_eq!(
                    detected.luma_sad(source, reference, pos, sampling, cap),
                    Some(exact.min(cap)),
                    "phase {phase}, height {height}, {sampling:?}, limit {cap}"
                );
            }
        }
        // Move the 4×4 prediction to the last possible interior origin.
        if height >= 4 {
            let bottom = [pos[0] + 12 * 4, pos[1] + (height - 4) * 4];
            assert_eq!(
                detected.luma_4x4(reference, bottom),
                scalar.luma_4x4(reference, bottom)
            );
        }
    }
}

#[test]
fn extreme_filter_inputs() {
    let src: [u8; 256] = std::array::from_fn(|i| (i * 107) as u8);
    for value in [0, 255] {
        check_interior(&[value; 441], &src, 16, 32768);
        // Align an extreme pattern with the positive and negative products
        // of the diagonal filter to exercise the full intermediate range.
        let positive = |i: usize| !matches!(i % 6, 1 | 4);
        let data: [u8; 441] = std::array::from_fn(|i| {
            if positive(i % 21) == positive(i / 21) {
                value
            } else {
                255 - value
            }
        });
        check_interior(&data, &src, 16, 1071);
    }
}

#[test]
fn diagonal_rounds_once_at_every_output_transition() {
    // The first and third taps of the 6×6 kernel have weights +1 and +20.
    // Their changes contribute ±(12 + 20×25) before the final shift.
    for low in 0..255i32 {
        let sign = if low < 128 { 1 } else { -1 };
        let base = if sign == 1 { low } else { low + 1 };
        for delta in [-1, 0, 1] {
            let mut data = [base as u8; 441];
            data[0] = (base + 12 * sign + delta) as u8;
            data[2] = (base + 25 * sign) as u8;
            let plane = view(&data, 21, 21, 21);
            let mut out = [[0; 16]; 16];
            DspFns::detect()
                .luma_16x16(plane, [10, 10], &mut out)
                .unwrap();
            assert_eq!(out[0][0], (low + i32::from(delta >= 0)) as u8);
        }
    }
}

proptest! {
    #[test]
    fn chroma_batch_matches_scalar(
        src in prop::array::uniform8(prop::array::uniform8(any::<u8>())),
        pred in prop::array::uniform8(prop::array::uniform8(any::<u8>())),
        mul in prop::array::uniform3(0..=i16::MAX), shift in 15..=23u32,
    ) {
        let q = wmedia_dsp::h264::Quant4::new(mul, shift).unwrap();
        let mut expected = [[i32::MIN; 16]; 4];
        let mut actual = expected;
        prop_assert_eq!(DspFns::scalar().chroma_levels(&src, &pred, q, &mut expected),
            DspFns::detect().chroma_levels(&src, &pred, q, &mut actual));
        prop_assert_eq!(actual, expected);
    }

    #[test]
    fn macroblock_kernels_match_scalar(
        data in prop::collection::vec(any::<u8>(), LEN),
        pixels in prop::collection::vec(any::<u8>(), 256),
        x in 0..32usize, y in 0..32usize,
        mul in prop::array::uniform3(0..=i16::MAX), shift in 15..=23u32,
    ) {
        let plane = view(&data, STRIDE, SIDE, SIDE);
        let src = std::array::from_fn(|j| std::array::from_fn(|i| pixels[j * 16 + i]));
        let scalar = DspFns::scalar();
        let detected = DspFns::detect();
        let mut a = [[0; 16]; 16];
        let mut b = [[255; 16]; 16];
        scalar.luma_16x16(plane, [x, y], &mut a).unwrap();
        detected.luma_16x16(plane, [x, y], &mut b).unwrap();
        prop_assert_eq!(a, b);
        prop_assert_eq!(scalar.satd_16x16(&src, &a), detected.satd_16x16(&src, &b));
        prop_assert_eq!(scalar.scaled_rms_16x16(&src, &a), detected.scaled_rms_16x16(&src, &b));
        let q = wmedia_dsp::h264::Quant4::new(mul, shift).unwrap();
        let mut expected = [[i32::MIN; 16]; 16];
        let mut actual = expected;
        let mask = scalar.inter_levels(&src, &a, q, &mut expected);
        prop_assert_eq!(detected.inter_levels(&src, &b, q, &mut actual), mask);
        prop_assert_eq!(actual, expected);
    }

    #[test]
    fn full_width_all_phases(
        data in prop::collection::vec(any::<u8>(), 441),
        src in prop::collection::vec(any::<u8>(), 256),
        height in 1..=16usize,
        limit in 0..=65280u32,
    ) {
        check_interior(&data, &src, height, limit);
    }

    #[test]
    fn cropped_motion_cost(
        data in prop::collection::vec(any::<u8>(), LEN),
        src in prop::collection::vec(any::<u8>(), 19 * 16),
        width in 1..=16usize, height in 1..=16usize,
        x in 0..32usize, y in 0..32usize,
        limit in 0..=65280u32,
    ) {
        let reference = view(&data, STRIDE, SIDE, SIDE);
        let source = view(&src[..(height - 1) * 19 + width], 19, width, height);
        for sampling in [Sampling::Staggered, Sampling::Full] {
            let mut sad = 0;
            for j in 0..height {
                for i in 0..width {
                    if sampling == Sampling::Staggered && (j % 2 != 0 || i % 2 != j / 2 % 2) {
                        continue;
                    }
                    sad += i32::from(src[j * 19 + i]).abs_diff(luma(&data, x + i * 4, y + j * 4));
                }
            }
            for table in [DspFns::scalar(), DspFns::detect()] {
                for cap in [0, limit, sad.saturating_sub(1), sad, u32::MAX] {
                    prop_assert_eq!(
                        table.luma_sad(source, reference, [x, y], sampling, cap),
                        Some(sad.min(cap))
                    );
                }
            }
        }
    }

    #[test]
    fn random_prediction(
        data in prop::collection::vec(any::<u8>(), LEN),
        x in 0..160usize, y in 0..160usize,
    ) {
        let reference = view(&data, STRIDE, SIDE, SIDE);
        let y4 = std::array::from_fn(|i| luma(&data, x / 2 + 4 * (i % 4), y / 2 + 4 * (i / 4)));
        let uv4 = std::array::from_fn(|i| chroma(&data, x + 8 * (i % 4), y + 8 * (i / 4)));
        for table in [DspFns::scalar(), DspFns::detect()] {
            prop_assert_eq!(table.luma_4x4(reference, [x / 2, y / 2]), Some(y4));
            prop_assert_eq!(table.chroma_4x4(reference, [x, y]), Some(uv4));
        }
    }
}

#[test]
fn rejects_bad_geometry_before_dispatch() {
    let data = [0; LEN];
    for (stride, w, h) in [
        (STRIDE, 0, 1),
        (STRIDE, 1, 0),
        (3, 4, 4),
        (usize::MAX, 4, 2),
        (STRIDE, SIDE + 1, SIDE),
    ] {
        assert!(
            Plane8::new(
                Plane {
                    data: &data,
                    stride
                },
                w,
                h
            )
            .is_none()
        );
    }
    let dsp = DspFns::detect();
    let plane = view(&data, STRIDE, SIDE, SIDE);
    let tiny = view(&data, 3, 3, 3);
    assert!(dsp.luma_4x4(tiny, [0, 0]).is_none());
    assert!(dsp.chroma_4x4(plane, [usize::MAX, 0]).is_none());
    assert!(dsp.luma_4x4(plane, [0, 80]).is_none());
    assert!(
        dsp.luma_sad(plane, plane, [0, 0], Sampling::Full, 1)
            .is_none()
    );
    assert!(
        dsp.luma_sad(tiny, plane, [84, 0], Sampling::Full, 1)
            .is_none()
    );
}

#[test]
fn chroma_minimum_footprint_without_padding() {
    let data: [u8; 25] = std::array::from_fn(|i| (i * 113) as u8);
    let reference = view(&data, 5, 5, 5);
    for phase in 0..64 {
        let pos = [phase % 8, phase / 8];
        assert_eq!(
            DspFns::detect().chroma_4x4(reference, pos),
            DspFns::scalar().chroma_4x4(reference, pos)
        );
    }
}

#[test]
fn exact_edge_sad_on_short_rows_and_cropped_sources() {
    let pixels: [u8; LEN] = std::array::from_fn(|i| ((i * 77) ^ (i * i)) as u8);
    let scalar = DspFns::scalar();
    let detected = DspFns::detect();
    for height in 1..=16 {
        let source = view(&pixels[1..], STRIDE, 16, height);
        for (x, y, w, h) in [
            (0, 0, 16, height),
            (1, 1, 17, height + 1),
            (0, 7, 23, 23),
            (7, 0, 23, 23),
            (7, 7, 23, 23),
        ] {
            let reference = view(&pixels, STRIDE, w, h);
            for phase in 0..16 {
                let pos = [x * 4 + phase % 4, y * 4 + phase / 4];
                for sampling in [Sampling::Full, Sampling::Staggered] {
                    let cost = scalar
                        .luma_sad(source, reference, pos, sampling, u32::MAX)
                        .unwrap();
                    for limit in [0, cost / 2, u32::MAX] {
                        assert_eq!(
                            detected.luma_sad(source, reference, pos, sampling, limit),
                            Some(cost.min(limit))
                        );
                    }
                }
                if height == 16 {
                    let mut expected = [[0; 16]; 16];
                    let mut actual = expected;
                    scalar.luma_16x16(reference, pos, &mut expected).unwrap();
                    detected.luma_16x16(reference, pos, &mut actual).unwrap();
                    assert_eq!(actual, expected);
                }
            }
        }
    }
}

#[test]
fn integer_sad_clips_at_limit_without_reading_stride_padding() {
    let a = [0; 16 * 16];
    let b = [255; 17 * 16 + 17];
    for height in 1..=16 {
        let src = view(&a, 16, 16, height);
        let reference = view(&b, 17, 17, height + 1);
        let total = 255 * 16 * height as u32;
        for limit in [
            0,
            1,
            255 * 16 * 4 - 1,
            255 * 16 * 4,
            total - 1,
            total,
            u32::MAX,
        ] {
            assert_eq!(
                DspFns::detect().luma_sad(src, reference, [4, 4], Sampling::Full, limit),
                Some(total.min(limit))
            );
        }
    }
}

// Complete squares with independent, unpadded last rows. Only a full
// measurement at or below the limit promises a usable prediction.
fn check_error<const N: usize>(a: &[u8], b: &[u8], limit: u32) {
    let len = |stride| (N - 1) * stride + N;
    let src = Plane {
        data: &a[..len(25)],
        stride: 25,
    };
    let pred = Plane {
        data: &b[..len(19)],
        stride: 19,
    };
    let mut sum = 0;
    let mut expected = vec![0x5a; len(21)];
    for y in 0..N {
        for x in 0..N {
            let pixel = pred.data[y * 19 + x];
            expected[y * 21 + x] = pixel;
            sum += u32::from(src.data[y * 25 + x].abs_diff(pixel)).pow(2);
        }
    }
    for dsp in [DspFns::scalar(), DspFns::detect()] {
        assert_eq!(dsp.block_error::<N>(src, pred, None, u32::MAX), Some(sum));
        for bound in [sum, sum.saturating_sub(1), limit] {
            let measured = dsp.block_error::<N>(src, pred, None, bound).unwrap();
            let mut dst = vec![0x5a; expected.len()];
            let error = dsp
                .block_error::<N>(src, pred, Some((&mut dst, 21)), bound)
                .unwrap();
            if sum <= bound {
                assert_eq!(measured, sum);
                assert_eq!(error, sum);
                assert_eq!(dst, expected);
            } else {
                assert!(measured > bound && measured <= sum);
                assert!(error > bound && error <= sum);
            }
        }
    }
}

#[test]
fn block_error_validates_all_three_footprints() {
    check_error::<16>(&[0; LEN], &[255; LEN], 0);
    check_error::<8>(&[255; LEN], &[0; LEN], u32::MAX);
    check_error::<8>(&[128; LEN], &[128; LEN], 0);
    let good = Plane {
        data: &[0; 256],
        stride: 16,
    };
    let short = Plane {
        data: &[0; 255],
        stride: 16,
    };
    let dsp = DspFns::detect();
    let mut dst = [9; 256];
    assert_eq!(dsp.block_error::<16>(short, good, None, 0), None);
    assert_eq!(dsp.block_error::<16>(good, short, None, 0), None);
    assert_eq!(dsp.block_error::<4>(good, good, None, 0), None);
    for stride in [15, 17, usize::MAX] {
        assert_eq!(
            dsp.block_error::<16>(good, good, Some((&mut dst, stride)), 0),
            None
        );
    }
    assert_eq!(
        dsp.block_error::<16>(good, good, Some((&mut dst[..255], 16)), 0),
        None
    );
    assert_eq!(dst, [9; 256]);
}

proptest! {
    #[test]
    fn squared_error_matches_pixels(
        a in prop::collection::vec(any::<u8>(), LEN),
        b in prop::collection::vec(any::<u8>(), LEN),
        limit in 0..2_000_000u32,
    ){
        check_error::<16>(&a,&b,limit);
        check_error::<8>(&a,&b,limit);
    }
}

proptest! {
    #[test]
    fn shared_quarter_predictions_match_scalar(
        data in prop::collection::vec(any::<u8>(), LEN),
    ){
        let plane=view(&data,STRIDE,SIDE,SIDE);
        let scalar=DspFns::scalar();
        let table=DspFns::detect();
        let mut blocks=[[[0;16];16];5];
        for pos in [[0,0],[11,12],[12,11],[20,14],[12,20],[usize::MAX,0]]{
            prop_assert!(!table.luma_cross(plane,pos,&mut blocks));
        }
        for dy in 0..4{
            for dx in 0..4{
                let (x,y)=(16+dx,16+dy);
                prop_assert!(!scalar.luma_cross(plane,[x,y],&mut blocks));
                let shared=table.luma_cross(plane,[x,y],&mut blocks);
                #[cfg(all(target_arch="aarch64",target_endian="little"))]
                if std::arch::is_aarch64_feature_detected!("neon"){
                    prop_assert_eq!(shared,!matches!((dx,dy),(0,2)|(2,0)));
                }
                if shared{
                    for (block,pos) in blocks.iter().zip([[x,y],[x-1,y],[x+1,y],[x,y-1],[x,y+1]]){
                        let mut expected=[[0;16];16];
                        scalar.luma_16x16(plane,pos,&mut expected).unwrap();
                        prop_assert_eq!(block,&expected);
                    }
                }
            }
        }
    }
}

proptest! {
    #[test]
    fn luma_variance_matches_centered_error(
        data in prop::collection::vec(any::<u8>(), LEN),
        width in 1usize..=16, height in 1usize..=16,
    ){
        for (w,h) in [(16,16),(width,height),(1,1),(16,1),(1,16)]{
            let n=(w*h) as i64;
            // The last row has no accessible stride padding.
            let tail = &data[LEN - (h-1)*STRIDE - w ..];
            let samples=tail.chunks(STRIDE).flat_map(|r|r[..w].iter().map(|&v|i64::from(v)));
            let sum=samples.clone().sum::<i64>();
            let centered=samples.map(|v|(v*n-sum).pow(2)).sum::<i64>();
            let expected=(centered/n.pow(3)) as u32;
            let quadrants = std::array::from_fn(|i| {
                let (x, y) = (i % 2 * 8, i / 2 * 8);
                let samples = (y..h.min(y+8)).flat_map(|r| {
                    (x..w.min(x+8)).map(move |c| i64::from(tail[r*STRIDE+c]))
                });
                let n = samples.clone().count() as i64;
                if n == 0 { return 0 }
                let sum = samples.clone().sum::<i64>();
                let centered = samples.map(|v|(v*n-sum).pow(2)).sum::<i64>();
                ((centered << 12) / n.pow(3)) as u32
            });
            for dsp in [DspFns::scalar(),DspFns::detect()] {
                prop_assert_eq!(dsp.variance_16x16(view(tail,STRIDE,w,h)),Some(expected));
                prop_assert_eq!(dsp.quadrant_variance_q12(view(tail,STRIDE,w,h)),Some(quadrants));
            }
        }
    }
}

#[test]
fn variance_handles_maximum_sum_and_rejects_an_oversized_side() {
    let data = [255u8; LEN];
    for dsp in [DspFns::scalar(), DspFns::detect()] {
        assert_eq!(dsp.variance_16x16(view(&data, 16, 16, 16)), Some(0));
        assert_eq!(
            dsp.quadrant_variance_q12(view(&data, 16, 16, 16)),
            Some([0; 4])
        );
        for (w, h) in [(17, 1), (1, 17)] {
            assert_eq!(dsp.variance_16x16(view(&data, STRIDE, w, h)), None);
            assert_eq!(dsp.quadrant_variance_q12(view(&data, STRIDE, w, h)), None);
        }
    }
}
