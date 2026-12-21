use super::{Component, Picture};
use wmedia_core::Plane;
use wmedia_dsp::h264::{Block, Plane8, Sampling};

/// Quarter-luma units throughout prediction, filtering and bitstream syntax.
#[derive(Default, Copy, Clone, Debug, Eq, PartialEq)]
pub(super) struct Mv(pub i32, pub i32);

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Reference {
    #[default]
    Implicit,
    Recent,
    Older,
}

#[derive(Clone, Copy)]
pub(super) struct Prediction<'a> {
    pub reference: &'a Picture,
    pub index: Reference,
    pub mv: [Mv; 4],
    pub mvd: [Mv; 4],
    pub shape: Shape,
    pub skip: Mv,
    pub exact_luma: bool,
    pub simple: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    Whole,
    Horizontal,
    Vertical,
    Quads,
}

impl Shape {
    // Top-left 8×8 indices in syntax order.
    pub fn starts(self) -> &'static [usize] {
        match self {
            Self::Whole => &[0],
            Self::Horizontal => &[0, 2],
            Self::Vertical => &[0, 1],
            Self::Quads => &[0, 1, 2, 3],
        }
    }
}

impl Mv {
    pub fn minus(self, other: Self) -> Self {
        Self(self.0 - other.0, self.1 - other.1)
    }
    // A unique matching reference wins. Otherwise take the median of
    // all vectors, including those pointing to a different anchor.
    pub(super) fn matching(
        neighbours: [Option<(Mv, bool)>; 3],
        older: bool,
        top_missing: bool,
    ) -> Mv {
        let [a, b, c] = neighbours;
        if top_missing {
            return a.map(|v| v.0).unwrap_or_default();
        }
        let mut same = neighbours.into_iter().flatten().filter(|v| v.1 == older);
        if let Some((v, _)) = same.next()
            && same.next().is_none()
        {
            return v;
        }
        Self::median([a, b, c].map(|n| Some(n.unwrap_or_default().0)))
    }

    pub fn median([a, b, c]: [Option<Mv>; 3]) -> Mv {
        let mut candidates = [a, b, c].into_iter().flatten();
        let first = candidates.next().unwrap_or_default();
        if candidates.next().is_none() {
            return first;
        }
        let [a, b, c] = [a, b, c].map(Option::unwrap_or_default);
        fn median(x: i32, y: i32, z: i32) -> i32 {
            x + y + z - x.min(y).min(z) - x.max(y).max(z)
        }
        Mv(median(a.0, b.0, c.0), median(a.1, b.1, c.1))
    }
}

// The staggered grid visits one quarter of the pixels. Keep the vector
// penalty on the same scale, including when verifying the full candidate.
#[inline]
fn vector_cost(mv: Mv, predictor: Mv, price: u32, zero_penalty: i8, sparse: bool) -> u32 {
    let dx = mv.0.abs_diff(predictor.0);
    let dy = mv.1.abs_diff(predictor.1);
    if price == 0 {
        return (dx + dy).div_ceil(if sparse { 8 } else { 2 });
    }
    let surcharge = if mv == Mv::default() {
        zero_penalty.max(0) as u32
    } else {
        u32::from(zero_penalty.min(0).unsigned_abs())
    };
    let cost = price * (2 * ((dx * 2 + 1).ilog2() + (dy * 2 + 1).ilog2()) + surcharge);
    if sparse { cost.div_ceil(4) } else { cost }
}

const RANGE: i32 = 16;
pub(super) const PAN: usize = 48;
impl crate::tuning::MotionTuning {
    pub(super) fn reach(&self) -> usize {
        if self.strategy == crate::tuning::MotionSearch::Local {
            PAN
        } else {
            super::pyramid::REACH
        }
    }
}

impl Picture {
    // Allow large translations in the shared strip search without growing
    // the quadratic local search window on every difficult tile.
    fn vertical_range(&self) -> i32 {
        self.search_policy
            .scroll
            .map_or_else(|| self.range(), |s| i32::from(s.distance))
    }

    fn range(&self) -> i32 {
        if self.priced_search() {
            self.search_policy.reach() as i32
        } else {
            RANGE
        }
    }
}
// A strip is wide enough to sample a text region independently of a sidebar.
pub(super) const STRIP: usize = 256;
pub(super) const TILE: usize = 64;

impl Picture {
    // Probe sparse luma samples once per strip. The hint is only a candidate:
    // the regular full-block cost still decides each motion vector.
    pub(crate) fn prepare_motion(&mut self, plane: Plane<'_>, reference: &Self, stationary: bool) {
        let r = &reference.y;
        self.local_hints.fill(None);
        // Detect near-static bands on a staggered grid. Use only to price
        // the skip probe. Every accepted skip still checks all three planes.
        // Allow sparse changes such as a moving cursor. High requires
        // a stationary frame as well as a quiet band.
        let max_changed = self.search_policy.stationary_misses;
        let mut exact = 0u16;
        self.quiet =
            self.independent && (!self.high || stationary) && r.width >= 64 && r.height >= 32 && {
                let mut changed = 0u16;
                for i in 0..256 {
                    let x = ((i % 16) * 16 + (i * 11 / 16) % 16) * r.width / 256;
                    let y = ((i / 16) * 16 + (i * 7) % 16) * r.height / 256;
                    // Account for the reconstruction error already present
                    // in the local reference, without hiding large changes.
                    let qp = reference.meta[(y / 16) * (r.stride / 16) + x / 16].qp;
                    let diff =
                        plane.data[y * plane.stride + x].abs_diff(r.pixels[y * r.stride + x]);
                    exact += u16::from(diff == 0);
                    if diff > qp.saturating_sub(18).clamp(8, 16) {
                        changed += 1;
                        if changed > u16::from(max_changed) {
                            break;
                        }
                    }
                }
                changed <= u16::from(max_changed)
            };
        // A camera can be quiet under the QP-dependent change threshold
        // while still carrying many small changes. Require direct matches
        // before relaxing the skip probe and pruning search in this band.
        if self.quiet
            && !self.high
            && let Some(policy) = self.search_policy.quiet
            && exact >= policy.min_exact
        {
            let s = &mut self.search_policy;
            s.simple_skip_discount = s.simple_skip_discount.min(policy.skip_discount);
            s.diamond_iterations = s.diamond_iterations.min(policy.diamond_iterations);
            s.early_exit_divisor = s.early_exit_divisor.min(policy.early_exit_divisor);
            s.partition_threshold = s.partition_threshold.max(policy.partition_threshold);
        }
        let range = self.range();
        for (i, hint) in self.hints.iter_mut().enumerate() {
            let x = i * STRIP;
            let width = (r.width - x).min(STRIP);
            *hint = r.axis_shift(plane, x, width, range, self.search_policy.sparse_hints);
            if *hint == Mv::default()
                && !self.quiet
                && let Some(policy) = self.search_policy.scroll
            {
                let rows = Plane {
                    data: &r.pixels.data,
                    stride: r.stride,
                };
                *hint = Mv(
                    0,
                    4 * policy.scroll_shift(rows, plane, [x, r.origin], [width, r.height]),
                );
            }
        }
        // A single strip can latch onto repeated detail by chance.
        // Require neighbouring strips to agree before reducing effort.
        // These limits apply only to this picture, including VBV retries.
        if let Some(scroll) = self.search_policy.scroll
            && (self.quiet
                || self
                    .hints
                    .windows(2)
                    .any(|pair| pair[0] == pair[1] && pair[0].1.abs() > 4 * PAN as i32))
        {
            let search = &mut self.search_policy;
            search.diamond_iterations = search.diamond_iterations.min(scroll.diamond_iterations);
            search.early_exit_divisor = search.early_exit_divisor.min(scroll.early_exit_divisor);
            search.skip_qp_discount = search.skip_qp_discount.min(scroll.skip_qp_discount);
        }
    }
}

