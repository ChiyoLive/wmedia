//! Scaling lists of sequence and picture parameter sets.
use crate::{
    Error,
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
