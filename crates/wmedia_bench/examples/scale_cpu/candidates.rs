//! Bench-only plans with private, reusable scratch. No worker pools.
use pic_scale::{ImageSize, ImageStore, ImageStoreMut, Resampling, ResamplingFunction, Scaler};
use std::sync::Arc;
use wmedia_core::{Plane, PlaneMut};
use yuv::{
    BufferStoreMut::Borrowed, YuvBiPlanarImage, YuvConversionMode::Balanced, YuvPlanarImageMut,
    YuvRange::Limited, YuvStandardMatrix::Bt709,
};

pub fn encode(src: &Plane<'_>, dst: &mut [PlaneMut<'_>], width: u32, height: u32) {
    let [y, u, v] = dst else { unreachable!() };
    let mut frame = YuvPlanarImageMut {
        y_plane: Borrowed(y.data),
        y_stride: y.stride as u32,
        u_plane: Borrowed(u.data),
        u_stride: u.stride as u32,
        v_plane: Borrowed(v.data),
        v_stride: v.stride as u32,
        width,
        height,
    };
    yuv::rgba_to_yuv420(
        &mut frame,
        src.data,
        src.stride as u32,
        Limited,
        Bt709,
        Balanced,
    )
    .unwrap();
}

pub struct Resize<const N: usize> {
    plan: Arc<Resampling<u8, N>>,
    scratch: Vec<u8>,
    src: ImageSize,
    dst: ImageSize,
}

impl<const N: usize> Resize<N> {
    fn new(plan: Arc<Resampling<u8, N>>, src: ImageSize, dst: ImageSize) -> Self {
        Self {
            scratch: plan.alloc_scratch(),
            plan,
            src,
            dst,
        }
    }

    fn apply(&mut self, src: &Plane<'_>, dst: &mut [u8], stride: usize) {
        let mut source = ImageStore::borrow(src.data, self.src.width, self.src.height).unwrap();
        source.stride = src.stride;
        let mut output = ImageStoreMut::borrow(dst, self.dst.width, self.dst.height).unwrap();
        output.stride = stride;
        self.plan
            .resample_with_scratch(&source, &mut output, &mut self.scratch)
            .unwrap();
    }
}

pub enum Candidate {
    Encode,
    Half(Resize<1>, Resize<1>),
    Preview(Resize<1>, Resize<2>, Vec<u8>),
}

impl Candidate {
    pub fn new(case: &str) -> Self {
        let scaler = Scaler::new(ResamplingFunction::Bilinear);
        let hd = ImageSize::new(1920, 1080);
        let half = ImageSize::new(960, 540);
        let plane =
            |src, dst| Resize::new(scaler.plan_planar_resampling(src, dst).unwrap(), src, dst);
        match case {
            "rgba-i420" => Self::Encode,
            "i420-half" => Self::Half(plane(hd, half), plane(half, ImageSize::new(480, 270))),
            "nv12-rgba" => {
                let size = ImageSize::new(320, 180);
                let uv = scaler.plan_cbcr_resampling(half, size).unwrap();
                Self::Preview(
                    plane(hd, ImageSize::new(640, 360)),
                    Resize::new(uv, half, size),
                    vec![0; 640 * 540],
                )
            }
            _ => panic!("unsupported candidate case"),
        }
    }

    pub fn convert(&mut self, src: &[Plane<'_>], dst: &mut [PlaneMut<'_>]) {
        match self {
            Self::Encode => encode(&src[0], dst, 1920, 1080),
            Self::Half(y, chroma) => {
                y.apply(&src[0], dst[0].data, dst[0].stride);
                for i in 1..3 {
                    chroma.apply(&src[i], dst[i].data, dst[i].stride);
                }
            }
            Self::Preview(y, uv, scratch) => {
                let (luma, chroma) = scratch.split_at_mut(640 * 360);
                y.apply(&src[0], luma, 640);
                uv.apply(&src[1], chroma, 640);
                let image = YuvBiPlanarImage {
                    y_plane: luma,
                    uv_plane: chroma,
                    y_stride: 640,
                    uv_stride: 640,
                    width: 640,
                    height: 360,
                };
                yuv::yuv_nv12_to_rgba(
                    &image,
                    dst[0].data,
                    dst[0].stride as u32,
                    Limited,
                    Bt709,
                    Balanced,
                )
                .unwrap();
            }
        }
    }
}

// The public plane contract permits omitting only the final row's padding.
// Compare against the identical call with that padding present. No tolerances
// or color conversion reference are needed for this check.
pub fn missing_rows() -> usize {
    let mut mismatches = 0;
    for (width, height) in [(2usize, 2usize), (5, 3), (128, 4), (1920, 8)] {
        let stride = width * 4 + 16;
        let rgba = vec![255u8; stride * height];
        let convert = |data: &[u8]| {
            let mut y = vec![0; width * height];
            let mut u = vec![0; width.div_ceil(2) * height.div_ceil(2)];
            let mut v = u.clone();
            encode(
                &Plane { data, stride },
                &mut [
                    PlaneMut {
                        data: &mut y,
                        stride: width,
                    },
                    PlaneMut {
                        data: &mut u,
                        stride: width.div_ceil(2),
                    },
                    PlaneMut {
                        data: &mut v,
                        stride: width.div_ceil(2),
                    },
                ],
                width as u32,
                height as u32,
            );
            (y, u, v)
        };
        let full = convert(&rgba);
        assert!(full.0.iter().all(|&n| n.abs_diff(235) <= 1));
        if full != convert(&rgba[..rgba.len() - 16]) {
            mismatches += 1;
        }
    }
    mismatches
}