impl crate::tuning::ScrollSearch {
    // A coarse check on source pictures avoids allocating long margins
    // on ordinary motion. Sample the interior to exclude newly exposed
    // rows. Require corroboration from a second strip where possible.
    pub(crate) fn detect_scroll(
        self,
        reference: Plane<'_>,
        plane: Plane<'_>,
        width: usize,
        height: usize,
    ) -> bool {
        let margin = usize::from(self.distance).min(height / 3);
        let reference = Plane {
            data: &reference.data[..(height - 1) * reference.stride + width],
            stride: reference.stride,
        };
        let plane = Plane {
            data: &plane.data[margin * plane.stride..],
            stride: plane.stride,
        };
        let mut previous = 0;
        for left in (0..width).step_by(STRIP) {
            let delta = self.scroll_shift(
                reference,
                plane,
                [left, margin],
                [(width - left).min(STRIP), height - 2 * margin],
            );
            if delta != 0 {
                if width <= STRIP || previous == delta {
                    return true;
                }
                previous = delta;
            }
        }
        false
    }

    // Stagger samples both across text lines and within glyphs. At an
    // outer picture edge compare only rows available at both positions.
    // Prefix costs let us reject a candidate before reading every sample.
    fn scroll_shift(
        self,
        reference: Plane<'_>,
        plane: Plane<'_>,
        [left, origin]: [usize; 2],
        [width, height]: [usize; 2],
    ) -> i32 {
        const N: usize = 128;
        let data = reference.data;
        let mut samples = [(0usize, 0u8); N];
        let mut prefix = [0u32; N + 1];
        for (i, slot) in samples.iter_mut().enumerate() {
            let x = left + (i * 53 % N) * width / N;
            let y = (2 * i + 1) * height / (2 * N);
            let pos = (origin + y) * reference.stride + x;
            let value = plane.data[y * plane.stride + x];
            *slot = (pos, value);
            prefix[i + 1] = prefix[i] + u32::from(value.abs_diff(data[pos]));
        }
        if prefix[N] < N as u32 * u32::from(self.min_change) {
            return 0;
        }
        let mut best = 0;
        let mut ratio = u32::from(self.max_cost_percent);
        let mut scale = 100;
        let reach = usize::from(self.distance).min((data.len() - 1) / reference.stride);
        for sign in [1isize, -1] {
            let (mut start, mut end) = (0, samples.len());
            'step: for step in PAN + 1..=reach {
                let delta = step * reference.stride;
                if sign > 0 {
                    while end > 0 && samples[end - 1].0 >= data.len() - delta {
                        end -= 1;
                    }
                } else {
                    while start < end && samples[start].0 < delta {
                        start += 1;
                    }
                }
                if end - start < samples.len() / 4 {
                    break;
                }
                let zero = prefix[end] - prefix[start];
                let limit = (zero * ratio).div_ceil(scale);
                if limit == 0 {
                    continue;
                }
                let offset = sign * delta as isize;
                let mut sad = 0;
                for &(pos, value) in &samples[start..end] {
                    sad += u32::from(value.abs_diff(data[pos.wrapping_add_signed(offset)]));
                    if sad >= limit {
                        continue 'step;
                    }
                }
                best = sign as i32 * step as i32;
                if sad == 0 {
                    return best;
                }
                ratio = sad;
                scale = zero;
            }
        }
        best
    }
}

