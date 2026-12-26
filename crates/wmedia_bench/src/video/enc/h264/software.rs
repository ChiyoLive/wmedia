//! Runs the software encoder the way an application does: the presets of the
//! library, a configurable worker pool, and pictures from another thread.
use super::run::{Log, Pictures, Run, Settings};
use crate::Result;
use std::{
    fs::File,
    io::{BufWriter, Write},
    sync::mpsc::sync_channel,
    thread,
    time::Instant,
};
use wmedia_core::{Encoder as _, Output, Session as _};
use wmedia_h264_enc::{EncodingMode, H264Config, H264Encoder, RateControl};

pub(super) fn run(run: &Run) -> Result<()> {
    let size = run
        .size
        .ok_or("the software encoder takes raw pictures, so it needs --size")?;
    let mode = match run.settings {
        Settings::Zero => EncodingMode::ZeroLatency,
        Settings::Live => EncodingMode::Live,
        Settings::Recording => EncodingMode::Recording,
    };
    let rate = match (run.rate.bitrate, run.rate.crf, run.rate.qp) {
        (Some(bitrate), ..) => RateControl::Abr {
            bitrate,
            vbv_size: bitrate,
        },
        (_, Some(crf), _) => RateControl::Crf(crf),
        (.., qp) => RateControl::Cqp(qp.ok_or("no rate")?),
    };
    let mut log = Log::new(run)?;
    let start = Instant::now();
    #[cfg_attr(
        not(all(feature = "rayon", not(target_arch = "wasm32"))),
        expect(unused_mut)
    )]
    let mut config = H264Config {
        slices: run.slices.unwrap_or(run.threads.get().min(16)),
        ..H264Config::preset(mode, rate)
    };
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    if run.threads.get() > 1 {
        let pool = rayon_core::ThreadPoolBuilder::new()
            .num_threads(run.threads.get().into())
            .build()?;
        config.threads.pool = Some(pool.into());
    }
    #[cfg(not(all(feature = "rayon", not(target_arch = "wasm32"))))]
    if run.threads.get() > 1 {
        return Err("threads require a native build with the rayon feature".into());
    }
    let mut encoder = H264Encoder::new(config, size, run.fps, run.fps)?;
    // One picture more than the encoder keeps is on its way, another is read.
    let mut pictures = Pictures::open(run, size, mode.lookahead() + 2)?;
    let mut checksums = run.checksums.as_ref().map(|_| Vec::new());
    let mut receive = |encoder: &mut H264Encoder, log: &mut Log| -> Result<bool> {
        loop {
            match encoder.receive()? {
                Output::Ready(packet) => {
                    let index = log.packet(&packet)?;
                    if let Some(sums) = &mut checksums {
                        let planes = encoder.reconstruction().ok_or("no reconstruction")?;
                        let width = size.width.get() as usize;
                        let rows = planes
                            .iter()
                            .zip([width, width / 2, width / 2])
                            .flat_map(|(p, w)| p.data.chunks(p.stride).map(move |row| &row[..w]));
                        if sums.len() <= index {
                            sums.resize(index + 1, 0);
                        }
                        sums[index] = checksum(rows);
                    }
                }
                Output::End => return Ok(true),
                Output::NeedInput | Output::Pending => return Ok(false),
            }
        }
    };
    let pace = run.pace();
    thread::scope(|scope| -> Result<()> {
        let (sender, receiver) = sync_channel(0);
        scope.spawn(move || {
            let mut first = None;
            for n in 0.. {
                let picture = pictures.read().map_err(|e| e.to_string());
                let due = pace.map(|pace| *first.get_or_insert_with(Instant::now) + pace * n);
                if let Some(due) = due {
                    thread::sleep(due.saturating_duration_since(Instant::now()));
                }
                let Some(picture) = picture.transpose() else {
                    break;
                };
                // It fails after an error of the encoder.
                if sender.send((due, picture)).is_err() {
                    break;
                }
            }
        });
        for (due, picture) in receiver {
            let mut picture = picture?;
            picture.pts = Some(log.pts());
            // A picture that waits for a slow encoder is late too.
            log.sent(due.unwrap_or_else(Instant::now));
            encoder
                .send(picture)
                .map_err(|e| format!("the encoder refuses the picture: {e:?}"))?;
            receive(&mut encoder, &mut log)?;
        }
        Ok(())
    })?;
    encoder.finish()?;
    if !receive(&mut encoder, &mut log)? {
        return Err("the encoder does not end".into());
    }
    let elapsed = start.elapsed();
    if let (Some(path), Some(sums)) = (&run.checksums, checksums) {
        let mut file = BufWriter::new(File::create(path)?);
        for sum in sums {
            writeln!(file, "0x{sum:08x}")?;
        }
        file.flush()?;
    }
    log.finish(elapsed)
}

/// The checksum that the framecrc format of FFmpeg prints: Adler-32 from zero.
fn checksum<'a>(rows: impl Iterator<Item = &'a [u8]>) -> u32 {
    let (mut a, mut b) = (0u32, 0u32);
    for row in rows {
        // The sums of so many bytes fit into 32 bits.
        for bytes in row.chunks(5552) {
            for &byte in bytes {
                a += u32::from(byte);
                b += a;
            }
            a %= 65521;
            b %= 65521;
        }
    }
    b << 16 | a
}

#[test]
fn checksums_do_not_depend_on_the_rows() {
    let data: Vec<u8> = (0..20_000u32).map(|n| (n * 7 + 250) as u8).collect();
    let whole = checksum([&data[..]].into_iter());
    assert_eq!(whole, checksum(data.chunks(33)));
    // "Wikipedia" is 0x11e60398 from one. Without it, both sums lack the
    // start: one in the low half, one for each of nine bytes in the high half.
    let text = checksum([&b"Wikipedia"[..]].into_iter());
    assert_eq!(text, 0x11e6_0398 - 0x0009_0001);
}
