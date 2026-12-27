//! Modes and motion vectors of macroblocks (RFC 6386, sections 8, 11 and 16).
use super::{
    header::{Header, Probabilities},
    tables::{KEY_BLOCK_MODES, MODE_CONTEXTS},
};
use crate::bits::Bits;

/// Row and column in eighths of a luma sample. All values are even.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Vector {
    pub y: i16,
    pub x: i16,
}

impl Vector {
    const ZERO: Self = Self { y: 0, x: 0 };
}

/// Prediction of a whole macroblock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Dc,
    Vertical,
    Horizontal,
    TrueMotion,
    /// Each 4×4 block has its own mode.
    Blocks,
    Inter,
    /// Several vectors.
    Split,
}

/// Prediction of a 4×4 block, with the numbers that tables use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum BlockMode {
    #[default]
    Dc,
    TrueMotion,
    Vertical,
    Horizontal,
    DownLeft,
    DownRight,
    VerticalRight,
    VerticalLeft,
    HorizontalDown,
    HorizontalUp,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Mb {
    pub mode: Mode,
    pub chroma: Mode,
    /// 0 for intra, then the last, the golden and the alternate picture.
    pub reference: u8,
    pub segment: u8,
    /// There are no coefficients.
    pub skip: bool,
    /// A split macroblock has one vector per 4×4 block.
    pub small: bool,
    // The mode is not that for a vector of zero.
    moves: bool,
    // The last one if there are several.
    pub vector: Vector,
    /// Only valid with [Mode::Split].
    pub vectors: [Vector; 16],
    /// In keyframes always valid, otherwise with [Mode::Blocks].
    pub blocks: [BlockMode; 16],
}

impl Mb {
    pub fn has_blocks(&self) -> bool {
        matches!(self.mode, Mode::Blocks | Mode::Split)
    }

    /// Index of the filter level.
    pub fn kind(&self) -> usize {
        match self.mode {
            Mode::Blocks => 0,
            Mode::Split => 3,
            Mode::Inter if self.moves => 2,
            _ => 1,
        }
    }

    /// Repeat the last picture, because the data is gone.
    pub fn conceal(&mut self) {
        *self = Self {
            mode: Mode::Inter,
            reference: 1,
            skip: true,
            ..Self::default()
        };
    }

    /// The largest vertical part of the vectors.
    pub fn lowest(&self) -> i32 {
        i32::from(match self.mode {
            Mode::Split => self.vectors.iter().fold(i16::MIN, |y, v| y.max(v.y)),
            _ => self.vector.y,
        })
    }

    fn vector_at(&self, block: usize) -> Vector {
        match self.mode {
            Mode::Split => self.vectors[block],
            _ => self.vector,
        }
    }
}

/// The macroblocks around the current one.
#[derive(Clone, Copy)]
pub(crate) struct Around<'a> {
    pub left: &'a Mb,
    pub above: &'a Mb,
    pub above_left: &'a Mb,
    /// Vectors that point to the outside by a whole macroblock.
    pub least: [i32; 2],
    pub most: [i32; 2],
}

/// Read one macroblock. `segment` is that of the old map.
pub(crate) fn read(
    header: &Header,
    bits: &mut Bits<'_>,
    around: Around<'_>,
    segment: u8,
    mb: &mut Mb,
) {
    mb.segment = segment;
    if header.update_map {
        let [first, low, high] = header.map_tree;
        mb.segment = match bits.read(first) {
            true => 2 + u8::from(bits.read(high)),
            false => bits.read(low).into(),
        };
    }
    mb.skip = header.skip.is_some_and(|p| bits.read(p));
    mb.vector = Vector::ZERO;
    mb.moves = false;
    if header.key {
        read_key(bits, around, mb);
    } else if bits.read(header.intra) {
        read_inter(header, bits, around, mb);
    } else {
        read_intra(&header.probabilities, bits, mb);
    }
}

