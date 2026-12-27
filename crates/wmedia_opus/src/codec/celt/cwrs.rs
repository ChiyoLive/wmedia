// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Coding PVQ codewords by their combinatorial index, from libopus's celt/cwrs.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2009 Xiph.Org Foundation, and 2007-2009 Timothy B.
//! Terriberry.

use crate::codec::range;

/// Rows of U(N, K) that pulse caches can reach: a band's K never exceeds 14 once N > 14.
const ROWS: usize = 15;
/// The widest split band in the standard mode.
const COLUMNS: usize = 177;

/// U(N, K), the number of PVQ codewords of N dimensions and K pulses whose first coordinate
/// is nonzero (plus one at N = K = 0). Entries past `u32` saturate; no valid band reads them.
static U: [[u32; COLUMNS]; ROWS] = {
    let mut table = [[0u32; COLUMNS]; ROWS];
    let mut wide = [[0u64; COLUMNS]; ROWS];
    wide[0][0] = 1;
    let mut n = 0;
    while n < ROWS {
        let mut k = 0;
        while k < COLUMNS {
            if n > 0 && k > 0 {
                let sum = wide[n - 1][k]
                    .saturating_add(wide[n][k - 1])
                    .saturating_add(wide[n - 1][k - 1]);
                wide[n][k] = sum;
            }
            table[n][k] = if wide[n][k] > u32::MAX as u64 {
                u32::MAX
            } else {
                wide[n][k] as u32
            };
            k += 1;
        }
        n += 1;
    }
    table
};

/// U(n, k) for any order of its symmetric arguments.
fn u(n: usize, k: usize) -> u32 {
    U[n.min(k)][n.max(k)]
}

/// V(n, k), the number of PVQ codewords of `n` dimensions and `k` pulses.
fn v(n: usize, k: usize) -> u32 {
    u(n, k).wrapping_add(u(n, k + 1))
}

/// Encode the codeword `y`, which holds `k` pulses.
pub(super) fn encode_pulses(y: &[i32], k: usize, enc: &mut range::Encoder) {
    enc.uint(icwrs(y), v(y.len(), k));
}

/// The index of codeword `y` among those of its dimensions and pulses.
fn icwrs(y: &[i32]) -> u32 {
    let n = y.len();
    assert!(n >= 2, "a codeword has at least two dimensions");
    let mut j = n - 1;
    let mut index = u32::from(y[j] < 0);
    let mut k = y[j].unsigned_abs() as usize;
    loop {
        j -= 1;
        index += u(n - j, k);
        k += y[j].unsigned_abs() as usize;
        if y[j] < 0 {
            index += u(n - j, k + 1);
        }
        if j == 0 {
            return index;
        }
    }
}

/// Decode `y.len()` coordinates holding `k` pulses, returning their squared norm.
pub(super) fn decode_pulses(y: &mut [i32], k: usize, dec: &mut range::Decoder) -> f32 {
    let n = y.len();
    let index = dec.uint(v(n, k));
    cwrsi(y, k, index)
}

/// The codeword at `index` among those of `y.len()` dimensions and `k` pulses.
fn cwrsi(y: &mut [i32], mut k: usize, mut index: u32) -> f32 {
    let mut yy = 0.0f32;
    let mut n = y.len();
    let mut emit = |pos: usize, val: i32| {
        // The coordinate is an opus_int16 in libopus.
        let val = i32::from(val as i16);
        y[pos] = val;
        yy += val as f32 * val as f32;
    };
    let mut pos = 0;
    while n > 2 {
        if k >= n {
            // Lots of pulses.
            let row = &U[n];
            let mut p = row[k + 1];
            let s = -i32::from(index >= p);
            index -= p & s as u32;
            let k0 = k;
            let q = row[n];
            if q > index {
                k = n;
                loop {
                    k -= 1;
                    p = U[k][n];
                    if p <= index {
                        break;
                    }
                }
            } else {
                p = row[k];
                while p > index {
                    k -= 1;
                    p = row[k];
                }
            }
            index -= p;
            emit(pos, (k0 as i32 - k as i32 + s) ^ s);
        } else {
            // Lots of dimensions.
            let p = U[k][n];
            let q = U[k + 1][n];
            if p <= index && index < q {
                index -= p;
                emit(pos, 0);
            } else {
                let s = -i32::from(index >= q);
                index -= q & s as u32;
                let k0 = k;
                let mut p;
                loop {
                    k -= 1;
                    p = U[k][n];
                    if p <= index {
                        break;
                    }
                }
                index -= p;
                emit(pos, (k0 as i32 - k as i32 + s) ^ s);
            }
        }
        n -= 1;
        pos += 1;
    }
    // Two dimensions left.
    let p = 2 * k as u32 + 1;
    let s = -i32::from(index >= p);
    index -= p & s as u32;
    let k0 = k;
    k = ((index + 1) >> 1) as usize;
    if k != 0 {
        index -= 2 * k as u32 - 1;
    }
    emit(pos, (k0 as i32 - k as i32 + s) ^ s);
    // One dimension left.
    let s = -(index as i32);
    emit(pos + 1, (k as i32 + s) ^ s);
    yy
}
