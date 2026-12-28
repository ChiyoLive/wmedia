// Adapted from mp3dec 0.1.0, src/lib.rs (cdaaedc5ddff3304b340ef2f16914cc948f32edd).
// Copyright (c) 2025 Raph Levien. MIT, see LICENSE-mp3dec.
// Derived in turn from minimp3 (CC0).
use super::*;
use crate::vectors::transpose;

/// Apply the alias reduction butterflies at the first `nbands` subband
/// boundaries. A granule has at most 31 boundaries.
pub fn antialias(grbuf: &mut [f32; 576], nbands: usize) {
    const G_AA: [[f32; 8]; 2] = [
        [
            0.85749293, 0.88174200, 0.94962865, 0.98331459, 0.99551782, 0.99916056, 0.99989920,
            0.99999316,
        ],
        [
            0.51449576, 0.47173197, 0.31337745, 0.18191320, 0.09457419, 0.04096558, 0.01419856,
            0.00369997,
        ],
    ];

    let s = baseline();
    for band in 1..=nbands {
        let edge = 18 * band;
        for i in [0, 4] {
            let top = edge + i;
            let bottom = edge - i - 4;
            let u = V::from_slice(s, &grbuf[top..][..4]);
            let d = V::from_slice(s, &grbuf[bottom..][..4]).reverse();
            let c = V::from_slice(s, &G_AA[0][i..][..4]);
            let t = V::from_slice(s, &G_AA[1][i..][..4]);
            (u * c - d * t).store_slice(&mut grbuf[top..][..4]);
            (u * t + d * c)
                .reverse()
                .store_slice(&mut grbuf[bottom..][..4]);
        }
    }
}

// Four independent bands share a butterfly schedule. Samples in a band
// remain in their original operation order throughout both transforms.
#[inline(always)]
fn dct9<S: Simd>(y: &mut [V<S>; 9]) {
    let mut s0 = y[0];
    let mut s2 = y[2];
    let mut s4 = y[4];
    let mut s6 = y[6];
    let mut s8 = y[8];
    let t0 = s0 + s6 * 0.5;
    s0 -= s6;
    let t4 = (s4 + s2) * 0.93969262;
    let t2 = (s8 + s2) * 0.76604444;
    s6 = (s4 - s8) * 0.17364818;
    s4 += s8 - s2;

    s2 = s0 - s4 * 0.5;
    y[4] = s4 + s0;
    s8 = t0 - t2 + s6;
    s0 = t0 - t4 + t2;
    s4 = t0 + t4 - s6;

    let mut s1 = y[1];
    let mut s3 = y[3];
    let mut s5 = y[5];
    let mut s7 = y[7];
    s3 *= 0.86602540;
    let t0 = (s5 + s1) * 0.98480775;
    let t4 = (s5 - s7) * 0.34202014;
    let t2 = (s1 + s7) * 0.64278761;
    s1 = (s1 - s5 - s7) * 0.86602540;

    s5 = t0 - s3 - t2;
    s7 = t4 - s3 - t0;
    s3 = t4 + s3 - t2;

    y[0] = s4 - s7;
    y[1] = s2 + s1;
    y[2] = s0 - s3;
    y[3] = s8 + s5;
    y[5] = s8 - s5;
    y[6] = s0 + s3;
    y[7] = s2 - s1;
    y[8] = s4 + s7;
}

#[inline(always)]
fn long<S: Simd>(gr_slice: &mut [V<S>; 18], overlap_slice: &mut [V<S>; 9], window: &[f32; 18]) {
    let mut co = [gr_slice[0]; 9];
    let mut si = co;
    co[0] = -gr_slice[0];
    si[0] = gr_slice[17];
    for i in 0..4 {
        si[8 - 2 * i] = gr_slice[4 * i + 1] - gr_slice[4 * i + 2];
        co[1 + 2 * i] = gr_slice[4 * i + 1] + gr_slice[4 * i + 2];
        si[7 - 2 * i] = gr_slice[4 * i + 4] - gr_slice[4 * i + 3];
        co[2 + 2 * i] = -(gr_slice[4 * i + 3] + gr_slice[4 * i + 4]);
    }
    dct9(&mut co);
    dct9(&mut si);

    si[1] = -si[1];
    si[3] = -si[3];
    si[5] = -si[5];
    si[7] = -si[7];
    const G_TWID9: [f32; 18] = [
        0.73727734, 0.79335334, 0.84339145, 0.88701083, 0.92387953, 0.95371695, 0.97629601,
        0.99144486, 0.99904822, 0.67559021, 0.60876143, 0.53729961, 0.46174861, 0.38268343,
        0.30070580, 0.21643961, 0.13052619, 0.04361938,
    ];
    for i in 0..9 {
        let ovl = overlap_slice[i];
        let sum = co[i] * G_TWID9[9 + i] + si[i] * G_TWID9[i];
        overlap_slice[i] = co[i] * G_TWID9[i] - si[i] * G_TWID9[9 + i];
        gr_slice[i] = ovl * window[i] - sum * window[9 + i];
        gr_slice[17 - i] = ovl * window[9 + i] + sum * window[i];
    }
}

