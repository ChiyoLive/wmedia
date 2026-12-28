use super::{Error, Filter, Video, dimensions};
use fearless_simd::{Simd, f32x4 as F};
use wmedia_dsp::pixel::{self, Cubic, Tap};

pub(super) enum Grid {
    Linear(Vec<Tap>, Vec<Tap>),
    Cubic(Vec<Cubic>, Vec<Cubic>),
}

fn axis<T>(
    s: usize,
    d: usize,
    src_step: usize,
    dst_step: usize,
    prepare: fn(f64, usize) -> T,
) -> Result<Vec<T>, Error> {
    let count = d.div_ceil(dst_step);
    let mut taps = Vec::new();
    taps.try_reserve_exact(count)
        .map_err(|_| Error::Allocation)?;
    let ratio = (s * dst_step) as f64 / (d * src_step) as f64;
    for n in 0..count {
        taps.push(prepare(
            (n as f64 + 0.5) * ratio - 0.5,
            s.div_ceil(src_step),
        ));
    }
    Ok(taps)
}

impl Grid {
    pub(super) fn full(src: Video, dst: Video, filter: Filter) -> Result<Self, Error> {
        Self::new(src, dst, [1, 1], 1, filter)
    }

    pub(super) fn new(
        src: Video,
        dst: Video,
        [sx, sy]: [usize; 2],
        dst_step: usize,
        filter: Filter,
    ) -> Result<Self, Error> {
        let (sw, sh) = dimensions(src);
        let (dw, dh) = dimensions(dst);
        Ok(match filter {
            Filter::Bilinear => Self::Linear(
                axis(sw, dw, sx, dst_step, Tap::linear)?,
                axis(sh, dh, sy, dst_step, Tap::linear)?,
            ),
            Filter::Bicubic => Self::Cubic(
                axis(sw, dw, sx, dst_step, Cubic::new)?,
                axis(sh, dh, sy, dst_step, Cubic::new)?,
            ),
        })
    }

    pub(super) fn bytes(&self) -> usize {
        match self {
            Self::Linear(x, y) => (x.capacity() + y.capacity()) * size_of::<Tap>(),
            Self::Cubic(x, y) => (x.capacity() + y.capacity()) * size_of::<Cubic>(),
        }
    }

    #[inline(always)]
    pub(super) fn sample<S: Simd, const N: usize>(
        &self,
        s: S,
        x: [usize; 4],
        y: usize,
        get: impl Fn([usize; 4], usize) -> [F<S>; N],
    ) -> [F<S>; N] {
        match self {
            Self::Linear(h, v) => pixel::sample(s, x.map(|i| h[i]), v[y], get),
            Self::Cubic(h, v) => pixel::cubic(s, x.map(|i| h[i]), v[y], get),
        }
    }
}
