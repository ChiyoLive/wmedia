// Adapted from mp3dec 0.1.0, src/lib.rs (cdaaedc5ddff3304b340ef2f16914cc948f32edd).
// Copyright (c) 2025 Raph Levien. MIT, see LICENSE-mp3dec.
// Derived in turn from minimp3 (CC0).
use super::*;

// Each lane holds a time slot. A granule has 18 slots, ending
// with two valid lanes. No load or store crosses a subband boundary.
fn dct(grbuf: &mut [f32; 576]) {
    let bands = grbuf
        .as_chunks_mut::<18>()
        .0
        .first_chunk_mut::<32>()
        .unwrap();
    for k in [0, 4, 8, 12] {
        slots::<4>(bands, k);
    }
    slots::<2>(bands, 16);
}

#[inline(always)]
fn slots<const N: usize>(bands: &mut [[f32; 18]; 32], k: usize) {
    const G_SEC: [f32; 24] = [
        10.19000816,
        0.50060302,
        0.50241929,
        3.40760851,
        0.50547093,
        0.52249861,
        2.05778098,
        0.51544732,
        0.56694406,
        1.48416460,
        0.53104258,
        0.64682180,
        1.16943991,
        0.55310392,
        0.78815460,
        0.97256821,
        0.58293498,
        1.06067765,
        0.83934963,
        0.62250412,
        1.72244716,
        0.74453628,
        0.67480832,
        5.10114861,
    ];

    let s = baseline();

    let read = |band: usize| {
        let samples = &bands[band][k..][..N];
        if N == 4 {
            V::from_slice(s, samples)
        } else {
            V::from_slice(s, &[samples[0], samples[1], 0., 0.])
        }
    };
    let mut t = [[V::splat(s, 0.); 8]; 4];
    for i in 0..8 {
        let x0 = read(i);
        let x1 = read(15 - i);
        let x2 = read(16 + i);
        let x3 = read(31 - i);
        let t0 = x0 + x3;
        let t1 = x1 + x2;
        let t2 = (x1 - x2) * G_SEC[3 * i];
        let t3 = (x0 - x3) * G_SEC[3 * i + 1];

        let w = G_SEC[3 * i + 2];
        t[0][i] = t0 + t1;
        t[1][i] = (t0 - t1) * w;
        t[2][i] = t3 + t2;
        t[3][i] = (t3 - t2) * w;
    }
    for ti in &mut t {
        let mut x0 = ti[0];
        let mut x1 = ti[1];
        let mut x2 = ti[2];
        let mut x3 = ti[3];
        let mut x4 = ti[4];
        let mut x5 = ti[5];
        let mut x6 = ti[6];
        let mut x7 = ti[7];
        let mut xt = x0 - x7;
        x0 += x7;
        x7 = x1 - x6;
        x1 += x6;
        x6 = x2 - x5;
        x2 += x5;
        x5 = x3 - x4;
        x3 += x4;
        x4 = x0 - x3;
        x0 += x3;
        x3 = x1 - x2;
        x1 += x2;
        ti[0] = x0 + x1;
        ti[4] = (x0 - x1) * 0.70710677;
        x5 += x6;
        x6 = (x6 + x7) * 0.70710677;
        x7 += xt;
        x3 = (x3 + x4) * 0.70710677;
        x5 -= x7 * 0.198912367;
        x7 += x5 * 0.382683432;
        x5 -= x7 * 0.198912367;
        x0 = xt - x6;
        xt += x6;
        ti[1] = (xt + x7) * 0.50979561;
        ti[2] = (x4 + x3) * 0.54119611;
        ti[3] = (x0 - x5) * 0.60134488;
        ti[5] = (x0 + x5) * 0.89997619;
        ti[6] = (x4 - x3) * 1.30656302;
        ti[7] = (xt - x7) * 2.56291556;
    }
    let mut put = |idx: usize, v: V<_>| bands[idx][k..][..N].copy_from_slice(&v.as_slice()[..N]);
    for i in 0..7 {
        put(4 * i, t[0][i]);
        put(4 * i + 1, t[2][i] + t[3][i] + t[3][i + 1]);
        put(4 * i + 2, t[1][i] + t[1][i + 1]);
        put(4 * i + 3, t[2][i + 1] + t[3][i] + t[3][i + 1]);
    }
    put(28, t[0][7]);
    put(29, t[2][7] + t[3][7]);
    put(30, t[1][7]);
    put(31, t[3][7]);
}

