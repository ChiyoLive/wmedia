//! Use up to two aligned neighbours to reduce independent fine detail
//! on a shared anchor. The caller's frame and the queue remain intact.
//! Adjust the group's QPs only after accepting the filtered target.

use wmedia_core::{Frame, FramePool, Plane, Yuv420p};

#[derive(Default)]
pub(super) struct Target {
    slots: Vec<FramePool<Yuv420p>>,
}

#[derive(Clone, Copy, Default)]
struct Probe {
    x: usize,
    y: usize,
    sum: i32,
    diagonal: i32,
}

// A 2×2 Walsh transform separates local brightness from fine diagonal,
// horizontal and vertical detail. All responses have the same scale.
fn sample(p: Plane<'_>, x: usize, y: usize) -> [i32; 4] {
    let i = y * p.stride + x;
    let [a, b, c, d] = [i, i + 1, i + p.stride, i + p.stride + 1].map(|j| i32::from(p.data[j]));
    [a + b + c + d, a - b - c + d, a + b - c - d, a - b + c - d]
}

// Test a single patch for stationary or sign-inverted structure. Work in
// all directions: a horizontal grating has zero diagonal Walsh response.
// Subtracting the mean also allows a brightness change between the pictures.
fn correlated(a: Plane<'_>, b: Plane<'_>, at: [usize; 2], other: [usize; 2]) -> bool {
    let mut sa = 0;
    let mut sb = 0;
    let mut squares = 0;
    let mut product = 0;
    for k in 0..4 {
        let i = (at[1] + k) * a.stride + at[0];
        let j = (other[1] + k) * b.stride + other[0];
        let left = &a.data[i..i + 4];
        let right = &b.data[j..j + 4];
        for l in 0..4 {
            let x = i32::from(left[l]);
            let y = i32::from(right[l]);
            sa += x;
            sb += y;
            squares += x * x + y * y;
            product += x * y;
        }
    }
    // Scaled variances of A+B and A-B are energy ± twice the
    // covariance. The intermediate values fit i32 (16² × 510²).
    let energy = 16 * squares - sa * sa - sb * sb;
    let agreement = 2 * (16 * product - sa * sb).abs();
    let peak = energy + agreement;
    // Require at least four luma levels of standard deviation and an
    // eightfold ratio of RMS amplitudes in the two combinations.
    peak >= 16 * 16 * 4 * 4 && energy - agreement <= peak / 64
}

// A small label on a moving, noisy background can be the only reusable
// detail. Stagger one 4×4 sample per 16×16 region, including the edges.
// Probe still overlays, one-pixel shifts and the estimated displacement.
fn has_structure(a: Plane<'_>, b: Plane<'_>, size: [usize; 2], shift: [i32; 2]) -> bool {
    let [last_x, last_y] = size.map(|n| n - 4);
    for (j, row) in (0..=last_y).step_by(16).enumerate() {
        for (i, col) in (0..=last_x).step_by(16).enumerate() {
            let x = (col + 5 * j % 16).min(last_x);
            let y = (row + 3 * i % 16).min(last_y);
            let matches = |[dx, dy]: [i32; 2]| {
                let (Some(u), Some(v)) = (
                    x.checked_add_signed(dx as isize),
                    y.checked_add_signed(dy as isize),
                ) else {
                    return false;
                };
                u <= last_x && v <= last_y && correlated(a, b, [x, y], [u, v])
            };
            if matches([0, 0])
                || (shift != [0, 0] && matches(shift))
                || [[-1, 0], [1, 0], [0, -1], [0, 1]].into_iter().any(matches)
            {
                return true;
            }
        }
    }
    false
}

// Keep this decision with the target that produced it. A new scene,
// rejected probe or failed pool acquisition must not inherit a budget.
pub(crate) struct Adjusted {
    pub frame: Frame<Yuv420p>,
    pub budget: Option<Budget>,
}

#[derive(Clone, Copy)]
pub(crate) struct Budget {
    pub b_credit: i8,
}

