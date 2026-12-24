//! Scaling lists of sequence and picture parameter sets.
use crate::{
    Error, Pps, Sps,
    bits::{BitReader, BitWriter},
};

/// One transmitted scaling list with entries in zigzag order.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScalingList<const N: usize> {
    /// Not transmitted. The fall-back rule of the parameter set applies.
    #[default]
    Inherited,
    /// The default list of the standard.
    Default,
    /// Transmitted entries, none of them zero.
    Explicit([u8; N]),
}

/// Scaling lists in the order of transmission.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScalingLists {
    /// 4×4 lists: intra Y, Cb, Cr, then inter Y, Cb, Cr.
    pub four: [ScalingList<16>; 6],
    /// 8×8 lists: intra Y, inter Y, then both for Cb and Cr with 4:4:4.
    pub eight: [ScalingList<64>; 6],
}

impl<const N: usize> ScalingList<N> {
    fn read(r: &mut BitReader<'_>) -> Result<Self, Error> {
        if !r.flag()? {
            return Ok(Self::Inherited);
        }
        let mut list = [0; N];
        let (mut last, mut next) = (8u8, 8u8);
        for (i, entry) in list.iter_mut().enumerate() {
            if next != 0 {
                let delta = i8::try_from(r.se()?).map_err(|_| Error::Range)?;
                next = last.wrapping_add_signed(delta);
                if i == 0 && next == 0 {
                    return Ok(Self::Default);
                }
            }
            if next != 0 {
                last = next;
            }
            *entry = last;
        }
        Ok(Self::Explicit(list))
    }

    fn write(&self, w: &mut BitWriter) -> Result<(), Error> {
        w.flag(*self != Self::Inherited);
        match self {
            Self::Inherited => {}
            Self::Default => w.se(-8),
            Self::Explicit(list) => {
                let mut last = 8u8;
                for &entry in list {
                    if entry == 0 {
                        return Err(Error::Range);
                    }
                    w.se((entry.wrapping_sub(last) as i8).into());
                    last = entry;
                }
            }
        }
        Ok(())
    }
}

impl ScalingLists {
    /// `eight` is the number of 8×8 lists, which depends on the chroma format
    /// and on whether the parameter set can use the 8×8 transform.
    pub(crate) fn read(r: &mut BitReader<'_>, eight: usize) -> Result<Self, Error> {
        let mut lists = Self::default();
        for list in &mut lists.four {
            *list = ScalingList::read(r)?;
        }
        for list in &mut lists.eight[..eight] {
            *list = ScalingList::read(r)?;
        }
        Ok(lists)
    }

    pub(crate) fn write(&self, w: &mut BitWriter, eight: usize) -> Result<(), Error> {
        for list in &self.four {
            list.write(w)?;
        }
        for list in &self.eight[..eight] {
            list.write(w)?;
        }
        Ok(())
    }
}

/// Scaling lists in use for 4:2:0 after applying the fall-back rules of both
/// parameter sets. Entries are in zigzag order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScalingMatrices {
    /// 4×4 lists: intra Y, Cb, Cr, then inter Y, Cb, Cr.
    pub four: [[u8; 16]; 6],
    /// 8×8 lists: intra Y and inter Y.
    pub eight: [[u8; 64]; 2],
}

const DEFAULT_FOUR: [[u8; 16]; 2] = [
    [
        6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42,
    ],
    [
        10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34,
    ],
];

const DEFAULT_EIGHT: [[u8; 64]; 2] = [
    [
        6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23, 23, 23, 23, 23, 23, 25, 25,
        25, 25, 25, 25, 25, 27, 27, 27, 27, 27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31,
        31, 31, 31, 33, 33, 33, 33, 33, 36, 36, 36, 36, 38, 38, 38, 40, 40, 42,
    ],
    [
        9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21, 21, 21, 21, 21, 21, 22, 22,
        22, 22, 22, 22, 22, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27,
        27, 27, 27, 28, 28, 28, 28, 28, 30, 30, 30, 30, 32, 32, 32, 33, 33, 35,
    ],
];

impl ScalingMatrices {
    const FLAT: Self = Self {
        four: [[16; 16]; 6],
        eight: [[16; 64]; 2],
    };

    /// Lists of a picture that refers to these parameter sets.
    pub fn new(sps: &Sps, pps: &Pps) -> Self {
        let default = Self {
            four: std::array::from_fn(|i| DEFAULT_FOUR[i / 3]),
            eight: DEFAULT_EIGHT,
        };
        let sequence = sps.scaling.as_ref().map(|lists| default.replaced(lists));
        match &pps.scaling {
            Some(lists) => sequence.unwrap_or(default).replaced(lists),
            None => sequence.unwrap_or(Self::FLAT),
        }
    }

    // `self` is the fall-back for the first list of each kind. The others
    // repeat the list before them.
    fn replaced(&self, lists: &ScalingLists) -> Self {
        let mut out = *self;
        for (i, list) in lists.four.iter().enumerate() {
            out.four[i] = match list {
                ScalingList::Explicit(entries) => *entries,
                ScalingList::Default => DEFAULT_FOUR[i / 3],
                ScalingList::Inherited if i % 3 == 0 => self.four[i],
                ScalingList::Inherited => out.four[i - 1],
            };
        }
        for (i, list) in lists.eight.iter().take(2).enumerate() {
            out.eight[i] = match list {
                ScalingList::Explicit(entries) => *entries,
                ScalingList::Default => DEFAULT_EIGHT[i],
                ScalingList::Inherited => self.eight[i],
            };
        }
        out
    }
}

#[test]
fn fall_back_rules_of_both_parameter_sets() {
    let (mut sps, mut pps) = (Sps::default(), Pps::default());
    assert_eq!(ScalingMatrices::new(&sps, &pps), ScalingMatrices::FLAT);
    let mut lists = ScalingLists::default();
    lists.four[1] = ScalingList::Explicit([9; 16]);
    lists.eight[1] = ScalingList::Explicit([7; 64]);
    pps.scaling = Some(lists.clone());
    let m = ScalingMatrices::new(&sps, &pps);
    assert_eq!(
        m.four,
        [
            DEFAULT_FOUR[0],
            [9; 16],
            [9; 16],
            DEFAULT_FOUR[1],
            DEFAULT_FOUR[1],
            DEFAULT_FOUR[1]
        ]
    );
    assert_eq!(m.eight, [DEFAULT_EIGHT[0], [7; 64]]);
    sps.scaling = pps.scaling.take();
    assert_eq!(ScalingMatrices::new(&sps, &pps), m);
    let mut lists = ScalingLists::default();
    lists.four[3] = ScalingList::Default;
    lists.four[4] = ScalingList::Explicit([5; 16]);
    pps.scaling = Some(lists);
    let m = ScalingMatrices::new(&sps, &pps);
    // The second list repeats the first one, not that of the sequence.
    assert_eq!(m.four[..3], [DEFAULT_FOUR[0]; 3]);
    assert_eq!(m.four[3..], [DEFAULT_FOUR[1], [5; 16], [5; 16]]);
    assert_eq!(m.eight[1], [7; 64]);
}