impl Component {
    // One sparse 2-D search per active tile. A 4x4 sample grid rejects
    // dissimilar offsets cheaply. Only full, visible blocks use this probe.
    fn local_shift(&self, plane: Plane<'_>, x: usize, y: usize) -> Mv {
        let samples: [(usize, u8); 16] = std::array::from_fn(|i| {
            let col = x + 2 + 4 * (i % 4);
            let row = y + 2 + 4 * (i / 4);
            (
                row * self.stride + col,
                plane.data[row * plane.stride + col],
            )
        });
        let (lo, hi) = samples
            .iter()
            .fold((255u8, 0u8), |(lo, hi), &(_, p)| (lo.min(p), hi.max(p)));
        if hi - lo < 32 {
            return Mv::default();
        }
        let mut best = Mv::default();
        let mut limit = 12 * samples.len() as u32;
        let right = (self.width - x - 16).min(RANGE as usize) as i32;
        let bottom = (self.height - y - 16).min(RANGE as usize) as i32;
        for dy in -RANGE.min(y as i32)..=bottom {
            'candidate: for dx in -RANGE.min(x as i32)..=right {
                let delta = dy as isize * self.stride as isize + dx as isize;
                let mut sad = 0;
                for &(pos, value) in &samples {
                    sad += u32::from(value.abs_diff(self.pixels[(pos as isize + delta) as usize]));
                    if sad >= limit {
                        continue 'candidate;
                    }
                }
                limit = sad;
                best = Mv(dx * 4, dy * 4);
                if sad == 0 {
                    return best;
                }
            }
        }
        best
    }

    pub(super) fn axis_shift(
        &self,
        plane: Plane<'_>,
        left: usize,
        width: usize,
        range: i32,
        sparse: bool,
    ) -> Mv {
        let margin = (range as usize)
            .min(width.saturating_sub(16) / 2)
            .min(self.height.saturating_sub(16) / 2);
        if margin < RANGE as usize {
            return Mv::default();
        }
        // Stagger points to avoid sampling the same part of each glyph or row.
        const QUIET: u8 = 6;
        let mut samples = [(0usize, 0u8); 256];
        let (mut front, mut back) = (0, samples.len());
        let mut zero = 0;
        for i in 0..samples.len() {
            let x =
                left + margin + ((i % 16) * 16 + (i / 16 * 7) % 16) * (width - 2 * margin) / 256;
            let y = margin + ((i / 16) * 16 + (i * 11) % 16) * (self.height - 2 * margin) / 256;
            let pos = y * self.stride + x;
            let sample = plane.data[y * plane.stride + x];
            let error = sample.abs_diff(self.pixels[pos]);
            zero += u32::from(error);
            // Put changed points first so a poor shift can be rejected
            // early even when most of the strip is stationary.
            if error >= QUIET {
                samples[front] = (pos, sample);
                front += 1;
            } else {
                back -= 1;
                samples[back] = (pos, sample);
            }
        }
        // Quiet strips need no search. Require a substantial improvement over
        // zero motion before spending another full SAD per macroblock.
        if zero < u32::from(QUIET) * samples.len() as u32 {
            return Mv::default();
        }
        // Test one sample in sixteen, spread over the changed and quiet
        // groups. Ask for a 25% reduction here and 50% on the full strip.
        // Always let a perfect match through, even on a stationary subset.
        let screen = sparse.then(|| {
            let subset: [_; 16] = std::array::from_fn(|k| samples[16 * k]);
            let baseline = subset
                .iter()
                .map(|&(pos, value)| u32::from(value.abs_diff(self.pixels[pos])))
                .sum::<u32>();
            (subset, (baseline * 3).div_ceil(4).max(1))
        });
        let cost = |mv: Mv, limit: u32| {
            let delta = mv.1 as isize * self.stride as isize + mv.0 as isize;
            let error = |(pos, value): (usize, u8)| {
                u32::from(value.abs_diff(self.pixels[(pos as isize + delta) as usize]))
            };
            if let Some((subset, threshold)) = &screen
                && subset.iter().copied().map(error).sum::<u32>() >= *threshold
            {
                return limit;
            }
            let mut sad = 0;
            // Each partial SAD is a lower bound. Complete all 256 samples
            // for a new winner and keep the original candidate tie order.
            for group in samples.as_chunks::<4>().0 {
                for &sample in group {
                    sad += error(sample);
                }
                if sad >= limit {
                    break;
                }
            }
            sad
        };
        let mut best = Mv::default();
        let mut limit = zero / 2;
        for step in 1..=margin as i32 {
            for mv in [Mv(0, step), Mv(0, -step), Mv(step, 0), Mv(-step, 0)] {
                let sad = cost(mv, limit);
                if sad < limit {
                    best = mv;
                    limit = sad;
                    if sad == 0 {
                        return Mv(best.0 * 4, best.1 * 4);
                    }
                }
            }
        }
        Mv(best.0 * 4, best.1 * 4)
    }
}

impl Picture {
    // The decoder samples a full reference picture. An independent band
    // cannot replicate an internal boundary for a vertical six-tap filter.
    pub(super) fn valid_phase(&self, ry: i32) -> bool {
        self.valid_phase_for(ry, 16)
    }

    pub(super) fn valid_phase_for(&self, ry: i32, height: usize) -> bool {
        !self.independent || ry & 3 == 0 || (ry >= 8 && ry as usize / 4 + height + 3 <= self.y.rows)
    }

    // P_Skip is always list 0 index zero, even if another reference
    // has a zero vector to the left or above.
    pub(super) fn predictors(&self, index: usize) -> (Mv, Mv) {
        let cols = self.y.stride / 16;
        let left = !index.is_multiple_of(cols);
        let top = index >= cols;
        let at = |i: usize, part: usize| {
            self.motion[i].map(|m| {
                (
                    self.cell(i, part % 2 * 3, part / 2 * 3, m),
                    self.meta[i].older,
                )
            })
        };
        let a = left.then(|| at(index - 1, 1)).flatten();
        let b = top.then(|| at(index - cols, 2)).flatten();
        let c = if !top {
            None
        } else if index % cols + 1 < cols {
            at(index - cols + 1, 2)
        } else if left {
            at(index - cols - 1, 3)
        } else {
            None
        };
        let predictor = Mv::matching([a, b, c], false, !top);
        let zero = Some((Mv::default(), false));
        let skip = if !left || !top || a == zero || b == zero {
            Mv::default()
        } else {
            predictor
        };
        (predictor, skip)
    }