impl Budget {
    fn estimate(detail: i32, crf: u8) -> Option<Self> {
        // When detail is weak, keep the normal reference quality. For
        // stronger independent detail the reference cannot pay back
        // the full cost of its residual in subsequent pictures.
        if detail < 14 {
            return None;
        }
        // Six CRF steps double the nominal quantizer scale. Return up
        // to one QP step to B pictures when independent detail is
        // large compared to that scale.
        let scale = [16, 18, 20, 23, 25, 29][usize::from(crf % 6)] << (crf / 6);
        let b_credit = i8::from(detail * 64 >= scale);
        Some(Self { b_credit })
    }
}

struct Shift {
    x: i32,
    y: i32,
    limit: i32,
}

impl Shift {
    fn estimate(a: Plane<'_>, b: Plane<'_>, width: usize, height: usize) -> Option<Self> {
        if width < 48 || height < 48 {
            return None;
        }
        // Jitter a fixed grid so that a repeating pattern is not always
        // sampled at the same phase. Leave room for the search plus taps.
        let mut probes = [Probe::default(); 16 * 12];
        let (mut diagonal, mut axial, mut active, mut change) = (0, 0, 0, 0);
        for (i, probe) in probes.iter_mut().enumerate() {
            let offset = (i as u32).wrapping_mul(2_654_435_769);
            let x = 10 + (16 * (i % 16) + ((offset >> 26) & 15) as usize) * (width - 21) / 256;
            let y = 10 + (16 * (i / 16) + ((offset >> 17) & 15) as usize) * (height - 21) / 192;
            let [sum, d, u, v] = sample(a, x, y);
            *probe = Probe {
                x,
                y,
                sum,
                diagonal: d,
            };
            diagonal += d.abs().min(96);
            axial += u.abs().min(96) + v.abs().min(96);
            active += i32::from(d.abs() >= 5);
            change += (d - sample(b, x, y)[1]).abs().min(96);
        }
        let n = probes.len() as i32;
        // Skip smooth, directional, localized and persistent structure.
        if diagonal < 6 * n
            || 3 * active < n
            || 10 * diagonal < 3 * axial
            || 10 * change < 9 * diagonal
        {
            return None;
        }
        let shifted = |p: &Probe, x: i32, y: i32| {
            sample(b, (p.x as i32 + x) as usize, (p.y as i32 + y) as usize)
        };
        let cost = |x, y, bound| {
            let mut sum = 0;
            for p in probes.iter().step_by(2) {
                sum += (shifted(p, x, y)[0] - p.sum).abs().min(128);
                if sum >= bound {
                    break;
                }
            }
            sum
        };
        let (mut x, mut y, mut best) = (0, 0, cost(0, 0, i32::MAX));
        for dy in -8..=8 {
            for dx in -8..=8 {
                let current = cost(dx, dy, best);
                if current < best {
                    (x, y, best) = (dx, dy, current);
                }
            }
        }
        // Recheck all samples at the winning displacement. Require the
        // detail to differ after alignment while the local means agree.
        let (mut error, mut drift) = (0, 0);
        let (mut first, mut second, mut difference, mut sum) = (0, 0, 0, 0);
        for p in &probes {
            let [m, d, ..] = shifted(p, x, y);
            error += (d - p.diagonal).abs().min(96);
            drift += (m - p.sum).abs().min(256);
            let left = p.diagonal.clamp(-64, 64);
            let right = d.clamp(-64, 64);
            first += left * left;
            second += right * right;
            difference += (left - right).pow(2);
            sum += (left + right).pow(2);
        }
        // Reject unequal detail energy and correlation of either sign.
        // A moving periodic pattern can invert phase without changing
        // the 2×2 means. For independent samples, the sum and difference
        // have similar energy; require a ratio between 1/2 and 2.
        // The largest sum of squares is 192*128*128, even before scaling.
        if error < diagonal
            || drift > 3 * error
            || first.max(second) > 2 * first.min(second)
            || 2 * difference < sum
            || 2 * sum < difference
        {
            return None;
        }
        if has_structure(a, b, [width, height], [x, y]) {
            return None;
        }
        let limit = ((diagonal.min((3 * error + 2) / 4) + n / 2) / n).clamp(4, 56);
        Some(Self { x, y, limit })
    }

