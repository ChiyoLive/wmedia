//! The boolean decoder, which VP8 and VP9 share.

type Window = u64;
const BITS: i32 = Window::BITS as i32;
// Added to the count behind the end of the data, where zeros follow.
const BEHIND: i32 = 1 << 30;

// By how many bits a range has to move. Counting zeros is slow on processors
// for which the compiler cannot use a single instruction.
static SHIFTS: [u8; 256] = {
    let mut shifts = [0; 256];
    let mut range = 1;
    while range < 256 {
        shifts[range] = (range as u8).leading_zeros() as u8;
        range += 1;
    }
    shifts
};

/// Decoder between two calls, without the data.
#[derive(Clone, Copy, Default)]
pub(crate) struct State {
    window: Window,
    // Known bits of the window behind the first eight.
    count: i32,
    range: u32,
    at: usize,
    ended: bool,
}

impl State {
    #[cfg(any(test, feature = "vp8_dec"))]
    pub fn new(data: &[u8]) -> Self {
        Bits::new(data).suspend()
    }

    /// Go on with the same data.
    #[inline(always)]
    pub fn resume(self, data: &[u8]) -> Bits<'_> {
        Bits { data, state: self }
    }
}

pub(crate) struct Bits<'a> {
    data: &'a [u8],
    state: State,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        let mut bits = State {
            count: -8,
            range: 255,
            ..State::default()
        }
        .resume(data);
        bits.fill();
        bits
    }

    #[inline(always)]
    pub fn suspend(&self) -> State {
        self.state
    }

    /// Whether more bits were used than there are.
    #[inline]
    pub fn is_exhausted(&self) -> bool {
        self.state.ended && self.state.count < BEHIND
    }

    /// A decoder on the stack. The compiler can keep its state in registers.
    /// It has to be put back.
    #[inline(always)]
    pub fn local(&self) -> Self {
        Self {
            data: self.data,
            state: self.state,
        }
    }

    #[inline(always)]
    fn fill(&mut self) {
        self.state = filled(self.data, self.state);
    }

    /// A bit that is zero with a probability of `p` in 256.
    #[inline(always)]
    pub fn read(&mut self, p: u8) -> bool {
        if self.state.count < 0 {
            self.fill();
        }
        let state = &mut self.state;
        let split = 1 + (((state.range - 1) * u32::from(p)) >> 8);
        let wide = Window::from(split) << (BITS - 8);
        let bit = state.window >= wide;
        let range = if bit { state.range - split } else { split };
        let window = if bit {
            state.window - wide
        } else {
            state.window
        };
        let shift = u32::from(SHIFTS[range as usize & 255]);
        state.range = range << shift;
        state.window = window << shift;
        state.count -= shift as i32;
        bit
    }

    #[inline(always)]
    pub fn bit(&mut self) -> bool {
        self.read(128)
    }

    /// An unsigned number, with the upper bit first.
    #[inline]
    pub fn number(&mut self, bits: u32) -> u32 {
        (0..bits).fold(0, |v, _| v << 1 | u32::from(self.bit()))
    }

    /// A number and its sign.
    #[cfg(feature = "vp8_dec")]
    pub fn signed(&mut self, bits: u32) -> i32 {
        let v = self.number(bits) as i32;
        if self.bit() { -v } else { v }
    }
}

// Returns the state by value, so that it needs no address elsewhere.
#[inline(never)]
fn filled(data: &[u8], mut state: State) -> State {
    let rest = data.get(state.at..).unwrap_or_default();
    // Free bits at the lower end of the window.
    let free = BITS - 8 - (state.count + 8);
    if let Some(bytes) = rest.first_chunk::<8>() {
        let bits = (free & !7) + 8;
        let next = u64::from_be_bytes(*bytes) >> (BITS - bits);
        state.window |= next << (free & 7);
        state.count += bits;
        state.at += bits as usize / 8;
        return state;
    }
    let mut shift = free;
    for &byte in rest {
        if shift < 0 {
            return state;
        }
        state.window |= Window::from(byte) << shift;
        state.count += 8;
        state.at += 1;
        shift -= 8;
    }
    if shift >= 0 {
        state.count += BEHIND;
        state.ended = true;
    }
    state
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Encoder of the specifications.
    pub(crate) struct Writer {
        pub bytes: Vec<u8>,
        low: u32,
        range: u32,
        count: i32,
    }

    impl Default for Writer {
        fn default() -> Self {
            Self {
                bytes: Vec::new(),
                low: 0,
                range: 255,
                count: 24,
            }
        }
    }

    impl Writer {
        pub fn write(&mut self, bit: bool, p: u8) {
            let split = 1 + (((self.range - 1) * u32::from(p)) >> 8);
            if bit {
                let (low, carry) = self.low.overflowing_add(split);
                self.low = low;
                self.range -= split;
                if carry {
                    self.carry();
                }
            } else {
                self.range = split;
            }
            while self.range < 128 {
                self.range <<= 1;
                if self.low >> 31 != 0 {
                    self.carry();
                }
                self.low <<= 1;
                self.count -= 1;
                if self.count == 0 {
                    self.bytes.push((self.low >> 24) as u8);
                    self.low &= 0xff_ffff;
                    self.count = 8;
                }
            }
        }

        fn carry(&mut self) {
            for byte in self.bytes.iter_mut().rev() {
                *byte = byte.wrapping_add(1);
                if *byte != 0 {
                    break;
                }
            }
        }

        pub fn finish(mut self) -> Vec<u8> {
            for _ in 0..32 {
                self.write(false, 128);
            }
            self.bytes
        }
    }

    #[test]
    fn bits_survive_the_round_trip_and_suspension() {
        let mut seed = 7u32;
        let mut random = move || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            seed >> 16
        };
        let symbols: Vec<(bool, u8)> = (0..5000)
            .map(|_| {
                let p = (random() % 255 + 1) as u8;
                (random() % 256 >= u32::from(p), p)
            })
            .collect();
        let mut writer = Writer::default();
        symbols.iter().for_each(|&(bit, p)| writer.write(bit, p));
        let data = writer.finish();
        let mut state = State::new(&data);
        for (i, &(bit, p)) in symbols.iter().enumerate() {
            let mut bits = state.resume(&data);
            assert_eq!(bits.read(p), bit, "symbol {i}");
            assert!(!bits.is_exhausted());
            state = bits.suspend();
        }
    }

    #[test]
    fn the_end_of_the_data_is_noticed() {
        for len in 0..20 {
            let data = vec![0x5a; len];
            let mut bits = Bits::new(&data);
            for _ in 0..(len * 8).saturating_sub(8) {
                bits.bit();
            }
            assert_eq!(bits.is_exhausted(), len == 0);
            for _ in 0..16 {
                bits.bit();
            }
            assert!(bits.is_exhausted(), "{len}");
        }
    }
}
