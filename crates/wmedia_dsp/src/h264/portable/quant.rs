use super::*;
impl Quant4 {
    #[inline]
    pub(in crate::h264) fn apply(self, mut coeff: Block) -> Block {
        let s = baseline();
        let bias = (1 << self.shift) / 3;
        let [a, b, c] = self.mul.map(i32::from);
        let factors = [[a, b, a, b], [b, c, b, c]].map(|v| V::from_slice(s, &v));
        for (j, row) in coeff.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = V::from_slice(s, row);
            let sign = v >> 31;
            let level = (v.abs() * factors[j & 1] + bias) >> self.shift;
            ((level ^ sign) - sign).store_slice(row);
        }
        coeff
    }
}

pub(in crate::h264) fn chroma_levels<const RAW: bool>(
    src: &Chroma8,
    pred: &Chroma8,
    q: Quant4,
    out: &mut [Block; 4],
) -> ([i32; 4], u8) {
    let mut dc = [0; 4];
    let mut mask = 0;
    for (i, dst) in out.iter_mut().enumerate() {
        let (x, y) = (i % 2 * 4, i / 2 * 4);
        let mut coeff = forward(difference(src, pred, x, y));
        dc[i] = std::mem::take(&mut coeff[0]);
        let values = q.apply(coeff);
        if values != [0; 16] {
            *dst = if RAW { coeff } else { values };
            mask |= 1 << i;
        }
    }
    (dc, mask)
}

pub(in crate::h264) fn levels(
    src: &Luma16,
    pred: &Luma16,
    q: Quant4,
    out: &mut [Block; 16],
) -> u16 {
    luma_levels::<false>(src, pred, q, out, None)
}

pub(in crate::h264) fn candidates(
    src: &Luma16,
    pred: &Luma16,
    q: Quant4,
    out: &mut [Block; 16],
) -> u16 {
    luma_levels::<true>(src, pred, q, out, None)
}

pub(in crate::h264) fn intra16_levels(
    src: &Luma16,
    pred: &Luma16,
    q: Quant4,
    out: &mut [Block; 16],
) -> (Block, u16) {
    let mut dc = [0; 16];
    let mask = luma_levels::<false>(src, pred, q, out, Some(&mut dc));
    (dc, mask)
}

#[inline]
fn luma_levels<const RAW: bool>(
    src: &Luma16,
    pred: &Luma16,
    q: Quant4,
    out: &mut [Block; 16],
    mut dc: Option<&mut Block>,
) -> u16 {
    let mut mask = 0;
    for (i, dst) in out.iter_mut().enumerate() {
        let x = i / 4 % 2 * 8 + i % 2 * 4;
        let y = i / 8 * 8 + i / 2 % 2 * 4;
        let mut coeff = forward(difference(src, pred, x, y));
        if let Some(dc) = dc.as_deref_mut() {
            dc[y + x / 4] = std::mem::take(&mut coeff[0]);
        }
        let values = q.apply(coeff);
        if values != [0; 16] {
            *dst = if RAW { coeff } else { values };
            mask |= 1 << i;
        }
    }
    mask
}
