//! The probabilities of all symbols, how the compressed header changes them,
//! and how they adapt to a picture.
use super::tables::*;
use crate::bits::Bits;
use wmedia_vp9::{Filter, Header};

/// Two entries for each node. Zero and less end the tree with a value.
pub(super) type Tree = [i8];

pub(super) const INTRA_MODES: &Tree = &[
    0, 2, -9, 4, -1, 6, 8, 12, -2, 10, -4, -5, -3, 14, -8, 16, -6, -7,
];
pub(super) const INTER_MODES_TREE: &Tree = &[-2, 2, 0, 4, -1, -3];
pub(super) const THREE: &Tree = &[0, 2, -1, -2];
pub(super) const FOUR: &Tree = &[0, 2, -1, 4, -2, -3];
pub(super) const SEGMENTS: &Tree = &[2, 4, 6, 8, 10, 12, 0, -1, -2, -3, -4, -5, -6, -7];
pub(super) const CLASSES: &Tree = &[
    0, 2, -1, 4, 6, 8, -2, -3, 10, 12, -4, -5, -6, 14, 16, 18, -7, -8, -9, -10,
];

#[inline(always)]
pub(super) fn read_tree(bits: &mut Bits<'_>, tree: &Tree, p: &[u8]) -> usize {
    let mut at = 0;
    loop {
        let next = tree[at + usize::from(bits.read(p[at >> 1]))];
        if next <= 0 {
            return usize::from(next.unsigned_abs());
        }
        at = next as usize;
    }
}

/// For one direction of a motion vector.
#[derive(Clone, Debug)]
pub(super) struct Component {
    pub sign: u8,
    pub classes: [u8; 10],
    pub first: u8,
    pub bits: [u8; 10],
    pub first_fraction: [[u8; 3]; 2],
    pub fraction: [u8; 3],
    pub first_precise: u8,
    pub precise: u8,
}

pub(super) type Coefficients = Bands<[u8; 3]>;
/// By the size of the transform, luma or chroma, intra or inter, band and
/// context.
type Bands<T> = [[[[[T; 6]; 6]; 2]; 2]; 4];

#[derive(Clone, Debug)]
pub(super) struct Probabilities {
    pub transforms: [[[u8; 3]; 2]; 3],
    pub coefficients: Coefficients,
    pub skip: [u8; 3],
    pub inter_modes: [[u8; 3]; 7],
    pub filters: [[u8; 2]; 4],
    pub inter: [u8; 4],
    pub compound: [u8; 5],
    pub single: [[u8; 2]; 5],
    pub pair: [u8; 5],
    pub luma_modes: [[u8; 9]; 4],
    pub chroma_modes: [[u8; 9]; 10],
    pub partitions: [[u8; 3]; 16],
    pub joints: [u8; 3],
    /// First for rows.
    pub vectors: [Component; 2],
}

impl Default for Probabilities {
    fn default() -> Self {
        let component = |classes, first| Component {
            sign: 128,
            classes,
            first,
            bits: [136, 140, 148, 160, 176, 192, 224, 234, 234, 240],
            first_fraction: [[128, 128, 64], [96, 112, 64]],
            fraction: [64, 96, 64],
            first_precise: 160,
            precise: 128,
        };
        Self {
            transforms: [
                [[100, 0, 0], [66, 0, 0]],
                [[20, 152, 0], [15, 101, 0]],
                [[3, 136, 37], [5, 52, 13]],
            ],
            coefficients: COEFFICIENTS,
            skip: [192, 128, 64],
            inter_modes: INTER_MODES,
            filters: [[235, 162], [36, 255], [34, 3], [149, 144]],
            inter: [9, 102, 187, 225],
            compound: [239, 183, 119, 96, 41],
            single: [[33, 16], [77, 74], [142, 142], [172, 170], [238, 247]],
            pair: [50, 126, 123, 221, 226],
            luma_modes: LUMA_MODES,
            chroma_modes: CHROMA_MODES,
            partitions: PARTITIONS,
            joints: [32, 64, 96],
            vectors: [
                component([224, 144, 192, 168, 192, 176, 192, 198, 198, 245], 216),
                component([216, 128, 176, 160, 176, 176, 192, 198, 198, 208], 208),
            ],
        }
    }
}

/// How blocks choose their references.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Prediction {
    Single,
    Pair,
    /// Each block says it.
    Choice,
}