    pub(super) fn search<'a>(
        &mut self,
        reference: &'a Picture,
        plane: Plane<'_>,
        [x, y]: [usize; 2],
        subpixel: bool,
        qp: u8,
        path: Option<(&crate::lookahead::MotionPath<'_>, usize)>,
    ) -> Prediction<'a> {
        let index = y / 16 * (self.y.stride / 16) + x / 16;
        let (predictor, skip) = self.predictors(index);
        let price = if self.priced_search() {
            // Very coarse quantizers should not suppress the search for a
            // good predictor. Leave headroom for a last-resort VBV retry.
            let cap = if !self.high && qp >= 46 {
                self.search_policy
                    .coarse
                    .map_or(u32::MAX, |p| u32::from(p.vector_price_cap))
            } else {
                u32::from(self.search_policy.vector_price_cap)
            };
            super::decision::lambda(qp).clamp(1, cap)
        } else {
            0
        };
        let r = &reference.y;
        let width = (r.width - x).min(16);
        let height = (r.height - y).min(16);
        let source = Plane8::new(
            Plane {
                data: &plane.data[y * plane.stride + x..],
                stride: plane.stride,
            },
            width,
            height,
        )
        .expect("visible input block");
        let coded = r.coded();
        let mut best = Mv::default();
        let mut lowest = u32::MAX;
        // Bounded diamond search. Every candidate covers a complete padded MB.
        let round = |mv: Mv| Mv((mv.0 + 2) & !3, (mv.1 + 2) & !3);
        let evaluate = |mv: Mv, best: &mut Mv, lowest: &mut u32| {
            let mv = round(mv);
            let rx = (x as i32 + mv.0 / 4) as usize;
            let ry = ((y + r.origin) as i32 + mv.1 / 4) as usize;
            if rx > r.stride - 16
                || ry > r.rows - 16
                || mv.0.abs() > 4 * reference.range()
                || mv.1.abs() > 4 * reference.vertical_range()
            {
                return;
            }
            let bias = vector_cost(mv, predictor, price, self.search_policy.zero_penalty, false);
            if bias >= *lowest {
                return;
            }
            let cost = bias
                + r.dsp
                    .luma_sad(
                        source,
                        coded,
                        [rx * 4, ry * 4],
                        Sampling::Full,
                        *lowest - bias,
                    )
                    .expect("bounded integer candidate");
            if cost >= *lowest {
                return;
            }
            *best = mv;
            *lowest = cost;
        };
        evaluate(predictor, &mut best, &mut lowest);
        if round(predictor) != Mv::default() {
            evaluate(Mv::default(), &mut best, &mut lowest);
        }
        let hint = self.hints[x / STRIP];
        if lowest > price * 24
            && let Some(&v) = self.guides.get(index)
            && v != hint
            && v != Mv::default()
            && v != best
        {
            evaluate(v, &mut best, &mut lowest);
        }
        if self.priced_search()
            && lowest > price * 48
            && let Some(mvs) = reference.motion[index]
            && round(mvs[0]) != round(predictor)
            && round(mvs[0]) != Mv::default()
        {
            evaluate(mvs[0], &mut best, &mut lowest);
        }
        if self.priced_search() && hint != Mv::default() && hint != predictor {
            evaluate(hint, &mut best, &mut lowest);
        }
        // At a motion boundary the median can hide the vector of the
        // moving object. Seed the diamond on both sides of that boundary.
        // Right and below have not been coded yet, so take those vectors
        // from the collocated neighbourhood of the last reference.
        let seeded = self.high && lowest > price * 64;
        if seeded {
            let cols = r.stride / 16;
            if let Some((path, global)) = path
                && let Some([dx, dy]) = path.displacement(global, cols)
                && (dx != 0 || dy != 0)
                && Mv(dx, dy) != best
                && Mv(dx, dy) != hint
            {
                evaluate(Mv(dx, dy), &mut best, &mut lowest);
            }
            // These neighbours have not been encoded yet. Their source
            // trajectories can reveal motion absent from the last anchor.
            if self.search_policy.temporal_neighbors
                && lowest > price * 64
                && let Some((path, global)) = path
            {
                let mut last = Mv::default();
                for [dx, dy] in path.neighbors(global, cols) {
                    let mv = Mv(dx, dy);
                    if mv != Mv::default()
                        && mv != last
                        && mv != best
                        && mv != hint
                        && mv != round(predictor)
                    {
                        evaluate(mv, &mut best, &mut lowest);
                        last = mv;
                    }
                }
            }
            let right = index % cols + 1 < cols;
            let at = |field: &[Option<[Mv; 4]>], i: usize, part: usize| {
                field.get(i).copied().flatten().map(|m| m[part])
            };
            for candidate in [
                right.then(|| at(&reference.motion, index + 1, 0)).flatten(),
                at(&reference.motion, index + cols, 0),
                (x != 0).then(|| at(&self.motion, index - 1, 1)).flatten(),
                (y != 0)
                    .then(|| at(&self.motion, index - cols, 2))
                    .flatten(),
                (y != 0 && right)
                    .then(|| at(&self.motion, index - cols + 1, 2))
                    .flatten(),
            ]
            .into_iter()
            .flatten()
            {
                if candidate != predictor
                    && candidate != hint
                    && candidate != best
                    && candidate != Mv::default()
                {
                    evaluate(candidate, &mut best, &mut lowest);
                }
            }
        }
        // A good whole-block match leaves little error for a wider search
        // to recover. Use the same QP scale as the partition decisions.
        let simple_limit =
            price * (width * height) as u32 / u32::from(self.search_policy.early_exit_divisor);
        #[cfg(feature = "residual-stats")]
        let seed_cost = lowest;
        let projected = self.search_policy.strategy == crate::tuning::MotionSearch::Projected;
        // A regional motion estimate has already visited the coarse grid.
        // Spend one diamond at two pixels and one at a single pixel.
        let steps = [16, 8, 4].into_iter().skip(usize::from(projected));
        let rounds = if projected {
            1
        } else {
            self.search_policy.diamond_iterations
        };
        for step in steps {
            let mut prior = best;
            for _ in 0..rounds {
                if lowest <= simple_limit {
                    break;
                }
                #[cfg(feature = "residual-stats")]
                {
                    self.search_stats.rounds += 1;
                }
                let Mv(a, b) = best;
                let neighbours = [
                    Mv(a - step, b),
                    Mv(a + step, b),
                    Mv(a, b - step),
                    Mv(a, b + step),
                ];
                // Score a complete interior diamond in one pass. Keep
                // candidate order and strict ties identical to the fallback.
                if a.abs() + step <= 4 * reference.range()
                    && b.abs() + step <= 4 * reference.vertical_range()
                    && let Some(scores) = r.dsp.diamond_costs(
                        source,
                        coded,
                        [
                            (x as i32 + a / 4) as usize,
                            ((y + r.origin) as i32 + b / 4) as usize,
                        ],
                        step as usize / 4,
                    )
                {
                    for (mv, sad) in neighbours.into_iter().zip(scores) {
                        let cost = u32::from(sad)
                            + vector_cost(
                                mv,
                                predictor,
                                price,
                                self.search_policy.zero_penalty,
                                false,
                            );
                        if cost < lowest {
                            best = mv;
                            lowest = cost;
                        }
                    }
                } else {
                    for mv in neighbours {
                        // The previous centre cannot beat a tighter bound.
                        if mv != prior {
                            evaluate(mv, &mut best, &mut lowest);
                        }
                    }
                }
                prior = Mv(a, b);
                if best == prior {
                    break;
                }
            }
        }
        #[cfg(feature = "residual-stats")]
        {
            self.search_stats.searches += 1;
            self.search_stats.improvements += u32::from(lowest < seed_cost);
        }
        if !self.priced_search()
            && lowest != 0
            && hint != Mv::default()
            && hint != predictor
            && hint != best
        {
            evaluate(hint, &mut best, &mut lowest);
        }
        // A moving window can be smaller than a strip and change direction.
        // First reuse nearby vectors, then probe only unresolved tiles.
        // Only revisit matches with more than 26 SAD cost units per
        // visible pixel. This keeps the extra work off quiet regions.
        let poor = 26 * (width * height) as u32;
        if !seeded && lowest > poor {
            let cols = r.stride / 16;
            for candidate in [
                reference.motion[index].map(|v| v[0]),
                (x != 0)
                    .then(|| self.motion[index - 1])
                    .flatten()
                    .map(|v| v[1]),
                (y != 0)
                    .then(|| self.motion[index - cols])
                    .flatten()
                    .map(|v| v[2]),
            ]
            .into_iter()
            .flatten()
            {
                if candidate != Mv::default()
                    && candidate != best
                    && candidate != predictor
                    && candidate != hint
                {
                    evaluate(candidate, &mut best, &mut lowest);
                    if lowest <= poor {
                        break;
                    }
                }
            }
        }
        if lowest > poor && width == 16 && height == 16 {
            // Probe the tile interior, avoiding newly exposed window edges.
            // The location is independent of QP, so retries share this result.
            let tile = y / TILE * r.width.div_ceil(TILE) + x / TILE;
            let candidate = *self.local_hints[tile].get_or_insert_with(|| {
                let center =
                    |pos: usize, size: usize| (pos / TILE * TILE + (TILE - 16) / 2).min(size - 16);
                r.local_shift(plane, center(x, r.width), center(y, r.height))
            });
            if candidate != Mv::default()
                && candidate != best
                && candidate != predictor
                && candidate != hint
            {
                evaluate(candidate, &mut best, &mut lowest);
            }
        }
        if subpixel && !projected && lowest > simple_limit {
            #[cfg(feature = "residual-stats")]
            {
                self.search_stats.refinements += 1;
            }
            best = reference.refine(
                source,
                [x, y],
                best,
                predictor,
                lowest,
                (price, &self.search_policy),
            );
        }
        Prediction {
            index: Reference::Implicit,
            reference,
            mv: [best; 4],
            mvd: [best.minus(predictor); 4],
            shape: Shape::Whole,
            skip,
            simple: self.priced_search() && lowest <= simple_limit,
            exact_luma: lowest == 0 && width == 16 && height == 16,
        }
    }
}