    fn apply(
        &self,
        src: Plane<'_>,
        other: Plane<'_>,
        dst: (&mut [u8], usize),
        dims: [usize; 2],
        gain: i32,
        extra: Option<(Plane<'_>, Self)>,
    ) {
        let [width, height] = dims;
        let (pixels, stride) = dst;
        let margin = self.x.unsigned_abs() as usize + 1;
        let detail = |p: Plane<'_>, i: usize| {
            let mean = (i32::from(p.data[i - 1])
                + i32::from(p.data[i + 1])
                + i32::from(p.data[i - p.stride])
                + i32::from(p.data[i + p.stride])
                + 2)
                >> 2;
            mean - i32::from(p.data[i])
        };
        for y in 0..height {
            let origin = y * src.stride;
            let line = &src.data[origin..origin + width];
            let row = &mut pixels[y * stride..][..width];
            row.copy_from_slice(line);
            let yy = y as i32 + self.y;
            if y == 0 || y + 1 == height || yy < 1 || yy + 1 >= height as i32 {
                continue;
            }
            let peer = yy as usize * other.stride;
            for x in margin..width - margin {
                let i = peer + (x as i32 + self.x) as usize;
                // Mostly follow the change in high frequencies. A smaller
                // direct sample term also sees locally uniform differences.
                let high = detail(src, origin + x);
                let correction = |p: Plane<'_>, index| {
                    let sample = i32::from(p.data[index]) - i32::from(line[x]);
                    (3 * (high - detail(p, index)) + sample + 2) >> 2
                };
                let first = correction(other, i);
                let mut delta = first.clamp(-self.limit, self.limit);
                let mut factor = gain * 2;
                if let Some((p, shift)) = &extra {
                    let u = x as i32 + shift.x;
                    let v = y as i32 + shift.y;
                    if u >= 1 && v >= 1 && u + 1 < width as i32 && v + 1 < height as i32 {
                        // Two independent observations permit a slightly
                        // stronger adjustment. Clamp the combined estimate.
                        let sum = first + correction(*p, v as usize * p.stride + u as usize);
                        let limit = self.limit + self.limit / 2;
                        delta = ((sum + sum.signum()) / 2).clamp(-limit, limit);
                        factor += 2;
                    }
                }
                let adjustment = (factor * delta + 8 * delta.signum()) / 16;
                row[x] = (i32::from(line[x]) + adjustment).clamp(0, 255) as u8;
            }
        }
    }
}

