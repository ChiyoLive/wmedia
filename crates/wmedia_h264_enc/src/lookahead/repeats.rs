//! Verify a near-repeat at full resolution while both source frames are
//! still in the lookahead. A preview alone can miss tiny cursor movements
//! or a colour change at constant luma. Retain only one bit of information
//! per macroblock after releasing the first frame.

use super::{Frame, Yuv420p};
use wmedia_core::Plane;
use wmedia_dsp::h264::DspFns;

fn tile_error(dsp: &DspFns, a: Plane<'_>, b: Plane<'_>, width: usize, height: usize) -> u32 {
    if (width, height) == (8, 8) {
        return dsp.block_error::<8>(a, b, None, 64).expect("visible tile");
    }
    let mut sum = 0;
    for y in 0..height {
        for x in 0..width {
            sum += u32::from(a.data[y * a.stride + x].abs_diff(b.data[y * b.stride + x])).pow(2);
        }
    }
    sum
}

pub(super) fn compare(a: &Frame<Yuv420p>, b: &Frame<Yuv420p>) -> Vec<bool> {
    let a = a.view();
    let b = b.view();
    let size = a.size();
    let cols = size.width.get().div_ceil(16) as usize;
    let rows = size.height.get().div_ceil(16) as usize;
    let mut repeated = vec![true; cols * rows];
    let dsp = DspFns::detect();
    for k in 0..3 {
        let shift = usize::from(k != 0);
        let step = 16 >> shift;
        let width = size.width.get() as usize >> shift;
        let height = size.height.get() as usize >> shift;
        let planes = [a.plane(k).unwrap(), b.plane(k).unwrap()];
        for y in (0..height).step_by(8) {
            let h = (height - y).min(8);
            for x in (0..width).step_by(8) {
                let keep = &mut repeated[y / step * cols + x / step];
                if !*keep {
                    continue;
                }
                let w = (width - x).min(8);
                let [p, q] = planes.map(|plane| Plane {
                    data: &plane.data[y * plane.stride + x..],
                    stride: plane.stride,
                });
                // At most one code value RMS in *each* tile. Even a
                // single changed sample is then bounded by eight levels.
                *keep = tile_error(dsp, p, q, w, h) <= (w * h) as u32;
            }
        }
    }
    repeated
}

#[test]
fn local_changes_on_every_plane_and_at_cropped_edges() {
    use wmedia_core::{FramePool, Video};
    let size = Video {
        width: 34.try_into().unwrap(),
        height: 18.try_into().unwrap(),
    };
    let mut pool = FramePool::<Yuv420p>::new(size, 2).unwrap();
    let mut origin = pool.try_acquire().unwrap();
    for k in 0..3 {
        origin.plane_mut(k).unwrap().0.fill(80);
    }
    let a = origin.freeze();
    for k in 0..3 {
        let shift = usize::from(k != 0);
        let mut next = pool.try_acquire().unwrap();
        for c in 0..3 {
            next.plane_mut(c).unwrap().0.fill(81);
        }
        let (data, stride) = next.plane_mut(k).unwrap();
        data[(17 >> shift) * stride + (33 >> shift)] = 82;
        data[(8 >> shift) * stride + (12 >> shift)] = 100;
        assert_eq!(
            compare(&a, &next.freeze()),
            [false, true, true, true, true, false]
        );
    }
}