/// What else the compressed header tells.
#[derive(Clone, Copy, Debug)]
pub(super) struct Modes {
    /// Largest transform.
    pub transform: u8,
    /// Each block chooses one up to the largest.
    pub choice: bool,
    pub prediction: Prediction,
}

/// Whether two references can have different directions.
fn allows_pairs(header: &Header) -> bool {
    header.sign_bias[1..]
        .iter()
        .any(|b| *b != header.sign_bias[0])
}

fn inverse_recenter(v: i32, m: i32) -> i32 {
    match v {
        _ if v > 2 * m => v,
        _ if v & 1 == 1 => m - (v + 1) / 2,
        _ => m + v / 2,
    }
}

fn update(bits: &mut Bits<'_>, p: &mut u8) {
    if !bits.read(252) {
        return;
    }
    let delta = if !bits.bit() {
        bits.number(4)
    } else if !bits.bit() {
        bits.number(4) + 16
    } else if !bits.bit() {
        bits.number(5) + 32
    } else {
        let v = bits.number(7);
        64 + if v < 65 {
            v
        } else {
            v * 2 - 65 + bits.number(1)
        }
    };
    // Twenty coarse steps go first, then all others.
    let delta = match delta as i32 {
        v @ 0..20 => 7 + 13 * v,
        v => {
            let v = v - 19;
            // Skip the values of the coarse steps.
            (v + (v + 5) / 12).min(253)
        }
    };
    let m = i32::from(*p) - 1;
    *p = match 2 * m <= 255 {
        true => 1 + inverse_recenter(delta, m),
        false => 255 - inverse_recenter(delta, 254 - m),
    } as u8;
}

fn update_all<'a>(bits: &mut Bits<'_>, p: impl IntoIterator<Item = &'a mut u8>) {
    p.into_iter().for_each(|p| update(bits, p));
}

fn replace(bits: &mut Bits<'_>, p: &mut [u8]) {
    for p in p {
        if bits.read(252) {
            *p = (bits.number(7) << 1 | 1) as u8;
        }
    }
}

impl Probabilities {
    /// Read the compressed header behind its marker.
    pub fn read(&mut self, bits: &mut Bits<'_>, header: &Header, lossless: bool) -> Modes {
        let mut transform = 0;
        let mut choice = false;
        if !lossless {
            transform = bits.number(2) as u8;
            choice = transform == 3 && bits.bit();
        }
        if choice {
            for (size, sets) in self.transforms.iter_mut().enumerate() {
                update_all(bits, sets.iter_mut().flat_map(|p| &mut p[..=size]));
            }
        }
        for size in &mut self.coefficients[..=usize::from(transform)] {
            if !bits.bit() {
                continue;
            }
            for bands in size.iter_mut().flatten() {
                for (band, contexts) in bands.iter_mut().enumerate() {
                    let count = if band == 0 { 3 } else { 6 };
                    update_all(bits, contexts[..count].iter_mut().flatten());
                }
            }
        }
        update_all(bits, &mut self.skip);
        let mut prediction = Prediction::Single;
        if !header.is_intra() {
            update_all(bits, self.inter_modes.iter_mut().flatten());
            if header.filter == Filter::Switchable {
                update_all(bits, self.filters.iter_mut().flatten());
            }
            update_all(bits, &mut self.inter);
            if allows_pairs(header) && bits.bit() {
                prediction = match bits.bit() {
                    true => Prediction::Choice,
                    false => Prediction::Pair,
                };
            }
            if prediction == Prediction::Choice {
                update_all(bits, &mut self.compound);
            }
            if prediction != Prediction::Pair {
                update_all(bits, self.single.iter_mut().flatten());
            }
            if prediction != Prediction::Single {
                update_all(bits, &mut self.pair);
            }
            update_all(bits, self.luma_modes.iter_mut().flatten());
            update_all(bits, self.partitions.iter_mut().flatten());
            self.read_vectors(bits, header.high_precision);
        }
        Modes {
            transform,
            choice,
            prediction,
        }
    }

    fn read_vectors(&mut self, bits: &mut Bits<'_>, precise: bool) {
        replace(bits, &mut self.joints);
        for v in &mut self.vectors {
            replace(bits, std::slice::from_mut(&mut v.sign));
            replace(bits, &mut v.classes);
            replace(bits, std::slice::from_mut(&mut v.first));
            replace(bits, &mut v.bits);
        }
        for v in &mut self.vectors {
            replace(bits, v.first_fraction.as_flattened_mut());
            replace(bits, &mut v.fraction);
        }
        if precise {
            for v in &mut self.vectors {
                replace(bits, std::slice::from_mut(&mut v.first_precise));
                replace(bits, std::slice::from_mut(&mut v.precise));
            }
        }
    }