fn read_key(bits: &mut Bits<'_>, around: Around<'_>, mb: &mut Mb) {
    mb.reference = 0;
    mb.mode = if !bits.read(145) {
        Mode::Blocks
    } else if !bits.read(156) {
        match bits.read(163) {
            false => Mode::Dc,
            true => Mode::Vertical,
        }
    } else {
        match bits.read(128) {
            false => Mode::Horizontal,
            true => Mode::TrueMotion,
        }
    };
    if mb.mode == Mode::Blocks {
        for i in 0..16 {
            let above = match i {
                0..4 => around.above.blocks[i + 12],
                _ => mb.blocks[i - 4],
            };
            let left = match i % 4 {
                0 => around.left.blocks[i + 3],
                _ => mb.blocks[i - 1],
            };
            mb.blocks[i] = block_mode(bits, &KEY_BLOCK_MODES[above as usize][left as usize]);
        }
    } else {
        mb.blocks = [match mb.mode {
            Mode::Vertical => BlockMode::Vertical,
            Mode::Horizontal => BlockMode::Horizontal,
            Mode::TrueMotion => BlockMode::TrueMotion,
            _ => BlockMode::Dc,
        }; 16];
    }
    mb.chroma = chroma_mode(bits, [142, 114, 183]);
}

fn read_intra(probabilities: &Probabilities, bits: &mut Bits<'_>, mb: &mut Mb) {
    mb.reference = 0;
    let p = &probabilities.luma;
    mb.mode = if !bits.read(p[0]) {
        Mode::Dc
    } else if !bits.read(p[1]) {
        match bits.read(p[2]) {
            false => Mode::Vertical,
            true => Mode::Horizontal,
        }
    } else {
        match bits.read(p[3]) {
            false => Mode::TrueMotion,
            true => Mode::Blocks,
        }
    };
    if mb.mode == Mode::Blocks {
        for mode in &mut mb.blocks {
            *mode = block_mode(bits, &[120, 90, 79, 133, 87, 85, 80, 111, 151]);
        }
    }
    mb.chroma = chroma_mode(bits, probabilities.chroma);
}

fn chroma_mode(bits: &mut Bits<'_>, p: [u8; 3]) -> Mode {
    if !bits.read(p[0]) {
        Mode::Dc
    } else if !bits.read(p[1]) {
        Mode::Vertical
    } else if !bits.read(p[2]) {
        Mode::Horizontal
    } else {
        Mode::TrueMotion
    }
}

fn block_mode(bits: &mut Bits<'_>, p: &[u8; 9]) -> BlockMode {
    if !bits.read(p[0]) {
        BlockMode::Dc
    } else if !bits.read(p[1]) {
        BlockMode::TrueMotion
    } else if !bits.read(p[2]) {
        BlockMode::Vertical
    } else if !bits.read(p[3]) {
        if !bits.read(p[4]) {
            BlockMode::Horizontal
        } else if !bits.read(p[5]) {
            BlockMode::DownRight
        } else {
            BlockMode::VerticalRight
        }
    } else if !bits.read(p[6]) {
        BlockMode::DownLeft
    } else if !bits.read(p[7]) {
        BlockMode::VerticalLeft
    } else if !bits.read(p[8]) {
        BlockMode::HorizontalDown
    } else {
        BlockMode::HorizontalUp
    }
}

fn component(bits: &mut Bits<'_>, p: &[u8; 19]) -> i16 {
    const SIGN: usize = 1;
    const SHORT: usize = 2;
    const LONG: usize = 9;
    let v = if bits.read(p[0]) {
        let mut v = 0;
        for i in (0..3).chain((4..10).rev()) {
            v |= i16::from(bits.read(p[LONG + i])) << i;
        }
        // Without larger bits, this one has to be set.
        if v < 16 || bits.read(p[LONG + 3]) {
            v += 8;
        }
        v
    } else {
        let mut at = 1;
        for _ in 0..3 {
            // The nodes are stored in depth-first order.
            let node = [0, 0, 1, 4, 2, 3, 5, 6][at];
            at = 2 * at + usize::from(bits.read(p[SHORT + node]));
        }
        at as i16 - 8
    };
    let negative = v != 0 && bits.read(p[SIGN]);
    2 * if negative { -v } else { v }
}

fn vector(bits: &mut Bits<'_>, p: &[[u8; 19]; 2], near: Vector) -> Vector {
    let y = component(bits, &p[0]);
    let x = component(bits, &p[1]);
    Vector {
        y: near.y.wrapping_add(y),
        x: near.x.wrapping_add(x),
    }
}

impl Around<'_> {
    fn clamp(&self, v: Vector) -> Vector {
        // A limit outside of the range has no effect.
        let clamp = |v: i16, i: usize| i32::from(v).clamp(self.least[i], self.most[i]) as i16;
        Vector {
            y: clamp(v.y, 1),
            x: clamp(v.x, 0),
        }
    }
}

