//! Convert padded 1080p NV12 to caller-owned, tightly packed RGBA.
use wmedia::core::{ColorTags, FrameRef, Nv12, PixelFormat, Plane, PlaneMut, Video};
use wmedia::scale::{Image, Plan};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input = Video::new(1920, 1080).unwrap();
    let output = Video::new(640, 360).unwrap();
    let plan = Plan::new(
        Image::new(input, PixelFormat::Nv12).with_color(ColorTags::BT709),
        Image::new(output, PixelFormat::Rgba),
        Default::default(),
    )?;
    let mut y = vec![0xcc; 2048 * 1080];
    for (n, row) in y.chunks_mut(2048).enumerate() {
        row[..1920].fill(16 + (n * 219 / 1079) as u8);
    }
    let uv = vec![128; 2048 * 540];
    let planes = [
        Plane {
            data: &y,
            stride: 2048,
        },
        Plane {
            data: &uv,
            stride: 2048,
        },
    ];
    let frame = FrameRef::<Nv12>::new(input, &planes).unwrap();
    let mut rgba = vec![0; 640 * 360 * 4];
    plan.write(
        &frame,
        &mut [PlaneMut {
            data: &mut rgba,
            stride: 2560,
        }],
    )?;
    assert_eq!(&rgba[..4], &[0, 0, 0, 255]);
    assert_eq!(&rgba[rgba.len() - 4..], &[254, 254, 254, 255]);
    println!(
        "{} bytes of tight RGBA, {:?}",
        rgba.len(),
        plan.output().color
    );
    Ok(())
}
