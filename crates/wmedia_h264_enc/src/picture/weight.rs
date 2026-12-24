//! Exposure compensation for P slices. Only the recent reference is
//! weighted. Estimate each component independently in its own sample grid.
use super::{Luma16, Picture, Plane, motion};

/// Explicit prediction for one component. Apply to interpolated reference
/// samples before adding the decoded residual.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PredictionWeight {
    /// Gain in units of 1/64.
    pub scale: i8,
    /// Signed adjustment after scaling and rounding.
    pub offset: i8,
}

impl PredictionWeight {
    /// Unweighted prediction.
    pub const IDENTITY: Self = Self {
        scale: 64,
        offset: 0,
    };

    /// Apply the specified gain, rounding and saturation (H.264 §8.4.2.3).
    #[inline]
    pub fn apply(self, sample: u8) -> u8 {
        let scaled = (i32::from(self.scale) * i32::from(sample) + 32) >> 6;
        (scaled + i32::from(self.offset)).clamp(0, 255) as u8
    }
}

impl Picture {
    pub(crate) fn estimate_weights(
        &self,
        planes: [Plane<'_>; 3],
        reference: &Self,
    ) -> [PredictionWeight; 3] {
        std::array::from_fn(|i| {
            let (component, sub) = if i == 0 {
                (&reference.y, 0)
            } else {
                (&reference.uv[i - 1], 1)
            };
            let r = component.view();
            let (w, h) = (component.width, component.height);
            let p = planes[i];
            // Stagger samples inside a 32 by 32 grid to avoid locking onto
            // periodic edges. Reuse each strip's motion estimate for alignment.
            let pairs = std::array::from_fn(|j| {
                let x = (j % 32 * 32 + (j / 32 * 19) % 32) * w / 1024;
                let y = (j / 32 * 32 + (j * 7) % 32) * h / 1024;
                let mv = self.hints[(x << sub) / motion::STRIP];
                let round = |v: i32| (v + (2 << sub)) >> (2 + sub);
                let rx = (x as i32 + round(mv.0)).clamp(0, w as i32 - 1) as usize;
                let ry = (y as i32 + round(mv.1)).clamp(0, h as i32 - 1) as usize;
                (p.data[y * p.stride + x], r.data[ry * r.stride + rx])
            });
            fit(&pairs)
        })
    }

    // Undo the selected mapping approximately for integer and subpixel
    // search. The original padded stride never enters the returned buffer.
    pub(super) fn search_input(&self, plane: Plane<'_>) -> Vec<u8> {
        let scale = i32::from(self.weights[0].scale);
        let offset = i32::from(self.weights[0].offset);
        debug_assert!(scale > 0);
        let lut: [u8; 256] = std::array::from_fn(|t| {
            (((t as i32 - offset) * 64 + scale / 2) / scale).clamp(0, 255) as u8
        });
        let mut out = Vec::with_capacity(self.y.width * self.y.height);
        for j in 0..self.y.height {
            let row = &plane.data[j * plane.stride..][..self.y.width];
            out.extend(row.iter().map(|&x| lut[usize::from(x)]));
        }
        out
    }

    pub(super) fn apply_weight(&self, pixels: &mut Luma16) {
        for v in pixels.as_flattened_mut() {
            *v = self.weights[0].apply(*v);
        }
    }
}

fn fit(pairs: &[(u8, u8); 1024]) -> PredictionWeight {
    let (mut a, mut b, mut aa, mut bb) = (0i64, 0i64, 0i64, 0i64);
    let mut base = 0u32;
    for &(x, y) in pairs {
        base += u32::from(x.abs_diff(y));
        let (x, y) = (i64::from(x), i64::from(y));
        a += x;
        b += y;
        aa += x * x;
        bb += y * y;
    }
    // A constant offset can explain a brightness shift even on flat
    // material. Only estimate contrast where the reference has enough
    // variance. Both variances have the same implicit factor of 1024².
    let current = 1024 * aa - a * a;
    let prior = 1024 * bb - b * b;
    let gain = if prior > 1024 * 1024 * 16 {
        (((current * 16384 / prior).isqrt() + 1) / 2).clamp(40, 96)
    } else {
        64
    };
    let mut best = PredictionWeight::IDENTITY;
    // Reject incidental matches. Require a relative saving plus a
    // quarter luma level per sample after integer rounding and clipping.
    let mut minimum = base - base / 16;
    for scale in [64, gain] {
        let diff = a * 64 - b * scale;
        let offset = ((diff + diff.signum() * 32768) / 65536).clamp(-127, 127);
        let weight = PredictionWeight {
            scale: scale as i8,
            offset: offset as i8,
        };
        if weight == PredictionWeight::IDENTITY || weight == best {
            continue;
        }
        let sad = pairs
            .iter()
            .map(|&(x, y)| u32::from(x.abs_diff(weight.apply(y))))
            .sum::<u32>();
        if sad + 256 < minimum {
            minimum = sad + 256;
            best = weight;
        }
    }
    best
}

#[test]
fn weights_round_and_saturate() {
    let weight = |scale, offset| PredictionWeight { scale, offset };
    assert_eq!(weight(64, -7).apply(4), 0);
    assert_eq!(weight(96, 3).apply(7), 14);
    assert_eq!(weight(96, 3).apply(210), 255);
}

#[test]
fn matches_exposure_but_ignores_unrelated_local_changes() {
    assert_eq!(fit(&[(96, 96); 1024]), PredictionWeight::IDENTITY);
    for offset in [-12, 21] {
        assert_eq!(
            fit(&[((96 + offset) as u8, 96); 1024]),
            PredictionWeight {
                scale: 64,
                offset: offset as i8
            }
        );
    }
    let signal = std::array::from_fn(|i| {
        let v = (i % 50 * 4) as u8;
        (v / 4 * 3 + 20, v)
    });
    assert_eq!(
        fit(&signal),
        PredictionWeight {
            scale: 48,
            offset: 20
        }
    );
    let mut mostly_static = [(60, 60); 1024];
    mostly_static[..64].fill((200, 60));
    assert_eq!(fit(&mostly_static), PredictionWeight::IDENTITY);
}