impl Target {
    pub(super) fn anchor(
        &mut self,
        input: &Frame<Yuv420p>,
        other: &Frame<Yuv420p>,
        secondary: Option<&Frame<Yuv420p>>,
        crf: u8,
    ) -> Option<Adjusted> {
        if !(12..=44).contains(&crf) {
            return None;
        }
        let (a, b) = (input.view(), other.view());
        let size = a.size();
        if b.size() != size {
            return None;
        }
        let width = size.width.get() as usize;
        let height = size.height.get() as usize;
        let shift = Shift::estimate(a.plane(0)?, b.plane(0)?, width, height)?;
        let extra = secondary.filter(|f| f.view().size() == size).and_then(|f| {
            let peer = f.view().plane(0)?;
            let shift = Shift::estimate(a.plane(0)?, peer, width, height)?;
            Some((peer, shift))
        });
        // A queued anchor owns its filtered pixels through publication.
        // Grow only for simultaneous accepted probes. Reserving every
        // possible slot up front would penalize clean and high-resolution
        // inputs. Serial encoding keeps reusing a single slot.
        let slot = self
            .slots
            .iter_mut()
            .position(|p| p.try_acquire().is_some());
        let index = if let Some(i) = slot {
            i
        } else {
            if self.slots.len() >= super::EncodingMode::Recording.lookahead() {
                return None;
            }
            self.slots.try_reserve(1).ok()?;
            self.slots.push(FramePool::new(size, 1)?);
            self.slots.len() - 1
        };
        let mut dst = self.slots[index].try_acquire()?;
        let gain = if crf < 26 { 1 } else { 2 };
        shift.apply(
            a.plane(0)?,
            b.plane(0)?,
            dst.plane_mut(0)?,
            [width, height],
            gain,
            extra,
        );
        for i in 1..3 {
            let p = a.plane(i)?;
            let (data, stride) = dst.plane_mut(i)?;
            for (to, from) in data
                .chunks_mut(stride)
                .zip(p.data.chunks(p.stride))
                .take(height / 2)
            {
                to[..width / 2].copy_from_slice(&from[..width / 2]);
            }
        }
        let mut frame = dst.freeze();
        frame.pts = input.pts;
        Some(Adjusted {
            frame,
            budget: Budget::estimate(shift.limit, crf),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmedia_core::Video;
    fn make(width: u32, height: u32, mut seed: u32, contrast: i32) -> Frame<Yuv420p> {
        let size = Video {
            width: width.try_into().unwrap(),
            height: height.try_into().unwrap(),
        };
        let mut pool = FramePool::<Yuv420p>::new(size, 1).unwrap();
        let mut frame = pool.try_acquire().unwrap();
        for i in 0..3 {
            let (pixels, stride) = frame.plane_mut(i).unwrap();
            for (y, line) in pixels.chunks_mut(stride).enumerate() {
                for (x, v) in line.iter_mut().enumerate() {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = ((seed >> 27) as i32 - 16) * contrast;
                    *v = (96 + (x % 19 + y % 23) as i32 + noise).clamp(0, 255) as u8;
                }
            }
        }
        frame.freeze()
    }

    #[test]
    fn opposite_phases_in_different_regions_do_not_cancel() {
        let (width, height, stride) = (256, 144, 269);
        let n = stride * (height - 1) + width;
        let make = |alternate: bool| {
            (0..n)
                .map(|i| {
                    let (x, y) = (i % stride, i / stride);
                    let region = (x / 32 + y / 24) & 1 == 0;
                    let high = ((x + y) & 1 == 0) ^ (region && alternate);
                    let level = (x / 8 + y / 5) % 18;
                    (if high { 130 } else { 110 }) + level as u8
                })
                .collect::<Vec<_>>()
        };
        let a = make(false);
        let b = make(true);
        let input = Plane { data: &a, stride };
        let next = Plane { data: &b, stride };
        for x in [14, 46] {
            assert!(correlated(input, next, [x, 16], [x, 16]));
        }
        assert!(Shift::estimate(input, next, width, height).is_none());
    }

    #[test]
    fn centered_patch_checks_all_axes_with_short_last_rows() {
        let (width, height, stride) = (54, 62, 63);
        let n = (height - 1) * stride + width;
        let mut a = vec![17; n];
        let mut b = vec![213; n];
        let pos = [width - 4, height - 4];
        let constant = Plane { data: &a, stride };
        assert!(!correlated(constant, Plane { data: &b, stride }, pos, pos));
        for mode in 0..3 {
            for j in 0..4 {
                for i in 0..4 {
                    let value = if [i, j, i + j][mode] % 2 == 0 { 255 } else { 0 };
                    let k = (pos[1] + j) * stride + pos[0] + i;
                    a[k] = value;
                    b[k] = 255 - value;
                }
            }
            let first = Plane { data: &a, stride };
            let second = Plane { data: &b, stride };
            assert!(correlated(first, second, pos, pos));
            assert!(correlated(first, first, pos, pos));
            assert!(!correlated(first, second, [0, 0], pos));
            assert!(!has_structure(
                first,
                Plane {
                    data: &vec![100; n],
                    stride
                },
                [width, height],
                [-8, -8]
            ));
        }
    }

    #[test]
    fn a_horizontal_stripe_has_no_diagonal_response() {
        let (width, height, stride) = (278, 166, 289);
        let n = (height - 1) * stride + width;
        let frame = |mut state: u32, second: bool| {
            (0..n)
                .map(|i| {
                    let (x, y) = (i % stride, i / stride);
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    if (19..253).contains(&x) && (height - 11..height - 1).contains(&y) {
                        (if (y % 2 == 0) ^ second { 110u8 } else { 134u8 }) + u8::from(second) * 4
                    } else {
                        96 + (state >> 26) as u8
                    }
                })
                .collect::<Vec<_>>()
        };
        let a = frame(136, false);
        let b = frame(923, true);
        let first = Plane { data: &a, stride };
        let second = Plane { data: &b, stride };
        assert_eq!(sample(first, 32, height - 5)[1], 0);
        assert!(has_structure(first, second, [width, height], [6, -8]));
        assert!(has_structure(second, first, [width, height], [-8, 8]));
        assert!(Shift::estimate(first, second, width, height).is_none());
    }

    #[test]
    fn a_shifted_periodic_texture_is_protected() {
        let (width, height, stride) = (111, 93, 113);
        let n = (height - 1) * stride + width;
        let frame = |offset: usize| {
            (0..n)
                .map(|i| [111, 128, 134][(i % stride + 2 * (i / stride) + offset) % 3])
                .collect::<Vec<_>>()
        };
        let a = frame(0);
        let b = frame(1);
        let first = Plane { data: &a, stride };
        let second = Plane { data: &b, stride };
        assert!(!correlated(first, second, [8, 8], [8, 8]));
        assert!(correlated(first, second, [8, 8], [7, 8]));
        assert!(has_structure(first, second, [width, height], [0, 0]));
    }

    #[test]
    fn a_small_stable_or_reversing_overlay_protects_the_anchor() {
        let (width, height) = (254, 158);
        let image = |mut seed: u32, reverse: bool| {
            let mut out = vec![0; width * height];
            for (i, v) in out.iter_mut().enumerate() {
                let (x, y) = (i % width, i / width);
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *v = if (width / 8..3 * width / 8).contains(&x)
                    && (height / 5..2 * height / 5).contains(&y)
                {
                    if ((x + y) & 1 == 0) ^ reverse {
                        114
                    } else {
                        134
                    }
                } else {
                    96 + (seed >> 26) as u8
                };
            }
            out
        };
        let a = image(599, false);
        for reverse in [false, true] {
            let b = image(259, reverse);
            let first = Plane {
                stride: width,
                data: &a,
            };
            let second = Plane {
                stride: width,
                data: &b,
            };
            assert!(Shift::estimate(first, second, width, height).is_none());
        }
    }
    #[test]
    fn reversing_fine_detail_is_not_independent_noise() {
        // A one-pixel shift inverts every diagonal coefficient but keeps
        // the mean of every cell. Include stride padding and a short row.
        let (width, height, stride) = (194, 98, 209);
        let n = (height - 1) * stride + width;
        let texture = |i: usize| {
            if (i / stride + i % stride) & 1 == 0 {
                104u8
            } else {
                152u8
            }
        };
        let a = (0..n).map(texture).collect::<Vec<_>>();
        let b = (0..n).map(|i| texture(i + 1)).collect::<Vec<_>>();
        let first = Plane { data: &a, stride };
        let next = Plane { data: &b, stride };
        assert_eq!(sample(first, 0, 0)[0], sample(next, 0, 0)[0]);
        assert_eq!(sample(first, 0, 0)[1], -sample(next, 0, 0)[1]);
        assert!(Shift::estimate(first, next, width, height).is_none());
        assert!(Shift::estimate(next, first, width, height).is_none());
    }

    #[test]
    fn reusable_detail_and_smooth_inputs_are_untouched() {
        let mut target = Target::default();
        let grain = make(186, 94, 7, 1);
        let smooth = make(186, 94, 8, 0);
        let other = make(186, 94, 17, 1);
        let small = make(46, 60, 9, 1);
        for (a, b, q) in [
            (&grain, &grain, 27),
            (&smooth, &grain, 27),
            (&grain, &smooth, 27),
            (&grain, &other, 11),
            (&grain, &other, 45),
            (&grain, &small, 27),
            (&small, &small, 27),
        ] {
            assert!(target.anchor(a, b, None, q).is_none());
        }
        assert!(target.slots.is_empty());
    }

    #[test]
    fn strong_detail_credit_is_bounded_and_tapers_at_high_crf() {
        for crf in 12..=44 {
            assert!(Budget::estimate(13, crf).is_none());
            let mut previous = 0;
            for detail in 14..=56 {
                let credit = Budget::estimate(detail, crf).unwrap().b_credit;
                assert!((previous..=1).contains(&credit));
                previous = credit;
            }
        }
        for detail in 14..=56 {
            let mut previous = 1;
            for crf in 12..=44 {
                let credit = Budget::estimate(detail, crf).unwrap().b_credit;
                assert!((0..=previous).contains(&credit));
                previous = credit;
            }
        }
        assert_eq!(Budget::estimate(14, 12).unwrap().b_credit, 1);
        assert_eq!(Budget::estimate(14, 44).unwrap().b_credit, 0);
        assert_eq!(Budget::estimate(56, 44).unwrap().b_credit, 1);
    }

    #[test]
    fn secondary_needs_its_own_alignment_and_independent_detail() {
        let mut target = Target::default();
        let a = make(226, 130, 7, 1);
        let b = make(226, 130, 17, 1);
        let c = make(226, 130, 82, 1);
        let small = make(128, 94, 7, 1);
        // Pool rows may contain padding beyond the crop.
        let visible = |p: Plane<'_>| {
            p.data
                .chunks(p.stride)
                .take(130)
                .flat_map(|row| row[..226].iter().copied())
                .collect::<Vec<_>>()
        };
        let mut samples = |peer: Option<&Frame<Yuv420p>>| {
            let result = target.anchor(&a, &b, peer, 27).unwrap();
            visible(result.frame.view().plane(0).unwrap())
        };
        let single = samples(None);
        assert_eq!(single, samples(Some(&a)));
        assert_eq!(single, samples(Some(&small)));
        let both = samples(Some(&c));
        assert_ne!(single, both);
        // At most (56 + 28) * (2 + 1) / 8, rounded to nearest.
        let original = a.view().plane(0).unwrap();
        assert_eq!(both.len(), 226 * 130);
        assert!(
            visible(original)
                .iter()
                .zip(both)
                .all(|(x, y)| x.abs_diff(y) <= 32)
        );
    }

    #[test]
    fn pending_anchors_keep_their_filtered_pixels_and_release_storage() {
        let mut target = Target::default();
        let a = make(226, 130, 7, 1);
        let b = make(226, 130, 17, 1);
        let first = target.anchor(&a, &b, None, 27).unwrap();
        let saved = first.frame.view().plane(0).unwrap().data.to_vec();
        let other = target.anchor(&b, &a, None, 27).unwrap();
        assert_eq!(first.frame.view().plane(0).unwrap().data, saved);
        assert_ne!(other.frame.view().plane(0).unwrap().data, saved);
        drop(first);
        let next = target.anchor(&a, &b, None, 27).unwrap();
        assert_eq!(next.frame.view().plane(0).unwrap().data, saved);
        assert_eq!(target.slots.len(), 2);
    }

    #[test]
    fn independent_detail_changes_only_bounded_interior_luma() {
        let mut target = Target::default();
        let mut a = make(226, 130, 7, 1);
        a.pts = Some(wmedia_core::Timestamp {
            ticks: 971,
            time_base: wmedia_core::TimeBase::new(1, 60).unwrap(),
        });
        let b = make(226, 130, 17, 1);
        let data = a.view().plane(0).unwrap().data.to_vec();
        let result = target.anchor(&a, &b, None, 27).unwrap().frame;
        assert_eq!(result.pts, a.pts);
        assert_eq!(a.view().plane(0).unwrap().data, data);
        let (original, filtered) = (a.view(), result.view());
        let mut count = 0;
        for (i, width, height) in [(0, 226, 130), (1, 113, 65), (2, 113, 65)] {
            let first = original.plane(i).unwrap();
            let second = filtered.plane(i).unwrap();
            for y in 0..height {
                for x in 0..width {
                    let diff = first.data[y * first.stride + x]
                        .abs_diff(second.data[y * second.stride + x]);
                    if i != 0 || x == 0 || y == 0 || x + 1 == width || y + 1 == height {
                        assert_eq!(diff, 0);
                    }
                    assert!(diff <= 14);
                    count += usize::from(diff > 0);
                }
            }
        }
        assert!(count > 0);
        drop(result);
        assert!(target.anchor(&a, &b, None, 22).is_some());
        assert_eq!(target.slots.len(), 1);
    }
}