impl Picture {
    // Shortlist on a staggered sample grid, then verify the winner against
    // the full integer SAD. Restrict block origins to the coded picture.
    fn refine(
        &self,
        source: Plane8<'_>,
        [x, y]: [usize; 2],
        integer: Mv,
        predictor: Mv,
        limit: u32,
        (price, policy): (u32, &crate::tuning::MotionTuning),
    ) -> Mv {
        let coded = self.y.coded();
        let axial = self.y.dsp.axial_costs(
            source,
            coded,
            [
                (x as i32 + integer.0 / 4) as usize,
                ((y + self.y.origin) as i32 + integer.1 / 4) as usize,
            ],
        );
        let cost = |mv: Mv, sparse: bool, stop: u32| {
            let (rx, ry) = (4 * x as i32 + mv.0, 4 * (y + self.y.origin) as i32 + mv.1);
            if rx < 0
                || ry < 0
                || !self.valid_phase(ry)
                || rx as usize > 4 * (self.y.stride - 16)
                || ry as usize > 4 * (self.y.rows - 16)
                || mv.0.abs() > 4 * self.range()
                || mv.1.abs() > 4 * self.vertical_range()
            {
                return u32::MAX;
            }
            let sampling = if sparse {
                Sampling::Staggered
            } else {
                Sampling::Full
            };
            let bias = vector_cost(mv, predictor, price, policy.zero_penalty, sparse);
            if bias >= stop {
                return stop;
            }
            if sparse && let Some(ref scores) = axial {
                let i = match mv.minus(integer) {
                    Mv(-3..=0, 0) => Some(integer.0 - mv.0),
                    Mv(1..=3, 0) => Some(3 + mv.0 - integer.0),
                    Mv(0, -3..=-1) => Some(6 + integer.1 - mv.1),
                    Mv(0, 1..=3) => Some(9 + mv.1 - integer.1),
                    _ => None,
                };
                if let Some(i) = i {
                    return bias + u32::from(scores[i as usize]);
                }
            }
            bias + self
                .y
                .dsp
                .luma_sad(
                    source,
                    coded,
                    [rx as usize, ry as usize],
                    sampling,
                    stop - bias,
                )
                .expect("bounded fractional candidate")
        };
        if policy.projected_refinement {
            // A complete axial batch proves that all thirteen positions
            // fit the reference, including the fractional filter halo.
            // Only the displacement bounds remain to be checked.
            if let Some(scores) = axial
                && integer.0.abs() + 3 <= 4 * self.range()
                && integer.1.abs() + 3 <= 4 * self.vertical_range()
            {
                let axes = projected_axes(integer, |mv, i, _| {
                    u32::from(scores[i])
                        + vector_cost(mv, predictor, price, policy.zero_penalty, true)
                });
                return verify_projection(integer, predictor, limit, axes, cost);
            }
            return projected_motion(integer, predictor, limit, cost);
        }
        let mut best = integer;
        let mut score = cost(best, true, u32::MAX);
        // The predictor is already tested in the half-pel pass. Neither it
        // nor the integer seed can beat a later, lower shortlist score.
        for step in [2, 1] {
            let Mv(a, b) = best;
            for candidate in [
                Mv(a - step, b),
                Mv(a + step, b),
                Mv(a, b - step),
                Mv(a, b + step),
                predictor,
            ] {
                if score == 0 {
                    break;
                }
                if candidate == best
                    || candidate == integer
                    || (step == 1 && candidate == predictor)
                {
                    continue;
                }
                let sad = cost(candidate, true, score);
                if sad < score {
                    score = sad;
                    best = candidate;
                }
            }
        }
        if best != integer && cost(best, false, limit) < limit {
            best
        } else {
            integer
        }
    }
}

// Keep the shortlist on the axes already scored by the DSP batch. A
// diagonal can have two moderate components even when a greedy half-pel
// step would select the other axis. Verify it on the full grid before use.
fn projected_motion(
    integer: Mv,
    predictor: Mv,
    limit: u32,
    mut cost: impl FnMut(Mv, bool, u32) -> u32,
) -> Mv {
    let axes = projected_axes(integer, |mv, _, bound| cost(mv, true, bound));
    verify_projection(integer, predictor, limit, axes, cost)
}

/// The native kernel and the staggered scalar fallback cover exactly
/// the same thirteen locations. Positions here are full luma pixels.
pub(super) fn project(
    reference: &Component,
    source: Plane8<'_>,
    [x, y]: [usize; 2],
    centre: Mv,
    price: impl Fn(Mv, u32) -> u32,
) -> Option<[Mv; 2]> {
    if x < 3 || y < 3 || x + 19 > reference.stride || y + 19 > reference.rows {
        return None;
    }
    let coded = reference.coded();
    let batch = reference.dsp.axial_costs(source, coded, [x, y]);
    Some(projected_axes(centre, |mv, i, _| {
        let sad = if let Some(values) = &batch {
            u32::from(values[i])
        } else {
            let Mv(dx, dy) = mv.minus(centre);
            let pos = [(x as i32 * 4 + dx) as usize, (y as i32 * 4 + dy) as usize];
            reference
                .dsp
                .luma_sad(source, coded, pos, Sampling::Staggered, u32::MAX)
                .expect("checked projection footprint")
        };
        price(mv, sad)
    }))
}

