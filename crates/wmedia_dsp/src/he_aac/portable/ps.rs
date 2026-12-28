//! Parametric stereo uses 71 bands, 30 filtered bands and 20 gain bins.
//! The decoder owns the delay lines, slot index and envelope schedule.
use super::*;

/// Split the lowest band into eight frequency components. The 13 taps
/// use three complex low bands per slot, with the lowest one at index zero.
pub fn split_lowest(around: &[[(f32, f32); 3]], filters: &[Bands<8>; 13]) -> [(f32, f32); 8] {
    assert_eq!(around.len(), 13);
    let s = baseline();
    let mut re = W::splat(s, 0.);
    let mut im = re;
    for (slot, tap) in around.iter().zip(filters) {
        let (a, b) = slot[0];
        let c = W::from_slice(s, &tap.re);
        let d = W::from_slice(s, &tap.im);
        re += c * a - d * b;
        im += c * b + d * a;
    }
    std::array::from_fn(|i| (re[i], im[i]))
}

/// Mix the mono and decorrelated signals for one output channel.
#[inline]
pub fn mix_bands(a: &[f32; 71], b: &[f32; 71], mono: &Bands<71>, other: &Bands<71>) -> Bands<71> {
    let s = baseline();
    let blend = |x: &[f32; 71], y: &[f32; 71]| {
        let mut out = [0.; 71];
        for i in (0..68).step_by(4) {
            let read = |p: &[f32; 71]| V::from_slice(s, &p[i..][..4]);
            (read(a) * read(x) + read(b) * read(y)).store_slice(&mut out[i..][..4]);
        }
        for i in 68..71 {
            out[i] = a[i] * x[i] + b[i] * y[i];
        }
        out
    };
    Bands {
        re: blend(&mono.re, &other.re),
        im: blend(&mono.im, &other.im),
    }
}

/// Rotate the first 30 bands by the per-band all-pass phases.
#[inline]
pub fn turn(slot: &Bands<71>, (cos, sin): &([f32; 30], [f32; 30])) -> ([f32; 30], [f32; 30]) {
    let s = baseline();
    let mut out = Bands::<30>::ZERO;
    for i in (0..28).step_by(4) {
        let load = |x: &[f32]| V::from_slice(s, &x[i..][..4]);
        let (r, b, c, d) = (load(&slot.re), load(&slot.im), load(cos), load(sin));
        (r * c - b * d).store_slice(&mut out.re[i..][..4]);
        (r * d + b * c).store_slice(&mut out.im[i..][..4]);
    }
    for i in 28..30 {
        out.re[i] = slot.re[i] * cos[i] - slot.im[i] * sin[i];
        out.im[i] = slot.re[i] * sin[i] + slot.im[i] * cos[i];
    }
    (out.re, out.im)
}

/// One real or imaginary half of an all-pass link. The rotated value
/// becomes the output. Save the updated feedback in the delay line.
#[inline]
pub fn all_pass(
    line: &mut [f32; 71],
    rotated: &mut [f32; 30],
    input: &[f32; 30],
    gain: &[f32; 30],
) {
    let s = baseline();
    for i in (0..28).step_by(4) {
        let load = |x: &[f32]| V::from_slice(s, &x[i..][..4]);
        let (x, g) = (load(input), load(gain));
        let y = load(rotated) - g * x;
        y.store_slice(&mut rotated[i..][..4]);
        (x + g * y).store_slice(&mut line[i..][..4]);
    }
    for i in 28..30 {
        rotated[i] -= gain[i] * input[i];
        line[i] = input[i] + gain[i] * rotated[i];
    }
}

/// Update the peak and decay history for each of the 20 parameter bins
/// and apply the resulting gains to both components.
pub fn attenuate(
    mono: &Bands<71>,
    out: &mut Bands<71>,
    bins: &[usize; 71],
    peaks: &mut [f32; 20],
    drops: &mut [f32; 20],
    energies: &mut [f32; 20],
) {
    const DECAY: f32 = 0.765_928_3;
    let s = baseline();
    let mut power = [0.; 20];
    for i in (0..68).step_by(4) {
        let r = V::from_slice(s, &mono.re[i..][..4]);
        let b = V::from_slice(s, &mono.im[i..][..4]);
        // Several bands may feed the same bin. Keep their order.
        for (k, p) in (r * r + b * b).to_array().into_iter().enumerate() {
            power[bins[i + k]] += p;
        }
    }
    for (i, &bin) in bins.iter().enumerate().skip(68) {
        power[bin] += mono.re[i] * mono.re[i] + mono.im[i] * mono.im[i];
    }
    let mut ratios = [0.; 20];
    for i in (0..20).step_by(4) {
        let load = |v: &[f32; 20]| V::from_slice(s, &v[i..][..4]);
        let p = load(&power);
        let peak = (load(peaks) * DECAY).max_precise(p);
        let (d, e) = (load(drops), load(energies));
        let d = d + (peak - p - d) * 0.25;
        let e = e + (p - e) * 0.25;
        peak.store_slice(&mut peaks[i..][..4]);
        d.store_slice(&mut drops[i..][..4]);
        e.store_slice(&mut energies[i..][..4]);
        let drop = d * 1.5;
        drop.simd_le(e)
            .select(V::splat(s, 1.), e / drop)
            .store_slice(&mut ratios[i..][..4]);
    }
    for i in (0..68).step_by(4) {
        let gain = V::from_fn(s, |j| ratios[bins[i + j]]);
        for row in [&mut out.re, &mut out.im] {
            let x = &mut row[i..][..4];
            (V::from_slice(s, x) * gain).store_slice(x);
        }
    }
    for (i, &bin) in bins.iter().enumerate().skip(68) {
        out.re[i] *= ratios[bin];
        out.im[i] *= ratios[bin];
    }
}
