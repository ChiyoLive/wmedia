//! Independent decoder verification uses only the external FFmpeg executable.
use std::{
    io::Write,
    process::{Command, Stdio},
};
use wmedia_core::{Encoder, FramePool, Output, Session, SubmitError, TimeBase, Timestamp, Video};
use wmedia_h264::{
    bits::BitReader,
    nal::{split_annex_b, unescape},
};
use wmedia_h264_enc::IntraEncoder;

fn size(width: u32, height: u32) -> Video {
    Video {
        width: width.try_into().unwrap(),
        height: height.try_into().unwrap(),
    }
}

#[test]
fn session_and_headers() {
    let base = TimeBase::new(1, 30).unwrap();
    let ticks = TimeBase::new(1, 90000).unwrap();
    assert!(IntraEncoder::new(size(15, 16), base, ticks, 25).is_err());
    assert!(IntraEncoder::new(size(16, 16), base, ticks, 52).is_err());
    let mut enc = IntraEncoder::new(size(18, 10), base, ticks, 25).unwrap();
    let mut pool = FramePool::new(size(18, 10), 1).unwrap();
    let mut frame = pool.try_acquire().unwrap().freeze();
    frame.pts = Some(Timestamp {
        ticks: 23110,
        time_base: base,
    });
    enc.send(frame.clone()).unwrap();
    let Err(SubmitError::Full(retry)) = enc.send(frame) else {
        panic!()
    };
    let Output::Ready(pkt) = enc.receive().unwrap() else {
        panic!()
    };
    assert_eq!(pkt.timing.pts, Some(23110 * 3000));
    assert_eq!(pkt.timing.pts, pkt.timing.dts);
    assert!(pkt.flags.random_access);
    let units = split_annex_b(&pkt.data).unwrap();
    assert_eq!(
        units.iter().map(|n| n[0] & 31).collect::<Vec<_>>(),
        [7, 8, 5]
    );
    let raw = unescape(&units[2][1..]).unwrap();
    let mut bits = BitReader::new(&raw);
    assert_eq!([bits.ue(), bits.ue(), bits.ue()], [Ok(0), Ok(2), Ok(0)]);
    enc.send(retry).unwrap();
    enc.finish().unwrap();
    assert!(matches!(enc.receive(), Ok(Output::Ready(_))));
    assert!(matches!(enc.receive(), Ok(Output::End)));
    enc.reset().unwrap();
    assert!(enc.reconstruction().is_none());
    assert!(matches!(enc.receive(), Ok(Output::NeedInput)));
}

fn verify(w: usize, h: usize, qps: &[u8], live: bool) {
    let size = size(w as u32, h as u32);
    let base = TimeBase::new(1001, 30000).unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let mut stream = Vec::new();
    let mut expected = Vec::new();
    let mut rng = 123456789u32;
    let frames = if live { 38 } else { 6 };
    for &qp in qps {
        let mut enc = if live {
            IntraEncoder::live(size, base, base, 35, wmedia_h264_enc::RateControl::Cqp(qp))
        } else {
            IntraEncoder::new(size, base, base, qp)
        }
        .unwrap();
        for frame in 0..frames {
            let mut input = pool.try_acquire().unwrap();
            for (i, (pw, ph)) in [(w, h), (w / 2, h / 2), (w / 2, h / 2)]
                .into_iter()
                .enumerate()
            {
                let (data, stride) = input.plane_mut(i).unwrap();
                for y in 0..ph {
                    for x in 0..pw {
                        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                        data[y * stride + x] = match frame {
                            0 => 128,
                            1 => [0, 255, 0][i],
                            2 => (x * 7 + y * 5 + i * 31) as u8,
                            3 => (rng >> 24) as u8,
                            4 => {
                                if (x / 8 + y / 8 + i) % 2 == 0 {
                                    0
                                } else {
                                    255
                                }
                            }
                            6..=9 => 128,
                            10.. => {
                                (((x + frame) * 11 + (y + frame / 2) * 3 + i * 25) % 192 + 32) as u8
                            }
                            _ => {
                                if x % 17 == 0 && y % 13 == 0 {
                                    255
                                } else {
                                    128
                                }
                            }
                        };
                    }
                }
            }
            enc.send(input.freeze()).unwrap();
            let Output::Ready(pkt) = enc.receive().unwrap() else {
                panic!()
            };
            stream.extend_from_slice(&pkt.data);
            for (plane, width) in enc.reconstruction().unwrap().iter().zip([w, w / 2, w / 2]) {
                for row in plane.data.chunks_exact(plane.stride) {
                    expected.extend_from_slice(&row[..width]);
                }
            }
        }
    }
    let mut child = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-xerror",
            "-err_detect",
            "explode",
            "-f",
            "h264",
            "-i",
            "pipe:0",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&stream));
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}x{}: {}",
        w,
        h,
        String::from_utf8_lossy(&output.stderr)
    );
    writer.join().unwrap().unwrap();
    assert_eq!(output.stdout.len(), expected.len());
    if let Some(i) = output
        .stdout
        .iter()
        .zip(&expected)
        .position(|(a, b)| a != b)
    {
        let n = w * h * 3 / 2;
        panic!(
            "size {w}x{h}, qp {}, frame {}, byte {}: decoder {}, encoder {}",
            qps[i / n / frames],
            i / n % frames,
            i % n,
            output.stdout[i],
            expected[i]
        );
    }
}

#[test]
#[ignore = "requires external ffmpeg"]
fn independent_reconstruction() {
    verify(2, 2, &[0, 26, 51], false);
    verify(50, 34, &(0..=51).collect::<Vec<_>>(), false);
    verify(320, 180, &[0, 17, 32, 51], false);
}

#[test]
#[ignore = "requires external ffmpeg"]
fn filtered_inter_reconstruction() {
    verify(2, 2, &[0, 26, 51], true);
    verify(50, 34, &(0..=51).collect::<Vec<_>>(), true);
    verify(320, 180, &[0, 17, 32, 51], true);
}