impl Picture {
    /// Defer fractional verification until the SATD matrix can serve
    /// both the whole prediction and every legal split.
    pub(super) fn project_anchor(
        &self,
        p: &mut Prediction<'_>,
        src: &super::Luma16,
        at: [usize; 2],
        price: u32,
    ) -> Option<Mv> {
        let source = Plane8::new(
            Plane {
                data: src.as_flattened(),
                stride: 16,
            },
            16,
            16,
        )
        .unwrap();
        let centre = p.mv[0];
        let predictor = centre.minus(p.mvd[0]);
        let policy = &self.search_policy;
        let price = price.min(u32::from(policy.vector_price_cap));
        let [single, joint] = project(
            &p.reference.y,
            source,
            at.map(|n| n / 4),
            centre,
            |v, sad| sad + vector_cost(v, predictor, price, policy.zero_penalty, true),
        )?;
        if !p.reference.valid_phase(at[1] as i32 + joint.1 - centre.1) {
            return None;
        }
        p.mv = [joint; 4];
        p.mvd = [joint.minus(predictor); 4];
        (single != joint).then_some(single)
    }
}

#[inline]
pub(super) fn projected_axes(integer: Mv, mut cost: impl FnMut(Mv, usize, u32) -> u32) -> [Mv; 2] {
    let centre = cost(integer, 0, u32::MAX);
    let mut score = centre;
    let mut best = integer;
    let mut projected = integer;
    for horizontal in [true, false] {
        let mut axis = centre;
        let offset = if horizontal { 0 } else { 6 };
        // The DSP returns negative offsets first, in order of magnitude.
        // Keep half samples ahead of quarter samples on a cost tie.
        for (d, index) in [(-2, 2), (2, 5), (-1, 1), (1, 4), (-3, 3), (3, 6)] {
            let mv = if horizontal {
                Mv(integer.0 + d, integer.1)
            } else {
                Mv(integer.0, integer.1 + d)
            };
            let value = cost(mv, offset + index, axis);
            if value < axis {
                axis = value;
                if horizontal {
                    projected.0 = mv.0;
                } else {
                    projected.1 = mv.1;
                }
                if value < score {
                    best = mv;
                    score = value;
                }
            }
        }
    }
    [best, projected]
}

#[inline]
fn verify_projection(
    integer: Mv,
    predictor: Mv,
    limit: u32,
    [best, projected]: [Mv; 2],
    mut cost: impl FnMut(Mv, bool, u32) -> u32,
) -> Mv {
    let mut winner = integer;
    let mut bound = limit;
    let choices = [best, projected, predictor];
    for (i, &mv) in choices.iter().enumerate() {
        if mv == integer || choices[..i].contains(&mv) {
            continue;
        }
        let c = cost(mv, false, bound);
        if c < bound {
            winner = mv;
            bound = c;
        }
    }
    winner
}

#[test]
fn axial_batch_indices_preserve_position_and_tie_order() {
    let origin = Mv(-8, 12);
    let mut seen = Vec::new();
    let [best, projection] = projected_axes(origin, |mv, index, _| {
        seen.push(index);
        let expected = match index {
            0 => Mv(0, 0),
            1..=3 => Mv(-(index as i32), 0),
            4..=6 => Mv(index as i32 - 3, 0),
            7..=9 => Mv(0, 6 - index as i32),
            10..=12 => Mv(0, index as i32 - 9),
            _ => unreachable!(),
        };
        assert_eq!(mv.minus(origin), expected);
        if index == 0 { 100 } else { 10 }
    });
    assert_eq!(seen, [0, 2, 5, 1, 4, 3, 6, 8, 11, 7, 10, 9, 12]);
    assert_eq!(best, Mv(-10, 12));
    assert_eq!(projection, Mv(-10, 10));
}

#[test]
fn projected_motion_checks_diagonal_and_predictor_once_and_keeps_ties() {
    let origin = Mv(4, 8);
    let diagonal = Mv(5, 6);
    let mut verified = Vec::new();
    let winner = projected_motion(origin, diagonal, 50, |mv, sparse, _| {
        if sparse {
            return match mv {
                Mv(5, 8) => 10,
                Mv(4, 6) => 11,
                _ => 20,
            };
        }
        verified.push(mv);
        if mv == diagonal { 49 } else { 50 }
    });
    assert_eq!(verified, [Mv(5, 8), diagonal]);
    assert_eq!(winner, diagonal);
    for cost in [50, u32::MAX] {
        assert_eq!(
            projected_motion(origin, diagonal, 50, |_, _, _| cost),
            origin
        );
    }
}

impl Component {
    // Motion compensation addresses the complete coded reference, including
    // reconstructed crop padding. Visible input and output views stay separate.
    #[inline]
    pub(super) fn coded(&self) -> Plane8<'_> {
        Plane8::new(
            Plane {
                data: &self.pixels.data,
                stride: self.stride,
            },
            self.stride,
            self.rows,
        )
        .expect("allocated coded reference")
    }

    #[inline]
    pub(super) fn predict_chroma_mb(&self, x: usize, y: usize, mv: Mv) -> super::Chroma8 {
        let position = [
            (x as i32 * 8 + mv.0) as usize,
            ((y + self.origin) as i32 * 8 + mv.1) as usize,
        ];
        self.dsp
            .chroma_pixels(self.coded(), position)
            .expect("validated chroma motion")
    }

    #[inline]
    pub(super) fn predict(&self, x: usize, y: usize, mv: Mv, chroma: bool) -> Block {
        let scale = if chroma { 8 } else { 4 };
        let position = [
            (x as i32 * scale + mv.0) as usize,
            ((y + self.origin) as i32 * scale + mv.1) as usize,
        ];
        if chroma {
            self.dsp.chroma_4x4(self.coded(), position)
        } else {
            self.dsp.luma_4x4(self.coded(), position)
        }
        .expect("motion candidates stay inside the coded reference")
    }
}

#[test]
fn shared_hint_recovers_long_pan_without_widening_local_probes() {
    use wmedia_core::Video;
    let size = Video {
        width: 256.try_into().unwrap(),
        height: 128.try_into().unwrap(),
    };
    let mut reference = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
    let mut current = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
    let mut seed = 7u32;
    for v in reference.y.pixels.iter_mut() {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *v = (seed >> 24) as u8;
    }
    let mut src = reference.y.pixels.to_vec();
    for row in src.chunks_mut(256) {
        row.rotate_right(25);
    }
    let plane = Plane {
        data: &src,
        stride: 256,
    };
    current.high = true;
    reference.high = true;
    for sparse in [false, true] {
        current.search_policy.sparse_hints = sparse;
        current.prepare_motion(plane, &reference, false);
        assert_eq!(current.hints[0], Mv(-100, 0));
        let candidate = current.search(&reference, plane, [64, 48], true, 30, None);
        assert_eq!(candidate.mv, [Mv(-100, 0); 4]);
    }
}

