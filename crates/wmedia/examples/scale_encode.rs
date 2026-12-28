//! Convert into an encoder pool slot. No intermediate packed copy.
use wmedia::core::{
    ColorTags, Encoder, FramePool, Output, PixelFormat, Rgba, Session, TimeBase, Timestamp, Video,
    Yuv420p,
};
use wmedia::h264_enc::{H264Config, H264Encoder, RateControl};
use wmedia::scale::{Alpha, Image, Options, Plan};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let size = Video::new(640, 360).unwrap();
    let interval = TimeBase::new(1, 30).unwrap();
    let clock = TimeBase::new(1, 90000).unwrap();
    let rgb = ColorTags {
        matrix: 0,
        full_range: true,
        ..ColorTags::BT709
    };
    let plan = Plan::new(
        Image::new(size, PixelFormat::Rgba).with_color(rgb),
        Image::new(size, PixelFormat::Yuv420p).with_color(ColorTags::BT709),
        Options {
            alpha: Alpha::Discard,
            ..Default::default()
        },
    )?;
    let mut config = H264Config::basic(RateControl::Cqp(26));
    config.color = plan.output().color;
    let mut encoder = H264Encoder::new(config, size, interval, clock)?;
    let mut source = FramePool::<Rgba>::new(size, 1).unwrap();
    let mut pool = FramePool::<Yuv420p>::new(size, 2).unwrap();
    let mut input = source.try_acquire().unwrap();
    let (pixels, stride) = input.plane_mut(0).unwrap();
    for row in pixels.chunks_mut(stride) {
        for p in row[..640 * 4].as_chunks_mut::<4>().0 {
            p.copy_from_slice(&[255, 0, 0, 255]);
        }
    }
    let mut frame = input.freeze();
    frame.color = Some(rgb);
    frame.pts = Some(Timestamp {
        ticks: 1,
        time_base: interval,
    });
    let ready = plan.frame(&frame, pool.try_acquire().unwrap())?;
    assert_eq!(ready.color, Some(ColorTags::BT709));
    assert_eq!(ready.pts, frame.pts);
    encoder.send(ready).unwrap();
    let Output::Ready(packet) = encoder.receive()? else {
        return Err("missing output".into());
    };
    assert_eq!(packet.timing.pts, Some(3000));
    assert!(packet.flags.random_access);
    println!(
        "{} Annex B bytes, PTS {:?}",
        packet.data.len(),
        packet.timing.pts
    );
    encoder.finish()?;
    assert!(matches!(encoder.receive()?, Output::End));
    Ok(())
}
