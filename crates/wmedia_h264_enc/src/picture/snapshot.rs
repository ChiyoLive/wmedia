//! Reuse a completed CABAC candidate after rolling back the trial.
//! No frame-wide copy. Each trial writes only the current macroblock.

use super::{Component, Meta, Picture, cabac};
use wmedia_h264::Error;
use wmedia_h264::bits::BitWriter;

// A CABAC trial is capped at the size of the PCM samples. A delayed
// carry can also release words charged to earlier blocks. If the actual
// suffix exceeds this budget the caller simply codes the winner again.
const CAPACITY: usize = 384;

struct Image<const N: usize, const M: usize> {
    samples: [[u8; N]; N],
    counts: [[u8; M]; M],
}

impl<const N: usize, const M: usize> Image<N, M> {
    fn new() -> Self {
        Self {
            samples: [[0; N]; N],
            counts: [[0; M]; M],
        }
    }

    fn save(&mut self, c: &Component, x: usize, y: usize) {
        read(&mut self.samples, &c.pixels, c.stride, x, y);
        read(&mut self.counts, &c.counts, c.stride / 4, x / 4, y / 4);
    }

    fn restore(&self, c: &mut Component, x: usize, y: usize) {
        write(&self.samples, &mut c.pixels, c.stride, x, y);
        write(&self.counts, &mut c.counts, c.stride / 4, x / 4, y / 4);
    }
}

#[inline]
fn read<const N: usize>(dst: &mut [[u8; N]; N], src: &[u8], stride: usize, x: usize, y: usize) {
    for (j, row) in dst.iter_mut().enumerate() {
        let start = (y + j) * stride + x;
        row.copy_from_slice(&src[start..start + N]);
    }
}

#[inline]
fn write<const N: usize>(src: &[[u8; N]; N], dst: &mut [u8], stride: usize, x: usize, y: usize) {
    for (j, row) in src.iter().enumerate() {
        let start = (y + j) * stride + x;
        dst[start..start + N].copy_from_slice(row);
    }
}

// One reusable buffer per slice. Motion vectors and sub-partitions
// remain on the candidate and are committed separately by the caller.
pub(super) struct Saved {
    luma: Image<16, 4>,
    chroma: [Image<8, 2>; 2],
    modes: [[u8; 4]; 4],
    meta: Meta,
    cabac: Option<cabac::State>,
    bytes: [u8; CAPACITY],
    len: usize,
}

impl Saved {
    pub(super) fn new() -> Self {
        Self {
            luma: Image::new(),
            chroma: [Image::new(), Image::new()],
            modes: [[0; 4]; 4],
            meta: Meta::default(),
            cabac: None,
            bytes: [0; CAPACITY],
            len: 0,
        }
    }

    pub(super) fn save(
        &mut self,
        p: &Picture,
        idx: usize,
        [x, y]: [usize; 2],
        state: &cabac::State,
        w: &BitWriter,
        start_bit: usize,
    ) -> bool {
        let Some(data) = w.aligned_suffix(start_bit) else {
            return false;
        };
        let Some(dst) = self.bytes.get_mut(..data.len()) else {
            return false;
        };
        dst.copy_from_slice(data);
        self.len = data.len();
        self.cabac = Some(state.clone());
        self.meta = p.meta[idx];
        self.luma.save(&p.y, x, y);
        read(&mut self.modes, &p.y.modes, p.y.stride / 4, x / 4, y / 4);
        for (t, c) in self.chroma.iter_mut().zip(&p.uv) {
            t.save(c, x / 2, y / 2);
        }
        true
    }

    pub(super) fn restore(
        &self,
        p: &mut Picture,
        idx: usize,
        [x, y]: [usize; 2],
        state: &mut cabac::State,
        w: &mut BitWriter,
    ) -> Result<(), Error> {
        w.append_aligned(&self.bytes[..self.len])?;
        state.clone_from(self.cabac.as_ref().expect("saved trial"));
        p.meta[idx] = self.meta;
        self.luma.restore(&mut p.y, x, y);
        write(&self.modes, &mut p.y.modes, p.y.stride / 4, x / 4, y / 4);
        for (t, c) in self.chroma.iter().zip(&mut p.uv) {
            t.restore(c, x / 2, y / 2);
        }
        Ok(())
    }
}

#[test]
fn restoring_a_trial_preserves_cabac_and_only_the_current_block() {
    let size = wmedia_core::Video {
        width: 34.try_into().unwrap(),
        height: 34.try_into().unwrap(),
    };
    let mut p = Picture::new(size, wmedia_dsp::h264::DspFns::portable());
    let mut c = cabac::State::new(28, true);
    let mut w = BitWriter::default();
    let mut retained = Saved::new();
    w.bits(0x99, 8).unwrap();
    let position = w.bit_len();
    let encode = |c: &mut cabac::State, w: &mut BitWriter| {
        for i in 0..256 {
            c.writer(w).skip([None; 2], i % 3 == 0);
        }
    };
    assert!(
        !w.try_bounded(usize::MAX, |w| {
            encode(&mut c, w);
            assert!(w.bit_len() > position);
            p.y.pixels.fill(40);
            p.y.counts.fill(4);
            p.y.modes.fill(7);
            p.uv[0].pixels.fill(50);
            p.uv[1].pixels.fill(60);
            p.uv[1].counts.fill(3);
            p.meta[4].reference = 3;
            assert!(retained.save(&p, 4, [16, 16], &c, w, position));
            Ok(false)
        })
        .unwrap()
    );
    let mut expected = BitWriter::default();
    expected.bits(0x99, 8).unwrap();
    let mut reference = cabac::State::new(28, true);
    encode(&mut reference, &mut expected);
    p.y.pixels.fill(0);
    p.y.counts.fill(0);
    p.y.modes.fill(0);
    for plane in &mut p.uv {
        plane.pixels.fill(0);
        plane.counts.fill(0);
    }
    p.meta[4] = Meta::default();
    c = cabac::State::new(40, false);
    retained
        .restore(&mut p, 4, [16, 16], &mut c, &mut w)
        .unwrap();
    assert_eq!(p.meta[4].reference, 3);
    for (buf, stride, side, val) in [
        (&p.y.pixels[..], 48, 16, 40),
        (&p.y.counts[..], 12, 4, 4),
        (&p.y.modes[..], 12, 4, 7),
        (&p.uv[0].pixels[..], 24, 8, 50),
        (&p.uv[1].pixels[..], 24, 8, 60),
        (&p.uv[1].counts[..], 6, 2, 3),
    ] {
        for (i, &v) in buf.iter().enumerate() {
            let inside = i % stride / side == 1 && i / stride / side == 1;
            assert_eq!(v, if inside { val } else { 0 });
        }
    }
    for (state, out) in [(&mut c, &mut w), (&mut reference, &mut expected)] {
        encode(state, out);
        state.writer(out).terminate(true);
    }
    assert_eq!(w.finish_rbsp(), expected.finish_rbsp());
}

#[test]
fn a_long_carry_or_unaligned_writer_falls_back_to_reencoding() {
    let size = wmedia_core::Video {
        width: 16.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let p = Picture::new(size, wmedia_dsp::h264::DspFns::portable());
    let c = cabac::State::new(30, true);
    let mut w = BitWriter::default();
    let mut saved = Saved::new();
    w.append_aligned(&[0; CAPACITY + 1]).unwrap();
    assert!(!saved.save(&p, 0, [0, 0], &c, &w, 0));
    assert!(saved.save(&p, 0, [0, 0], &c, &w, 8));
    w.flag(true);
    assert!(!saved.save(&p, 0, [0, 0], &c, &w, 8));
}