#[test]
fn axis_search_keeps_quiet_cutoff_and_first_exact_tie() {
    let size = wmedia_core::Video {
        width: 96.try_into().unwrap(),
        height: 96.try_into().unwrap(),
    };
    let mut reference = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
    let mut pixels = [0; 100 * 96];
    // Every axial neighbour is an exact match. Also cover a stationary
    // left half where moving the samples ahead changes the scan order.
    for (start, contrast, expected) in [(0, 5, Mv::default()), (0, 6, Mv(0, 4)), (48, 32, Mv(0, 4))]
    {
        for y in 0..96 {
            for x in 0..96 {
                let d = if x >= start { contrast } else { 0 };
                let a = if (x + y) % 2 == 0 { d } else { 0 };
                reference.y.pixels[y * 96 + x] = a;
                pixels[y * 100 + x] = d - a;
            }
        }
        let plane = Plane {
            data: &pixels,
            stride: 100,
        };
        for sparse in [false, true] {
            assert_eq!(reference.y.axis_shift(plane, 0, 96, 48, sparse), expected);
        }
    }
}

#[test]
fn motion_crosses_slice_edges_but_reconstruction_keeps_local_rows() {
    let size = wmedia_core::Video {
        width: 16.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::scalar();
    let mut top = Picture::band(size, dsp, [0, 16]);
    let mut center = Picture::band(size, dsp, [16, 16]);
    let mut bottom = Picture::band(size, dsp, [16, 0]);
    center.independent = true;
    for (above, below) in [(40, 180), (90, 130)] {
        for (band, value) in [(&mut top, above), (&mut center, 100), (&mut bottom, below)] {
            band.y.pixels.fill(value);
            band.uv[0].pixels.fill(value);
            band.uv[1].pixels.fill(255 - value);
        }
        Picture::link_rows(&mut top, &mut center);
        Picture::link_rows(&mut center, &mut bottom);
        assert_eq!(center.planes()[0].data, &[100; 256]);
        for (offset, value) in [(-4, above), (4, below)] {
            let mut input = [100; 256];
            let row = if offset < 0 { 0 } else { 12 };
            input[row * 16..row * 16 + 64].fill(value);
            let mut current = Picture::new(size, dsp);
            let p = current.search(
                &center,
                Plane {
                    data: &input,
                    stride: 16,
                },
                [0, 0],
                true,
                20,
                None,
            );
            assert_eq!(p.mv, [Mv(0, offset * 4); 4]);
            let uv = center.uv[1].predict(0, if offset < 0 { 0 } else { 4 }, p.mv[0], true);
            let idx = if offset < 0 { 0 } else { 12 };
            assert_eq!(uv[idx], i32::from(255 - value));
        }
    }
}

#[test]
fn motion_boundary_can_recover_a_non_median_translation() {
    let size = wmedia_core::Video {
        width: 96.try_into().unwrap(),
        height: 48.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::scalar();
    let mut reference = Picture::new(size, dsp);
    let mut current = Picture::new(size, dsp);
    reference.high = true;
    current.high = true;
    let mut noise = 17u32;
    for v in reference.y.pixels.iter_mut() {
        noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
        *v = (noise >> 24) as u8;
    }
    let mut shifted = reference.y.pixels.to_vec();
    for row in shifted.as_chunks_mut::<96>().0 {
        row.rotate_left(29);
    }
    let plane = Plane {
        data: &shifted,
        stride: 96,
    };
    let idx = 8;
    let zero = Mv::default();
    let shift = Mv(29 * 4, 0);
    // Stationary left and top. Only the top-right block belongs to the object.
    current.motion[idx - 1] = Some([zero; 4]);
    current.motion[idx - 6] = Some([zero; 4]);
    current.motion[idx - 5] = Some([shift; 4]);
    assert_eq!(current.predictors(idx), (zero, zero));
    let search = |p: &mut Picture, r: &Picture| p.search(r, plane, [32, 16], true, 30, None).mv;
    assert_eq!(search(&mut current, &reference), [shift; 4]);
    current.motion[idx - 5] = None;
    reference.motion[idx + 1] = Some([shift; 4]);
    assert_eq!(search(&mut current, &reference), [shift; 4]);
}

#[test]
fn matching_reference_overrides_the_median_and_skip_uses_index_zero() {
    let slow = Some((Mv(8, 4), false));
    let fast = Some((Mv(16, 8), true));
    let zero = Some((Mv::default(), true));
    assert_eq!(Mv::matching([fast, slow, slow], true, false), Mv(16, 8));
    assert_eq!(Mv::matching([fast, slow, zero], false, false), Mv(8, 4));
    assert_eq!(
        Mv::matching([fast, None, None], false, false),
        Mv::default()
    );
    assert_eq!(Mv::matching([fast, None, None], false, true), Mv(16, 8));
    let size = wmedia_core::Video {
        width: 48.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let mut pic = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
    pic.motion[3] = Some([Mv::default(); 4]);
    pic.motion[1] = Some([Mv(8, 4); 4]);
    pic.motion[2] = Some([Mv(8, 4); 4]);
    assert_eq!(pic.predictors(4).1, Mv::default());
    pic.meta[3].older = true;
    assert_eq!(pic.predictors(4).1, Mv(8, 4));
}

#[test]
fn zero_motion_penalty_is_signed_and_scaled_with_sampling() {
    let zero = Mv::default();
    let step = Mv(4, 0);
    assert_eq!(vector_cost(zero, zero, 8, 3, false), 24);
    assert_eq!(vector_cost(zero, zero, 8, 3, true), 6);
    assert_eq!(vector_cost(step, step, 8, -3, false), 24);
    assert_eq!(vector_cost(step, step, 8, 3, false), 0);
    assert_eq!(vector_cost(zero, zero, 8, i8::MIN, false), 0);
}

#[test]
fn scroll_hint_crosses_both_slice_boundaries_with_odd_distance_and_stride() {
    let dsp = wmedia_dsp::h264::DspFns::scalar();
    let size = wmedia_core::Video {
        width: 128.try_into().unwrap(),
        height: 128.try_into().unwrap(),
    };
    let mut current = Picture::new(size, dsp);
    current.high = true;
    let policy = crate::tuning::ScrollSearch {
        distance: 97,
        ..Default::default()
    };
    current.search_policy.scroll = Some(policy);
    let [mut top, mut middle, mut bottom] = [[0, 128], [128, 128], [128, 0]].map(|extra| {
        let mut p = Picture::band(size, dsp, extra);
        p.high = true;
        p.independent = true;
        p.search_policy = current.search_policy;
        p.prepare_anchor(extra, p.search_policy);
        p
    });
    let mut seed = 13u32;
    for picture in [&mut top, &mut middle, &mut bottom] {
        for sample in picture.y.pixels.iter_mut() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *sample = (seed >> 24) as u8;
        }
    }
    Picture::link_rows(&mut top, &mut middle);
    Picture::link_rows(&mut middle, &mut bottom);
    assert_eq!(middle.y.origin, 102);
    assert_eq!(middle.uv[0].origin, 51);
    let rows = [&top, &middle, &bottom].map(|p| &p.y.pixels[..]).concat();
    for dy in [-97i32, 97] {
        let mut input = vec![255u8; 131 * 128];
        for (j, row) in input.chunks_mut(131).enumerate() {
            let pos = (128 + dy + j as i32) as usize * 128;
            row[..128].copy_from_slice(&rows[pos..pos + 128]);
        }
        let plane = Plane {
            data: &input,
            stride: 131,
        };
        current.prepare_motion(plane, &middle, false);
        let expected = Mv(0, dy * 4);
        assert_eq!(current.hints[0], expected);
        let y = if dy < 0 { 0 } else { 112 };
        let p = current.search(&middle, plane, [16, y], true, 26, None);
        assert_eq!(p.mv, [expected; 4]);
        current.prepare_motion(middle.y.view(), &middle, false);
        assert_eq!(current.hints[0], Mv::default());
    }
    middle.prepare_anchor([128, 128], Default::default());
    assert_eq!(middle.y.origin, PAN + 4);
    assert_eq!(middle.y.view().data.len(), 128 * 128);
}

#[test]
fn source_scroll_requires_matching_strips_and_handles_cropped_rows() {
    use crate::tuning::ScrollSearch;
    let policy = ScrollSearch::default();
    let (w, h) = (512, 540);
    let mut seed = 42u32;
    let pixels: Vec<u8> = (0..w * h)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as u8
        })
        .collect();
    let reference = Plane {
        data: &pixels,
        stride: w,
    };
    let mut target = vec![0; (h - 1) * (w + 8) + w];
    let detects = |data: &[u8]| {
        policy.detect_scroll(
            reference,
            Plane {
                data,
                stride: w + 8,
            },
            w,
            h,
        )
    };
    assert!(!policy.detect_scroll(reference, reference, w, h));
    for dy in [-83isize, 131] {
        for column in [0, STRIP] {
            for y in 0..h {
                let src = y.wrapping_add_signed(dy).min(h - 1) * w + column;
                let dst = y * (w + 8) + column;
                target[dst..dst + STRIP].copy_from_slice(&pixels[src..src + STRIP]);
            }
            assert_eq!(detects(&target), column != 0);
        }
    }
}