#[inline(always)]
fn dct3<S: Simd>(x0: V<S>, x1: V<S>, x2: V<S>) -> [V<S>; 3] {
    let m1 = x1 * 0.86602540;
    let a1 = x0 - x2 * 0.5;
    [a1 + m1, x0 + x2, a1 - m1]
}

#[inline(always)]
fn short<S: Simd>(x: &[V<S>], dst: &mut [V<S>], overlap: &mut [V<S>]) {
    let co = dct3(-x[0], x[6] + x[3], x[12] + x[9]);
    let mut si = dct3(x[15], x[12] - x[9], x[6] - x[3]);
    si[1] = -si[1];
    const G_TWID3: [f32; 6] = [
        0.79335334, 0.92387953, 0.99144486, 0.60876143, 0.38268343, 0.13052619,
    ];
    for i in 0..3 {
        let ovl = overlap[i];
        let sum = co[i] * G_TWID3[3 + i] + si[i] * G_TWID3[i];
        overlap[i] = co[i] * G_TWID3[i] - si[i] * G_TWID3[3 + i];
        dst[i] = ovl * G_TWID3[2 - i] - sum * G_TWID3[5 - i];
        dst[5 - i] = ovl * G_TWID3[5 - i] + sum * G_TWID3[2 - i];
    }
}

// Transpose whole groups using pair interleaves. Keeping the row
// capacity known here avoids a gather and scatter for every element.
#[inline(always)]
fn read<S: Simd, const B: usize, const N: usize>(s: S, x: &[[f32; N]; B]) -> [V<S>; N] {
    let mut out = [V::splat(s, 0.); N];
    for (i, group) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let rows = std::array::from_fn(|k| {
            if k < B {
                V::from_slice(s, &x[k][4 * i..][..4])
            } else {
                V::splat(s, 0.)
            }
        });
        *group = transpose(rows);
    }
    for i in (N / 4 * 4)..N {
        out[i] = V::from_fn(s, |j| if j < B { x[j][i] } else { 0. });
    }
    out
}

#[inline(always)]
fn write<S: Simd, const B: usize, const N: usize>(out: &mut [[f32; N]; B], values: [V<S>; N]) {
    for (i, &group) in values.as_chunks::<4>().0.iter().enumerate() {
        let rows = transpose(group);
        for (row, v) in out.iter_mut().zip(rows) {
            v.store_slice(&mut row[4 * i..][..4]);
        }
    }
    for i in (N / 4 * 4)..N {
        for j in 0..B {
            out[j][i] = values[i][j];
        }
    }
}

#[inline(always)]
fn bands<const B: usize>(gr: &mut [f32], overlap: &mut [f32], window: Option<&[f32; 18]>) {
    let s = baseline();
    let gr = gr.as_chunks_mut::<18>().0.first_chunk_mut::<B>().unwrap();
    let overlap = overlap
        .as_chunks_mut::<9>()
        .0
        .first_chunk_mut::<B>()
        .unwrap();
    let mut y = read(s, gr);
    let mut next = read(s, overlap);
    if let Some(window) = window {
        long(&mut y, &mut next, window);
    } else {
        let input = y;
        y[..6].copy_from_slice(&next[..6]);
        short(&input, &mut y[6..], &mut next[6..]);
        short(&input[1..], &mut y[12..], &mut next[6..]);
        let (a, b) = next.split_at_mut(6);
        short(&input[2..], a, b);
    }
    // The first band in every group is even. Invert the odd time
    // slots of the odd subbands before the synthesis DCT.
    let signs = V::from_slice(s, &[1., -1., 1., -1.]);
    for i in (1..18).step_by(2) {
        y[i] *= signs;
    }

    write(gr, y);
    write(overlap, next);
}

/// Overlap the 32 subbands of a granule. Long blocks use the normal
/// or stop window. Short blocks can start with two or four long bands.
pub fn hybrid(
    grbuf: &mut [f32; 576],
    overlap: &mut [f32; 288],
    short: bool,
    stop: bool,
    long_prefix: usize,
) {
    const G_MDCT_WINDOW: [[f32; 18]; 2] = [
        [
            0.99904822, 0.99144486, 0.97629601, 0.95371695, 0.92387953, 0.88701083, 0.84339145,
            0.79335334, 0.73727734, 0.04361938, 0.13052619, 0.21643961, 0.30070580, 0.38268343,
            0.46174861, 0.53729961, 0.60876143, 0.67559021,
        ],
        [
            1., 1., 1., 1., 1., 1., 0.99144486, 0.92387953, 0.79335334, 0., 0., 0., 0., 0., 0.,
            0.13052619, 0.38268343, 0.60876143,
        ],
    ];

    assert!(matches!(long_prefix, 0 | 2 | 4));
    let window = (!short).then_some(&G_MDCT_WINDOW[usize::from(stop)]);
    for (first, end, win) in [
        (0, long_prefix, Some(&G_MDCT_WINDOW[0])),
        (long_prefix, 32, window),
    ] {
        let mut i = first;
        while i + 4 <= end {
            bands::<4>(&mut grbuf[i * 18..], &mut overlap[i * 9..], win);
            i += 4;
        }
        if i < end {
            bands::<2>(&mut grbuf[i * 18..], &mut overlap[i * 9..], win);
        }
    }
}
