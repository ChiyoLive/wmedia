//! Common 10-second input for the CBR and allocation diagnostics.
use std::{error::Error, fs, path::Path};
use wmedia_core::{Frame, FramePool, TimeBase, Timestamp, Video, Yuv420p};

pub const W: usize = 352;
const H: usize = 288;
pub const FPS: usize = 30;
pub const FRAMES: usize = 300;
pub const FRAME_BYTES: usize = W * H * 3 / 2;

pub fn read(path: impl AsRef<Path>) -> Result<Vec<u8>, Box<dyn Error>> {
    let source = fs::read(path)?;
    if source.len() != FRAME_BYTES * FRAMES {
        return Err("expected exactly 300 frames of 352x288 I420".into());
    }
    Ok(source)
}

pub fn size() -> Video {
    Video {
        width: (W as u32).try_into().unwrap(),
        height: (H as u32).try_into().unwrap(),
    }
}

pub fn frame(pool: &mut FramePool<Yuv420p>, mut src: &[u8], t: i64) -> Frame<Yuv420p> {
    let mut image = pool.try_acquire().unwrap();
    for (i, width) in [W, W / 2, W / 2].into_iter().enumerate() {
        let (plane, stride) = image.plane_mut(i).unwrap();
        for row in plane.chunks_exact_mut(stride) {
            row[..width].copy_from_slice(src.split_off(..width).unwrap());
        }
    }
    assert!(src.is_empty());
    let mut frame = image.freeze();
    frame.pts = Some(Timestamp {
        ticks: t,
        time_base: TimeBase::new(1, FPS as u32).unwrap(),
    });
    frame
}
