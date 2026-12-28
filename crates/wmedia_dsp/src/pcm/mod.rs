//! Little-endian PCM conversion. The file reader validates channel layout,
//! packet length and resource limits before conversion.
mod portable;

/// WAVE sample types in byte order.
#[derive(Clone, Copy, Debug)]
pub enum Format {
    /// Unsigned byte with silence at 128.
    Unsigned8,
    /// Two-byte signed integer.
    Signed16,
    /// Packed three-byte signed integer.
    Signed24,
    /// Four-byte signed integer.
    Signed32,
    /// Single-precision IEEE 754 sample.
    Float32,
}

impl Format {
    /// The number of bytes in one sample, independent of the channel count.
    pub fn bytes(self) -> usize {
        match self {
            Self::Unsigned8 => 1,
            Self::Signed16 => 2,
            Self::Signed24 => 3,
            Self::Signed32 | Self::Float32 => 4,
        }
    }

    /// Normalize integers to a full scale of 2^(bits-1). Floating-point
    /// samples retain their original bits, including signed zero. A partial
    /// sample or a non-finite float makes the whole conversion fail.
    pub fn decode(self, bytes: &[u8]) -> Option<Vec<f32>> {
        if !bytes.len().is_multiple_of(self.bytes()) {
            return None;
        }
        Some(match self {
            Self::Unsigned8 => portable::integers(bytes, 1. / 128., |[v]| i32::from(v) - 128),
            Self::Signed16 => {
                portable::integers(bytes, 1. / 32768., |x| i32::from(i16::from_le_bytes(x)))
            }
            Self::Signed24 => portable::integers(bytes, 1. / 2147483648., |[a, b, c]| {
                i32::from_le_bytes([0, a, b, c])
            }),
            Self::Signed32 => portable::integers(bytes, 1. / 2147483648., i32::from_le_bytes),
            Self::Float32 => return portable::floats(bytes),
        })
    }
}

#[cfg(test)]
mod tests;