    /// Adapt to the symbols of a picture. `old` are the probabilities before
    /// its header, and `after_key` tells that a keyframe came before it.
    pub fn adapt(
        &mut self,
        old: &Self,
        counts: &Counts,
        header: &Header,
        choice: bool,
        after_key: bool,
    ) {
        let most = match !header.is_intra() && after_key {
            true => 128,
            false => 112,
        };
        for size in 0..4 {
            for kind in 0..4 {
                let (plane, inter) = (kind >> 1, kind & 1);
                let new = self.coefficients[size][plane][inter].as_flattened_mut();
                let old = old.coefficients[size][plane][inter].as_flattened();
                let counts = counts.coefficients[size][plane][inter].as_flattened();
                for ((new, old), count) in new.iter_mut().zip(old).zip(counts) {
                    let [zero, one, more, end, checks] = *count;
                    let branches = [
                        [end, checks.wrapping_sub(end)],
                        [zero, one + more],
                        [one, more],
                    ];
                    for ((new, &old), count) in new.iter_mut().zip(old).zip(branches) {
                        *new = merge(old, count, 24, most);
                    }
                }
            }
        }
        if !header.is_intra() {
            self.adapt_modes(old, counts, header, choice);
        }
    }

    fn adapt_modes(&mut self, old: &Self, counts: &Counts, header: &Header, choice: bool) {
        two(&mut self.inter, &old.inter, &counts.inter);
        two(&mut self.compound, &old.compound, &counts.compound);
        two(&mut self.pair, &old.pair, &counts.pair);
        two(
            self.single.as_flattened_mut(),
            old.single.as_flattened(),
            counts.single.as_flattened(),
        );
        two(&mut self.skip, &old.skip, &counts.skip);
        trees(
            INTER_MODES_TREE,
            &mut self.inter_modes,
            &old.inter_modes,
            &counts.inter_modes,
        );
        trees(
            INTRA_MODES,
            &mut self.luma_modes,
            &old.luma_modes,
            &counts.luma_modes,
        );
        trees(
            INTRA_MODES,
            &mut self.chroma_modes,
            &old.chroma_modes,
            &counts.chroma_modes,
        );
        trees(
            FOUR,
            &mut self.partitions,
            &old.partitions,
            &counts.partitions,
        );
        if header.filter == Filter::Switchable {
            trees(THREE, &mut self.filters, &old.filters, &counts.filters);
        }
        if choice {
            for size in 0..3 {
                let tree = &FOUR[..2 * (size + 1)];
                // The shorter trees end earlier.
                let mut tree: Vec<i8> = tree.to_vec();
                tree[2 * size + 1] = -(size as i8 + 1);
                trees(
                    &tree,
                    &mut self.transforms[size],
                    &old.transforms[size],
                    &counts.transforms[size],
                );
            }
        }
        tree(FOUR, &mut self.joints, &old.joints, &counts.joints);
        for i in 0..2 {
            let (new, old, count) = (&mut self.vectors[i], &old.vectors[i], &counts.vectors[i]);
            new.sign = adapted(old.sign, count.sign);
            tree(CLASSES, &mut new.classes, &old.classes, &count.classes);
            new.first = adapted(old.first, count.first);
            two(&mut new.bits, &old.bits, &count.bits);
            trees(
                FOUR,
                &mut new.first_fraction,
                &old.first_fraction,
                &count.first_fraction,
            );
            tree(FOUR, &mut new.fraction, &old.fraction, &count.fraction);
            if header.high_precision {
                new.first_precise = adapted(old.first_precise, count.first_precise);
                new.precise = adapted(old.precise, count.precise);
            }
        }
    }
}

fn merge(old: u8, [zeros, ones]: [u32; 2], saturation: u32, most: u32) -> u8 {
    let count = zeros + ones;
    if count == 0 {
        return old;
    }
    let p = (u64::from(zeros) * 256 + u64::from(count / 2)) / u64::from(count);
    let p = (p as u32).clamp(1, 255);
    let factor = most * count.min(saturation) / saturation;
    ((u32::from(old) * (256 - factor) + p * factor + 128) >> 8) as u8
}