const SCALE: f32 = 1. / 32768.;

// First and middle PCM frames of two consecutive time slots. Keep
// both channels in the same order for the rest of the synthesis loop.
fn centers(pcm: &mut [f32], nch: usize, z: &[f32]) {
    let s = baseline();
    let lane = |i: usize| V::from_slice(s, &[z[i], z[i + 1], z[i + 64], z[i + 65]]);
    let mut a = (lane(14 * 64) - lane(0)) * 29.;
    a += (lane(64) + lane(13 * 64)) * 213.;
    a += (lane(12 * 64) - lane(2 * 64)) * 459.;
    a += (lane(3 * 64) + lane(11 * 64)) * 2037.;
    a += (lane(10 * 64) - lane(4 * 64)) * 5153.;
    a += (lane(5 * 64) + lane(9 * 64)) * 6574.;
    a += (lane(8 * 64) - lane(6 * 64)) * 37489.;
    a += lane(7 * 64) * 75038.;

    let first = a * SCALE;
    a = lane(14 * 64 + 2) * 104.;
    a += lane(12 * 64 + 2) * 1567.;
    a += lane(10 * 64 + 2) * 9727.;
    a += lane(8 * 64 + 2) * 64019.;
    a += lane(6 * 64 + 2) * -9975.;
    a += lane(4 * 64 + 2) * -45.;
    a += lane(2 * 64 + 2) * 146.;
    a += lane(2) * -5.;

    let middle = a * SCALE;
    for i in 0..2 {
        for ch in 0..nch {
            pcm[32 * i * nch + ch] = first[2 * i + ch];
            pcm[(32 * i + 16) * nch + ch] = middle[2 * i + ch];
        }
    }
}

