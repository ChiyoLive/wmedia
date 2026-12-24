//! Decodes a raw H.264 stream and prints the speed.
//!
//! `cargo run --release -p wmedia_h264_dec --features rayon --example decode -- INPUT [THREADS] [OUTPUT.yuv]`
use rayon_core::ThreadPoolBuilder;
use std::{
    fs::File,
    io::{BufWriter, Write},
    sync::Arc,
    time::{Duration, Instant},
};
use wmedia_core::{
    Bytes, Codec, CodecParameters, Decoder, Frame, Output, Packet, PacketFlags, PacketTiming,
    Session, StreamDesc, SubmitError, Threads, TimeBase, Video, Yuv420p,
};
use wmedia_h264::{ANNEX_B, AccessUnits, H264};
use wmedia_h264_dec::{H264Decoder, H264DecoderConfig};

// No threads decode on the calling thread.
fn config(threads: usize) -> Result<H264DecoderConfig, rayon_core::ThreadPoolBuildError> {
    let mut config = H264DecoderConfig::default();
    if threads > 0 {
        let pool = ThreadPoolBuilder::new().num_threads(threads).build()?;
        config.threads = Threads::pool(Arc::new(pool));
    }
    Ok(config)
}

fn write(frame: &Frame<Yuv420p>, output: &mut impl Write) -> std::io::Result<()> {
    let view = frame.view();
    let size = [view.size().width.get(), view.size().height.get()];
    for i in 0..3 {
        let [w, h] = size.map(|v| (v as usize).div_ceil(1 + usize::from(i > 0)));
        let Some(plane) = view.plane(i) else { continue };
        for row in plane.data.chunks(plane.stride).take(h) {
            output.write_all(&row[..w])?;
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    let input = arguments
        .next()
        .ok_or("usage: decode INPUT [THREADS] [OUTPUT.yuv]")?;
    let threads = arguments.next().map_or(Ok(0), |t| t.parse())?;
    let mut output = match arguments.next() {
        Some(path) => Some(BufWriter::new(File::create(path)?)),
        None => None,
    };
    let mut units = Vec::new();
    let mut splitter = AccessUnits::default();
    splitter.push(&std::fs::read(input)?, |unit| units.push(unit));
    splitter.finish(|unit| units.push(unit));
    let stream = Arc::new(StreamDesc {
        // The parameter sets in the stream have the real size.
        media: Video::new(16, 16).ok_or("size")?,
        codec: CodecParameters {
            codec: H264::ID,
            framing: ANNEX_B,
            init_data: Bytes::new(),
        },
        time_base: TimeBase::new(1, 25).ok_or("time base")?,
    });
    let mut decoder = H264Decoder::new(config(threads)?);
    let mut units = units.into_iter();
    let (mut frames, mut damaged, mut time) = (0, 0, Duration::ZERO);
    loop {
        let start = Instant::now();
        let received = decoder.receive()?;
        time += start.elapsed();
        match received {
            Output::Ready(frame) => {
                frames += 1;
                damaged += u32::from(frame.damaged);
                if let Some(output) = &mut output {
                    write(&frame, output)?;
                }
                continue;
            }
            Output::End => break,
            _ => {}
        }
        let start = Instant::now();
        if let Some(data) = units.next() {
            let packet = Packet {
                stream: stream.clone(),
                data,
                timing: PacketTiming::default(),
                flags: PacketFlags::default(),
            };
            match decoder.send(packet) {
                Ok(()) => {}
                Err(SubmitError::Failed(_, error)) => eprintln!("{error}"),
                Err(_) => return Err("the decoder refused a packet".into()),
            }
        } else {
            decoder.finish()?;
        }
        time += start.elapsed();
    }
    let seconds = time.as_secs_f64();
    println!(
        "{frames} frames, {damaged} damaged, {seconds:.3} s, {:.1} fps",
        f64::from(frames) / seconds
    );
    Ok(())
}
