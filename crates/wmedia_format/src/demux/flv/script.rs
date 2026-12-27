//! The `onMetaData` script tag (Adobe FLV, Annex E.4.4 and E.5). It only
//! helps, so whatever cannot be read is left out.

#[derive(Debug, Default)]
pub(super) struct Script {
    pub duration: Option<f64>,
    pub frame_rate: Option<f64>,
    /// Seconds and file positions of the key pictures.
    pub times: Vec<f64>,
    pub places: Vec<f64>,
}

impl Script {
    pub fn read(mut body: &[u8]) -> Self {
        let mut script = Self::default();
        if body.split_off(..13) == Some(b"\x02\0\x0aonMetaData") {
            script.value(&mut body, b"", 0);
        }
        script
    }

    /// AMF0 values. None ends the reading.
    fn value(&mut self, input: &mut &[u8], name: &[u8], depth: u32) -> Option<()> {
        let size = |input: &mut &[u8]| input.split_off(..4)?.try_into().ok();
        match *input.split_off_first()? {
            0 => {
                let bytes = input.split_off(..8)?.try_into().ok()?;
                let number = Some(f64::from_be_bytes(bytes)).filter(|n| *n >= 0.0);
                match name {
                    b"duration" if depth == 1 => self.duration = number,
                    b"framerate" if depth == 1 => self.frame_rate = number,
                    b"times" => self.times.push(number?),
                    b"filepositions" => self.places.push(number?),
                    _ => {}
                }
            }
            1 => _ = input.split_off(..1)?,
            2 => _ = text(input)?,
            5 | 6 => {}
            kind @ (3 | 8) if depth < 4 => {
                if kind == 8 {
                    // The number of entries is only a hint.
                    input.split_off(..4)?;
                }
                loop {
                    let name = text(input)?;
                    if name.is_empty() && input.first() == Some(&9) {
                        input.split_off_first()?;
                        break;
                    }
                    self.value(input, name, depth + 1)?;
                }
            }
            10 if depth < 4 => {
                for _ in 0..u32::from_be_bytes(size(input)?) {
                    self.value(input, name, depth + 1)?;
                }
            }
            11 => _ = input.split_off(..10)?,
            12 => {
                let n = u32::from_be_bytes(size(input)?);
                input.split_off(..n as usize)?;
            }
            _ => return None,
        }
        Some(())
    }
}

fn text<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let size = input.split_off(..2)?.try_into().ok()?;
    input.split_off(..usize::from(u16::from_be_bytes(size)))
}