fn synth(grbuf: &[[f32; 576]; 2], band: usize, dstl: &mut [f32], nch: usize, lins: &mut [f32]) {
    const G_WIN: &[f32] = &[
        -1., 26., -31., 208., 218., 401., -519., 2063., 2000., 4788., -5517., 7134., 5959., 35640.,
        -39336., 74992., -1., 24., -35., 202., 222., 347., -581., 2080., 1952., 4425., -5879.,
        7640., 5288., 33791., -41176., 74856., -1., 21., -38., 196., 225., 294., -645., 2087.,
        1893., 4063., -6237., 8092., 4561., 31947., -43006., 74630., -1., 19., -41., 190., 227.,
        244., -711., 2085., 1822., 3705., -6589., 8492., 3776., 30112., -44821., 74313., -1., 17.,
        -45., 183., 228., 197., -779., 2075., 1739., 3351., -6935., 8840., 2935., 28289., -46617.,
        73908., -1., 16., -49., 176., 228., 153., -848., 2057., 1644., 3004., -7271., 9139., 2037.,
        26482., -48390., 73415., -2., 14., -53., 169., 227., 111., -919., 2032., 1535., 2663.,
        -7597., 9389., 1082., 24694., -50137., 72835., -2., 13., -58., 161., 224., 72., -991.,
        2001., 1414., 2330., -7910., 9592., 70., 22929., -51853., 72169., -2., 11., -63., 154.,
        221., 36., -1064., 1962., 1280., 2006., -8209., 9750., -998., 21189., -53534., 71420., -2.,
        10., -68., 147., 215., 2., -1137., 1919., 1131., 1692., -8491., 9863., -2122., 19478.,
        -55178., 70590., -3., 9., -73., 139., 208., -29., -1210., 1870., 970., 1388., -8755.,
        9935., -3300., 17799., -56778., 69679., -3., 8., -79., 132., 200., -57., -1283., 1817.,
        794., 1095., -8998., 9966., -4533., 16155., -58333., 68692., -4., 7., -85., 125., 189.,
        -83., -1356., 1759., 605., 814., -9219., 9959., -5818., 14548., -59838., 67629., -4., 7.,
        -91., 117., 177., -106., -1428., 1698., 402., 545., -9416., 9916., -7154., 12980., -61289.,
        66494., -5., 6., -97., 111., 163., -127., -1498., 1634., 185., 288., -9585., 9838., -8540.,
        11455., -62684., 65290.,
    ];
    let right_ix = nch - 1;
    const Z_OFF: usize = 15 * 64;
    lins[Z_OFF + 4 * 15] = grbuf[0][18 * 16 + band];
    lins[Z_OFF + 4 * 15 + 1] = grbuf[right_ix][18 * 16 + band];
    lins[Z_OFF + 4 * 15 + 2] = grbuf[0][band];
    lins[Z_OFF + 4 * 15 + 3] = grbuf[right_ix][band];

    lins[Z_OFF + 4 * 31] = grbuf[0][1 + 18 * 16 + band];
    lins[Z_OFF + 4 * 31 + 1] = grbuf[right_ix][1 + 18 * 16 + band];
    lins[Z_OFF + 4 * 31 + 2] = grbuf[0][1 + band];
    lins[Z_OFF + 4 * 31 + 3] = grbuf[right_ix][1 + band];

    centers(dstl, nch, &lins[4 * 15..]);
    let s = baseline();
    for i in (0..15).rev() {
        let ix = Z_OFF + 4 * i;
        lins[ix] = grbuf[0][18 * (31 - i) + band];
        lins[ix + 1] = grbuf[right_ix][18 * (31 - i) + band];
        lins[ix + 2] = grbuf[0][1 + 18 * (31 - i) + band];
        lins[ix + 3] = grbuf[right_ix][1 + 18 * (31 - i) + band];
        lins[ix + 64] = grbuf[0][1 + 18 * (1 + i) + band];
        lins[ix + 65] = grbuf[right_ix][1 + 18 * (1 + i) + band];
        lins[ix - 62] = grbuf[0][18 * (1 + i) + band];
        lins[ix - 61] = grbuf[right_ix][18 * (1 + i) + band];

        let mut a = V::splat(s, 0.);
        let mut b = V::splat(s, 0.);
        let load = |i: usize| V::from_slice(s, &lins[i..][..4]);
        for k in 0..4 {
            let at = (14 - i) * 16 + k * 4;
            let z = ix - k * 128;
            let y = ix - (15 - 2 * k) * 64;
            let (w0, w1) = (G_WIN[at], G_WIN[at + 1]);
            let (w2, w3) = (G_WIN[at + 2], G_WIN[at + 3]);
            b += load(z) * w1 + load(y) * w0;
            a += load(z) * w0 - load(y) * w1;
            b += load(z - 64) * w3 + load(y + 64) * w2;
            a += load(y + 64) * w3 - load(z - 64) * w2;
        }
        let (a, b) = (a * SCALE, b * SCALE);
        for j in 0..2 {
            for ch in 0..nch {
                dstl[ch + (32 * j + 15 - i) * nch] = a[2 * j + ch];
                dstl[ch + (32 * j + 17 + i) * nch] = b[2 * j + ch];
            }
        }
    }
}

/// Reconstruct 576 normalized PCM frames for one or two channels.
/// Provide a 960-value history, 2,112 scratch values and room for
/// `576 * channels` interleaved output samples.
pub fn synthesize(
    qmf_state: &mut [f32; 960],
    grbuf: &mut [[f32; 576]; 2],
    nch: usize,
    pcm: &mut [f32],
    lins: &mut [f32],
) {
    assert!((1..=2).contains(&nch));
    for gr in &mut grbuf[..nch] {
        dct(gr);
    }
    lins[..960].copy_from_slice(qmf_state);
    for i in (0..18).step_by(2) {
        synth(grbuf, i, &mut pcm[32 * nch * i..], nch, &mut lins[i * 64..]);
    }
    // Mono only uses the even entries. Copying the entire contiguous
    // history avoids 480 individual strided stores.
    qmf_state.copy_from_slice(&lins[18 * 64..][..960]);
}
