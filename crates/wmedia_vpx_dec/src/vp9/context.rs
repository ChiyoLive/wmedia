//! What the blocks above and to the left tell about the next one.
use super::parse::Vector;

/// Reference numbers. Zero stands for intra prediction, and as the second one
/// for none.
pub(super) const LAST: u8 = 1;
pub(super) const GOLDEN: u8 = 2;
pub(super) const ALTERNATE: u8 = 3;

/// The side of a block that others are next to, for each eight samples.
#[derive(Clone, Copy)]
pub(super) struct Edge {
    /// Whether there is a block.
    pub known: bool,
    pub skip: bool,
    pub transform: u8,
    pub references: [u8; 2],
    pub filter: u8,
    /// The segment was predicted.
    pub predicted: bool,
    /// Counts for the context of inter modes.
    pub kind: u8,
    /// Luma modes, zero without intra prediction.
    pub modes: [u8; 2],
    /// Vectors of both halves for both references.
    pub vectors: [[Vector; 2]; 2],
}

impl Default for Edge {
    fn default() -> Self {
        Self {
            known: false,
            skip: false,
            transform: 0,
            references: [0; 2],
            filter: 3,
            predicted: false,
            kind: 0,
            modes: [0; 2],
            vectors: [[Vector::default(); 2]; 2],
        }
    }
}

impl Edge {
    fn is_inter(&self) -> bool {
        self.references[0] > 0
    }
    fn is_pair(&self) -> bool {
        self.references[1] > 0
    }
    fn uses(&self, reference: u8) -> bool {
        self.references.contains(&reference)
    }
}

/// The references of blocks that are predicted from two pictures.
#[derive(Clone, Copy, Debug)]
pub(super) struct Pairs {
    /// The one that all of them use, and its position.
    pub fixed: u8,
    pub at: usize,
    /// One of these is the other.
    pub variable: [u8; 2],
}

impl Pairs {
    pub fn new(sign_bias: [bool; 3]) -> Self {
        let (fixed, variable) = if sign_bias[0] == sign_bias[1] {
            (ALTERNATE, [LAST, GOLDEN])
        } else if sign_bias[0] == sign_bias[2] {
            (GOLDEN, [LAST, ALTERNATE])
        } else {
            (LAST, [GOLDEN, ALTERNATE])
        };
        Self {
            fixed,
            at: usize::from(sign_bias[usize::from(fixed - 1)]),
            variable,
        }
    }
}

/// Edges that belong to a block.
enum Known<'a> {
    None,
    One(&'a Edge),
    Both(&'a Edge, &'a Edge),
}

fn known([above, left]: &[Edge; 2]) -> Known<'_> {
    match (above.known, left.known) {
        (true, true) => Known::Both(above, left),
        (true, false) => Known::One(above),
        (false, true) => Known::One(left),
        (false, false) => Known::None,
    }
}

pub(super) fn transform(near: &[Edge; 2], most: u8) -> usize {
    let size = |e: &Edge| match e.skip {
        true => most,
        false => e.transform,
    };
    let sum = match known(near) {
        Known::Both(a, b) => size(a) + size(b),
        Known::One(e) => 2 * size(e),
        Known::None => 2 * most,
    };
    usize::from(sum > most)
}

pub(super) fn filter([above, left]: &[Edge; 2]) -> usize {
    usize::from(match (left.filter, above.filter) {
        (a, b) if a == b => a,
        (3, b) => b,
        (a, 3) => a,
        _ => 3,
    })
}

pub(super) fn inter(near: &[Edge; 2]) -> usize {
    match known(near) {
        Known::Both(a, b) => match (a.is_inter(), b.is_inter()) {
            (true, true) => 0,
            (false, false) => 3,
            _ => 1,
        },
        Known::One(e) if !e.is_inter() => 2,
        _ => 0,
    }
}

/// For the choice between one and two references.
pub(super) fn compound(near: &[Edge; 2], pairs: &Pairs) -> usize {
    let fixed = |e: &Edge| e.references[0] == pairs.fixed;
    match known(near) {
        Known::Both(a, b) => match (a.is_pair(), b.is_pair()) {
            (false, false) => usize::from(fixed(a) != fixed(b)),
            (false, true) => 2 + usize::from(fixed(a) || !a.is_inter()),
            (true, false) => 2 + usize::from(fixed(b) || !b.is_inter()),
            (true, true) => 4,
        },
        Known::One(e) if e.is_pair() => 3,
        Known::One(e) => usize::from(fixed(e)),
        Known::None => 1,
    }
}

