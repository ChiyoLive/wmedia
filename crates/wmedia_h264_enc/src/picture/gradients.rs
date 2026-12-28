//! Estimate a joint subpixel correction and four independent local
//! corrections from a single full-resolution motion compensation.
use super::{DspFns, Luma16, Mv};

pub(super) fn proposals(
    dsp: &DspFns,
    src: &Luma16,
    pred: &Luma16,
    base: Mv,
    price: u32,
    sparse: bool,
) -> [Mv; 5] {
    let quadrants = dsp.gradient_products(src, pred, sparse);
    let mut whole = [0; 5];
    for block in quadrants {
        for (sum, v) in whole.iter_mut().zip(block) {
            *sum += v;
        }
    }
    // Add a diagonal term for flat regions and single edges. Use the
    // same prior per quadrant for the pooled least-squares estimate.
    let noise = 80 * (i64::from(price.min(18)) + 2);
    std::array::from_fn(|i| {
        let Mv(x, y) = if i == 0 {
            correction(whole, 4 * noise)
        } else {
            correction(quadrants[i - 1], noise)
        };
        Mv(base.0 + x, base.1 + y)
    })
}

fn correction(products: [i32; 5], noise: i64) -> Mv {
    // At most 144 products of two signed 8-bit sample differences
    // per term. Use i64 for the determinant and both numerators.
    let [xx, xy, yy, xt, yt] = products.map(i64::from);
    let (xx, yy) = (xx + noise, yy + noise);
    let determinant = xx * yy - xy * xy;
    debug_assert!(determinant > 0);
    let step = |n: i64| {
        // The central difference spans two samples. Convert to quarter
        // units and take 3/4 of the linear step, bounded by one pixel.
        let v = 6 * n;
        ((v + v.signum() * (determinant / 2)) / determinant).clamp(-4, 4) as i32
    };
    Mv(step(yy * xt - xy * yt), step(xx * yt - xy * xt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_opposing_motion_without_leaking_across_quadrants() {
        let pred = std::array::from_fn(|y| {
            std::array::from_fn(|x| {
                if y < 8 {
                    (48 + 8 * x) as u8
                } else {
                    (48 + 8 * y) as u8
                }
            })
        });
        let src =
            pred.map(|row| std::array::from_fn(|x| if x < 8 { row[x] + 8 } else { row[x] - 8 }));
        for sparse in [false, true] {
            assert_eq!(
                proposals(DspFns::portable(), &src, &pred, Mv(-1, 2), 1, sparse),
                [Mv(-1, 2), Mv(2, 2), Mv(-4, 2), Mv(-1, 5), Mv(-1, -1)]
            );
            assert_eq!(
                proposals(
                    DspFns::portable(),
                    &[[255; 16]; 16],
                    &[[0; 16]; 16],
                    Mv(4, -4),
                    u32::MAX,
                    sparse
                ),
                [Mv(4, -4); 5]
            );
        }
    }

    #[test]
    fn respect_the_radius_on_a_large_residual_and_a_rank_one_edge() {
        assert_eq!(correction([8, 8, 8, 300, 300], 160), Mv(4, 4));
        assert_eq!(correction([8, -8, 8, -300, 300], 160), Mv(-4, 4));
    }
}
