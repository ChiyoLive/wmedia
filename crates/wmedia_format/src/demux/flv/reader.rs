//! Adobe Flash Video File Format, Annex E. Walk the file framing
//! independently of the codec headers and sequence state.
use super::{Error, Result};
use wmedia_core::Bytes;

#[derive(Clone, Copy, Default)]
enum Part {
    #[default]
    File,
    Extra(u32),
    Previous(u32),
    Header,
    Body(u32),
}

pub(super) struct Tag {
    /// Position in the file.
    pub place: u64,
    pub video: bool,
    pub timestamp: u32,
    pub filtered: bool,
    pub body: Bytes,
}

#[derive(Default)]
pub(super) struct Reader {
    part: Part,
    fixed: [u8; 11],
    used: usize,
    tag: Option<Tag>,
    // Allocated only for a media tag spanning more than one input chunk.
    split: Vec<u8>,
    /// Which tracks the file header names.
    pub flags: u8,
    /// Place of the first tag.
    pub first: u64,
    /// Place of the current tag, or of the next one between two tags.
    place: u64,
}

impl Reader {
    /// Continue at a tag of the same file.
    pub fn at_tag(from: &Self, place: u64) -> Self {
        Self {
            part: Part::Header,
            flags: from.flags,
            first: from.first,
            place,
            ..Self::default()
        }
    }

    fn fixed<const N: usize>(&mut self, input: &mut Bytes) -> Option<[u8; N]> {
        let n = (N - self.used).min(input.len());
        self.fixed[self.used..self.used + n].copy_from_slice(&input.split_to(n));
        self.used += n;
        if self.used != N {
            return None;
        }
        self.used = 0;
        self.fixed[..N].try_into().ok()
    }

    pub fn next(&mut self, input: &mut Bytes) -> Result<Option<Tag>> {
        while !input.is_empty() {
            match self.part {
                Part::File => {
                    let Some([f, l, v, version, flags, a, b, c, d]) = self.fixed::<9>(input) else {
                        break;
                    };
                    if &[f, l, v] != b"FLV" || flags & !5 != 0 {
                        return Err(Error::Invalid("FLV header"));
                    }
                    if version != 1 {
                        return Err(Error::Unsupported("FLV version"));
                    }
                    let offset = u32::from_be_bytes([a, b, c, d]);
                    let extra = offset
                        .checked_sub(9)
                        .ok_or(Error::Invalid("FLV DataOffset"))?;
                    (self.flags, self.first) = (flags, u64::from(offset) + 4);
                    self.place = offset.into();
                    self.part = if extra == 0 {
                        Part::Previous(0)
                    } else {
                        Part::Extra(extra)
                    };
                }
                Part::Extra(left) => {
                    let n = (left as usize).min(input.len());
                    let _ = input.split_to(n);
                    self.part = if n == left as usize {
                        Part::Previous(0)
                    } else {
                        Part::Extra(left - n as u32)
                    };
                }
                Part::Header => {
                    let Some([kind, a, b, c, d, e, f, g, x, y, z]) = self.fixed::<11>(input) else {
                        break;
                    };
                    if kind & 0xc0 != 0 || x | y | z != 0 {
                        return Err(Error::Invalid("FLV tag header"));
                    }
                    let len = u32::from_be_bytes([0, a, b, c]);
                    let kind_id = kind & 0x1f;
                    if matches!(kind_id, 8 | 9) {
                        self.tag = Some(Tag {
                            place: self.place,
                            video: kind_id == 9,
                            filtered: kind & 0x20 != 0,
                            timestamp: u32::from_be_bytes([g, d, e, f]),
                            body: Bytes::new(),
                        });
                    }
                    self.part = if len == 0 {
                        Part::Previous(11)
                    } else {
                        Part::Body(len)
                    };
                }
                Part::Body(len) => {
                    let left = len as usize - self.used;
                    let n = left.min(input.len());
                    let data = input.split_to(n);
                    if let Some(tag) = &mut self.tag
                        && !tag.filtered
                    {
                        if n == left && self.split.is_empty() {
                            tag.body = data;
                        } else {
                            self.split.extend_from_slice(&data);
                            if n == left {
                                tag.body = Bytes::from(std::mem::take(&mut self.split));
                            }
                        }
                    }
                    if n == left {
                        self.used = 0;
                        self.part = Part::Previous(11 + len);
                    } else {
                        self.used += n;
                    }
                }
                Part::Previous(expected) => {
                    let Some(bytes) = self.fixed::<4>(input) else {
                        break;
                    };
                    if u32::from_be_bytes(bytes) != expected {
                        return Err(Error::Invalid("FLV PreviousTagSize"));
                    }
                    self.part = Part::Header;
                    self.place += u64::from(expected) + 4;
                    // Never publish a packet until its trailing size agrees.
                    if self.tag.is_some() {
                        return Ok(self.tag.take());
                    }
                }
            }
        }
        Ok(None)
    }

    pub fn finish(&self) -> Result<()> {
        if !matches!(self.part, Part::Header) || self.used != 0 {
            return Err(Error::Truncated);
        }
        Ok(())
    }
}