/// For the variable one of two references.
pub(super) fn pair(near: &[Edge; 2], pairs: &Pairs) -> usize {
    let [first, second] = pairs.variable;
    let variable = |e: &Edge| match e.is_pair() {
        true => e.references[1 - pairs.at],
        false => e.references[0],
    };
    match known(near) {
        Known::Both(a, b) => match (a.is_inter(), b.is_inter()) {
            (false, false) => 2,
            (true, false) => 1 + 2 * usize::from(variable(a) != second),
            (false, true) => 1 + 2 * usize::from(variable(b) != second),
            (true, true) => {
                let (va, vb) = (variable(a), variable(b));
                if va == vb && va == second {
                    return 0;
                }
                match (a.is_pair(), b.is_pair()) {
                    (false, false) => {
                        if [va, vb] == [pairs.fixed, first] || [vb, va] == [pairs.fixed, first] {
                            4
                        } else if va == vb {
                            3
                        } else {
                            1
                        }
                    }
                    (true, true) => {
                        if va == vb {
                            4
                        } else {
                            2
                        }
                    }
                    (a_pair, _) => {
                        let (pair, single) = if a_pair { (va, vb) } else { (vb, va) };
                        match (pair == second, single == second) {
                            (true, false) => 1,
                            (false, true) => 2,
                            _ => 4,
                        }
                    }
                }
            }
        },
        Known::One(e) if !e.is_inter() => 2,
        Known::One(e) if e.is_pair() => 4 * usize::from(variable(e) != second),
        Known::One(e) => 3 * usize::from(variable(e) != second),
        Known::None => 2,
    }
}

/// For the choice between the last and another picture.
pub(super) fn single_first(near: &[Edge; 2]) -> usize {
    let one = |e: &Edge| match e.is_pair() {
        true => 1 + usize::from(e.uses(LAST)),
        false => 4 * usize::from(e.uses(LAST)),
    };
    match known(near) {
        Known::Both(a, b) => match (a.is_inter(), b.is_inter()) {
            (false, false) => 2,
            (true, false) => one(a),
            (false, true) => one(b),
            (true, true) => match (a.is_pair(), b.is_pair()) {
                (true, true) => 1 + usize::from(a.uses(LAST) || b.uses(LAST)),
                (false, false) => 2 * usize::from(a.uses(LAST)) + 2 * usize::from(b.uses(LAST)),
                (a_pair, _) => {
                    let (pair, single) = if a_pair { (a, b) } else { (b, a) };
                    3 * usize::from(single.uses(LAST)) + usize::from(pair.uses(LAST))
                }
            },
        },
        Known::One(e) if e.is_inter() => one(e),
        _ => 2,
    }
}

/// For the choice between the golden and the alternate picture.
pub(super) fn single_second(near: &[Edge; 2]) -> usize {
    let golden = |e: &Edge| usize::from(e.uses(GOLDEN));
    let one = |e: &Edge| match e.is_pair() {
        true => 1 + 2 * golden(e),
        false if e.uses(LAST) => 3,
        false => 4 * golden(e),
    };
    match known(near) {
        Known::Both(a, b) => match (a.is_inter(), b.is_inter()) {
            (false, false) => 2,
            (true, false) => one(a),
            (false, true) => one(b),
            (true, true) => match (a.is_pair(), b.is_pair()) {
                (true, true) if a.references == b.references => 3 * golden(a),
                (true, true) => 2,
                (false, false) => match (a.uses(LAST), b.uses(LAST)) {
                    (true, true) => 3,
                    (true, false) => 4 * golden(b),
                    (false, true) => 4 * golden(a),
                    (false, false) => 2 * golden(a) + 2 * golden(b),
                },
                (a_pair, _) => {
                    let (pair, single) = if a_pair { (a, b) } else { (b, a) };
                    match single.references[0] {
                        GOLDEN => 3 + golden(pair),
                        ALTERNATE => golden(pair),
                        _ => 1 + 2 * golden(pair),
                    }
                }
            },
        },
        Known::One(e) if !e.is_inter() || (e.uses(LAST) && !e.is_pair()) => 2,
        Known::One(e) if !e.is_pair() => 4 * golden(e),
        Known::One(e) => 3 * golden(e),
        Known::None => 2,
    }
}