#[test]
fn quiet_search_requires_exact_matches_and_remains_local() {
    use crate::tuning::{MotionTuning, QuietSearch};
    let size = wmedia_core::Video {
        width: 64.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::scalar();
    let reference = Picture::new(size, dsp);
    let mut current = Picture::new(size, dsp);
    current.independent = true;
    let policy = MotionTuning {
        simple_skip_discount: 12,
        quiet: Some(QuietSearch::default()),
        ..Default::default()
    };
    for (value, high, reduced) in [(0, false, true), (1, false, false), (0, true, false)] {
        current.high = high;
        current.search_policy = policy;
        let pixels = [value; 64 * 32];
        current.prepare_motion(
            Plane {
                data: &pixels,
                stride: 64,
            },
            &reference,
            true,
        );
        assert!(current.quiet);
        if reduced {
            let quiet = policy.quiet.unwrap();
            assert_eq!(
                current.search_policy.simple_skip_discount,
                quiet.skip_discount
            );
            assert_eq!(
                current.search_policy.diamond_iterations,
                quiet.diamond_iterations
            );
            assert_eq!(
                current.search_policy.partition_threshold,
                quiet.partition_threshold
            );
            assert_eq!(
                current.search_policy.early_exit_divisor,
                quiet.early_exit_divisor
            );
        } else {
            assert_eq!(current.search_policy, policy);
        }
    }
}

#[test]
fn reference_midpoint_sets_its_own_search_margins() {
    use crate::{CodingTools, EncodingMode, Entropy, H264Encoder, RateControl};
    use wmedia_core::{Encoder, FramePool, Output, Session, TimeBase, Timestamp, Video, Yuv420p};
    let size = Video {
        width: 64.try_into().unwrap(),
        height: 256.try_into().unwrap(),
    };
    let tb = TimeBase::new(1, 30).unwrap();
    let mut encoder = H264Encoder::high(
        size,
        tb,
        tb,
        60,
        RateControl::Crf(28),
        CodingTools {
            entropy: Entropy::Cabac,
            mode_decision: true,
            subpixel: true,
            variance_aq: true,
        },
        2.try_into().unwrap(),
    )
    .unwrap();
    encoder.set_encoding_mode(EncodingMode::Recording).unwrap();
    encoder.set_rdo(true).unwrap();
    encoder.set_max_b_frames(3).unwrap();
    encoder.set_b_pyramid(true).unwrap();
    let mut policy = encoder.tuning();
    policy.groups.full_span = true;
    policy.groups.motion_floor = 0;
    policy.motion.scroll = Some(Default::default());
    encoder.set_tuning(policy).unwrap();
    let mut input = FramePool::<Yuv420p>::new(size, 5).unwrap();
    for i in 0..5 {
        let mut frame = input.try_acquire().unwrap();
        frame.plane_mut(0).unwrap().0.fill(80 + i * 4);
        let mut frame = frame.freeze();
        frame.pts = Some(Timestamp {
            time_base: tb,
            ticks: i64::from(i),
        });
        encoder.send(frame).unwrap();
    }
    encoder.finish().unwrap();
    for pts in [0, 4, 2] {
        let Output::Ready(packet) = encoder.receive().unwrap() else {
            panic!()
        };
        assert_eq!(packet.timing.pts, Some(pts));
    }
    // The recycling order cannot decide how far the two children
    // can search across the midpoint's band boundary.
    let lower = encoder.bands[1].displayed();
    assert_eq!(lower.y.origin, 128);
    assert_eq!(lower.uv[0].origin, 64);
    assert_eq!(lower.uv[1].origin, 64);
}