fn read_inter(header: &Header, bits: &mut Bits<'_>, around: Around<'_>, mb: &mut Mb) {
    mb.reference = match bits.read(header.last) {
        true => 2 + u8::from(bits.read(header.golden_reference)),
        false => 1,
    };
    // Different vectors of the neighbors with their weights. The first entry
    // counts those without motion.
    let mut near = [Vector::ZERO; 4];
    let mut weights = [0usize; 4];
    let mut found = 0;
    let neighbors = [(around.above, 2), (around.left, 2), (around.above_left, 1)];
    for (other, weight) in neighbors {
        if other.reference == 0 {
            continue;
        }
        let mut v = other.vector;
        if v == Vector::ZERO {
            weights[0] += weight;
            continue;
        }
        let opposite = |r: u8| header.opposite[usize::from(r & 3)];
        if opposite(other.reference) != opposite(mb.reference) {
            v = Vector {
                y: v.y.wrapping_neg(),
                x: v.x.wrapping_neg(),
            };
        }
        if found == 0 || near[found] != v {
            found += 1;
            near[found] = v;
        }
        weights[found] += weight;
    }
    mb.mode = Mode::Inter;
    if !bits.read(MODE_CONTEXTS[weights[0]][0]) {
        return;
    }
    // Three different vectors, but the last one is again the first.
    if weights[3] > 0 && near[3] == near[1] {
        weights[1] += 1;
    }
    if weights[2] > weights[1] {
        weights.swap(1, 2);
        near.swap(1, 2);
    }
    if !bits.read(MODE_CONTEXTS[weights[1]][1]) {
        (mb.vector, mb.moves) = (around.clamp(near[1]), true);
        return;
    }
    if !bits.read(MODE_CONTEXTS[weights[2]][2]) {
        (mb.vector, mb.moves) = (around.clamp(near[2]), true);
        return;
    }
    let best = around.clamp(near[usize::from(weights[1] >= weights[0])]);
    let split = |mb: &Mb| usize::from(mb.mode == Mode::Split);
    let weight = 2 * (split(around.above) + split(around.left)) + split(around.above_left);
    let vectors = &header.probabilities.vectors;
    if !bits.read(MODE_CONTEXTS[weight][3]) {
        (mb.vector, mb.moves) = (vector(bits, vectors, best), true);
        return;
    }
    // Width and height of the parts in blocks.
    let [w, h] = if !bits.read(110) {
        [1, 1]
    } else if !bits.read(111) {
        [2, 2]
    } else if !bits.read(150) {
        [4, 2]
    } else {
        [2, 4]
    };
    mb.small = w == 1;
    for y in (0..4).step_by(h) {
        for x in (0..4).step_by(w) {
            let left = match x {
                0 => around.left.vector_at(4 * y + 3),
                _ => mb.vectors[4 * y + x - 1],
            };
            let above = match y {
                0 => around.above.vector_at(12 + x),
                _ => mb.vectors[4 * y + x - 4],
            };
            let p = match (left == above, left == Vector::ZERO, above == Vector::ZERO) {
                (true, true, _) => [208, 1, 1],
                (true, false, _) => [223, 1, 34],
                (_, _, true) => [179, 121, 1],
                (_, true, _) => [106, 145, 1],
                _ => [147, 136, 18],
            };
            let v = if !bits.read(p[0]) {
                left
            } else if !bits.read(p[1]) {
                above
            } else if !bits.read(p[2]) {
                Vector::ZERO
            } else {
                vector(bits, vectors, best)
            };
            for row in mb.vectors.chunks_mut(4).skip(y).take(h) {
                row[x..x + w].fill(v);
            }
        }
    }
    mb.mode = Mode::Split;
    mb.vector = mb.vectors[15];
}

#[test]
fn short_components_follow_the_tree() {
    // Tree of RFC 6386: {2, 8, 4, 6, -0, -1, -2, -3, 10, 12, -4, -5, -6, -7}
    use crate::bits::tests::Writer;
    let p: [u8; 19] = std::array::from_fn(|i| 20 + 10 * i as u8);
    for value in 0..8i16 {
        let bits = [value >> 2 & 1, value >> 1 & 1, value & 1];
        let nodes = match value {
            0 | 1 => [0, 1, 2],
            2 | 3 => [0, 1, 3],
            4 | 5 => [0, 4, 5],
            _ => [0, 4, 6],
        };
        let mut writer = Writer::default();
        writer.write(false, p[0]);
        for (bit, node) in bits.into_iter().zip(nodes) {
            writer.write(bit != 0, p[2 + node]);
        }
        writer.write(true, p[1]);
        let data = writer.finish();
        assert_eq!(component(&mut Bits::new(&data), &p), -2 * value);
    }
}