fn adapted(old: u8, counts: [u32; 2]) -> u8 {
    merge(old, counts, 20, 128)
}

fn two(new: &mut [u8], old: &[u8], counts: &[[u32; 2]]) {
    for ((new, &old), &counts) in new.iter_mut().zip(old).zip(counts) {
        *new = adapted(old, counts);
    }
}

fn tree(tree: &Tree, new: &mut [u8], old: &[u8], counts: &[u32]) {
    fn node(at: usize, tree: &Tree, new: &mut [u8], old: &[u8], counts: &[u32]) -> u32 {
        let branches = [tree[at], tree[at + 1]].map(|next| match next {
            ..=0 => counts[usize::from(next.unsigned_abs())],
            _ => node(next as usize, tree, new, old, counts),
        });
        new[at / 2] = adapted(old[at / 2], branches);
        branches[0] + branches[1]
    }
    node(0, tree, new, old, counts);
}

fn trees<const N: usize, const C: usize>(
    nodes: &Tree,
    new: &mut [[u8; N]],
    old: &[[u8; N]],
    counts: &[[u32; C]],
) {
    for ((new, old), counts) in new.iter_mut().zip(old).zip(counts) {
        tree(nodes, new, old, counts);
    }
}

#[derive(Clone, Default)]
pub(super) struct ComponentCounts {
    pub sign: [u32; 2],
    pub classes: [u32; 11],
    pub first: [u32; 2],
    pub bits: [[u32; 2]; 10],
    pub first_fraction: [[u32; 4]; 2],
    pub fraction: [u32; 4],
    pub first_precise: [u32; 2],
    pub precise: [u32; 2],
}

/// How often each symbol came.
#[derive(Clone, Default)]
pub(super) struct Counts {
    pub transforms: [[[u32; 4]; 2]; 3],
    /// For zero, one, more, the end, and how often it could have been the end.
    pub coefficients: Bands<[u32; 5]>,
    pub skip: [[u32; 2]; 3],
    pub inter_modes: [[u32; 4]; 7],
    pub filters: [[u32; 3]; 4],
    pub inter: [[u32; 2]; 4],
    pub compound: [[u32; 2]; 5],
    pub single: [[[u32; 2]; 2]; 5],
    pub pair: [[u32; 2]; 5],
    pub luma_modes: [[u32; 10]; 4],
    pub chroma_modes: [[u32; 10]; 10],
    pub partitions: [[u32; 4]; 16],
    pub joints: [u32; 4],
    pub vectors: [ComponentCounts; 2],
}

impl Counts {
    /// Add those of another tile.
    pub fn add(&mut self, other: &Self) {
        fn all(a: &mut [u32], b: &[u32]) {
            a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
        }
        macro_rules! add {
            ($($field:ident $(. $flat:ident $other:ident)*),*) => {
                $(all(
                    self.$field.as_mut_slice()$(.$flat())*,
                    other.$field.as_slice()$(.$other())*,
                );)*
            };
        }
        add!(
            transforms.as_flattened_mut as_flattened.as_flattened_mut as_flattened,
            coefficients.as_flattened_mut as_flattened.as_flattened_mut as_flattened
                .as_flattened_mut as_flattened.as_flattened_mut as_flattened
                .as_flattened_mut as_flattened,
            skip.as_flattened_mut as_flattened,
            inter_modes.as_flattened_mut as_flattened,
            filters.as_flattened_mut as_flattened,
            inter.as_flattened_mut as_flattened,
            compound.as_flattened_mut as_flattened,
            single.as_flattened_mut as_flattened.as_flattened_mut as_flattened,
            pair.as_flattened_mut as_flattened,
            luma_modes.as_flattened_mut as_flattened,
            chroma_modes.as_flattened_mut as_flattened,
            partitions.as_flattened_mut as_flattened,
            joints
        );
        for (a, b) in self.vectors.iter_mut().zip(&other.vectors) {
            all(&mut a.sign, &b.sign);
            all(&mut a.classes, &b.classes);
            all(&mut a.first, &b.first);
            all(a.bits.as_flattened_mut(), b.bits.as_flattened());
            all(
                a.first_fraction.as_flattened_mut(),
                b.first_fraction.as_flattened(),
            );
            all(&mut a.fraction, &b.fraction);
            all(&mut a.first_precise, &b.first_precise);
            all(&mut a.precise, &b.precise);
        }
    }
}
