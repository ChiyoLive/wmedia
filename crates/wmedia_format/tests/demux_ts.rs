//! Synthetic transport packets. No IO, platform codec or external tools.
use std::sync::Arc;
use wmedia_core::{
    AnyPacket, AnyStream, Audio, Bytes, Codec, CodecId, CodecParameters, FramingId, Packet,
    PacketFlags, PacketTiming, StreamDesc, TimeBase,
};
use wmedia_format::demux::{Error, Event, MpegTsCodecMapping, MpegTsDemuxer, PesInput};
use wmedia_h264::{H264, ParameterSets, Pps, Sps};

const AUDIO: u16 = 257;
const VIDEO: u16 = 256;
const WRAP: u64 = 1 << 33;

fn frame(pid: u16, cc: u8, start: bool, payload: &[u8]) -> [u8; 188] {
    let mut data = [0xff; 188];
    data[..4].copy_from_slice(&[
        0x47,
        ((pid >> 8) as u8) | (u8::from(start) << 6),
        pid as u8,
        0x10 | (cc & 15),
    ]);
    assert!((1..=184).contains(&payload.len()));
    if payload.len() < 184 {
        data[3] |= 0x20;
        data[4] = (183 - payload.len()) as u8;
        data[5] = 0;
    }
    data[188 - payload.len()..].copy_from_slice(payload);
    data
}

fn section(pid: u16, tag: u8, id: u16, body: &[u8]) -> [u8; 188] {
    versioned(pid, tag, id, 0, body)
}

fn versioned(pid: u16, tag: u8, id: u16, version: u8, body: &[u8]) -> [u8; 188] {
    let mut data = vec![0, tag, 0xb0, (9 + body.len()) as u8];
    data.extend(id.to_be_bytes());
    data.extend([0xc1 | (version << 1), 0, 0]);
    data.extend(body);
    let mut crc = u32::MAX;
    for &b in &data[1..] {
        for bit in (0..8).rev() {
            let carry = (crc >> 31) ^ u32::from((b >> bit) & 1);
            crc = (crc << 1) ^ (carry * 0x04c11db7);
        }
    }
    data.extend(crc.to_be_bytes());
    frame(pid, version, true, &data)
}

fn tables() -> Vec<u8> {
    let pat = section(0, 0, 1, &[0, 3, 0xe0, 40, 0, 7, 0xe0, 42]);
    let pmt = section(
        40,
        2,
        3,
        &[
            0xe1, 0, 0xf0, 0, 0x1b, 0xe1, 0, 0xf0, 0, 15, 0xe1, 1, 0xf0, 0,
        ],
    );
    [pat, pmt].concat()
}

fn stamp(prefix: u8, value: u64) -> [u8; 5] {
    [
        prefix << 4 | ((value >> 29) as u8 & 14) | 1,
        (value >> 22) as u8,
        (value >> 14) as u8 | 1,
        (value >> 7) as u8,
        (value << 1) as u8 | 1,
    ]
}

fn pes(video: bool, pts: u64, payload: &[u8]) -> Vec<u8> {
    let mut packet = vec![0, 0, 1, if video { 0xe0 } else { 0xc0 }];
    let length = if video { 0 } else { (8 + payload.len()) as u16 };
    packet.extend(length.to_be_bytes());
    packet.extend([0x80, 0x80, 5]);
    packet.extend(stamp(2, pts));
    packet.extend(payload);
    packet
}

// A stereo LC frame at 48 kHz. Only the ADTS header is interpreted here.
fn adts(payload: u8) -> [u8; 8] {
    [0xff, 0xf1, 0x4c, 0x80, 1, 0x1f, 0xfc, payload]
}

fn receive(data: &[u8], chunks: usize) -> Vec<Event> {
    let mut out = Vec::new();
    let mut ts = MpegTsDemuxer::new();
    for chunk in data.chunks(chunks) {
        ts.push(chunk, |event| out.push(event)).unwrap();
    }
    ts.finish(|event| out.push(event)).unwrap();
    ts.finish(|_| panic!("drained twice")).unwrap();
    assert_eq!(ts.push(&[], |_| {}), Err(Error::Finished));
    out
}

fn audio(events: &[Event]) -> Vec<&Packet<Audio>> {
    events
        .iter()
        .filter_map(|event| {
            if let Event::Packet(s) = event
                && let AnyPacket::Audio(ref packet) = s.packet
            {
                assert_eq!(s.track, u32::from(AUDIO));
                Some(packet)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn split_pes_header_and_adts_frames_keep_the_sample_clock() {
    let mut data = tables();
    let mut body = adts(41).to_vec();
    body.extend(&adts(42)[..3]);
    let first = pes(false, 90_000, &body);
    // Even the PES prefix is incomplete at the end of this TS packet.
    data.extend(frame(AUDIO, 14, true, &first[..2]));
    data.extend(frame(AUDIO, 15, false, &first[2..]));
    let next = [&adts(42)[3..], &adts(43), &adts(44)].concat();
    data.extend(frame(AUDIO, 0, true, &pes(false, 93_840, &next)));
    for stride in [188, 192, 204] {
        let mut input = Vec::new();
        for chunk in data.as_chunks::<188>().0 {
            if stride == 192 {
                input.extend([0; 4]);
            }
            input.extend(chunk);
            if stride == 204 {
                input.extend([0; 16]);
            }
        }
        for chunk in [1, 2, 7, 187, 188, 193, 400, input.len()] {
            let events = receive(&input, chunk);
            let Event::Track(track) = &events[0] else {
                panic!()
            };
            let AnyStream::Audio(desc) = &track.stream else {
                panic!()
            };
            assert_eq!(desc.codec.init_data.as_ref(), [0x11, 0x90]);
            assert_eq!(desc.time_base.ratio(), (1, 48_000));
            let packets = audio(&events);
            assert_eq!((packets.len(), events.len()), (4, 5));
            for (i, p) in packets.iter().enumerate() {
                assert!(Arc::ptr_eq(desc, &p.stream));
                assert_eq!(p.data.as_ref(), [41 + i as u8]);
                assert_eq!(p.timing.pts, Some(48_000 + i as i64 * 1024));
                assert_eq!(p.timing.dts, p.timing.pts);
                assert_eq!(p.timing.duration, Some(1024));
            }
        }
    }
}

#[test]
fn a_duplicate_does_not_duplicate_audio_and_loss_does_not_splice_frames() {
    let mut data = tables();
    let a = frame(AUDIO, 0, true, &pes(false, 0, &adts(21)));
    data.extend(a);
    data.extend(a);
    data.extend(frame(AUDIO, 1, true, &pes(false, 1920, &adts(22)[..5])));
    data.extend(frame(AUDIO, 3, true, &pes(false, 5760, &adts(24))));
    let events = receive(&data, 13);
    let packets = audio(&events);
    assert_eq!(packets.len(), 2);
    assert_eq!(packets[0].data.as_ref(), [21]);
    assert_eq!(packets[1].data.as_ref(), [24]);
    assert_eq!(packets[1].timing.pts, Some(3072));
    assert!(matches!(
        events[2],
        Event::Discontinuity { track: Some(257) }
    ));
}

#[test]
fn timestamps_wrap_once_and_config_changes_leave_the_old_packet_intact() {
    let mut data = tables();
    data.extend(frame(AUDIO, 0, true, &pes(false, WRAP - 1920, &adts(1))));
    data.extend(frame(AUDIO, 1, true, &pes(false, 0, &adts(2))));
    let mut mono = adts(3);
    mono[3] = 0x40;
    data.extend(frame(AUDIO, 2, true, &pes(false, 1920, &mono)));
    let events = receive(&data, 41);
    let packets = audio(&events);
    assert_eq!(packets.len(), 3);
    let first = packets[0].timing.pts.unwrap();
    assert_eq!(packets[2].timing.pts, Some(first + 2048));
    assert!(Arc::ptr_eq(&packets[0].stream, &packets[1].stream));
    assert!(!Arc::ptr_eq(&packets[1].stream, &packets[2].stream));
    assert_eq!(packets[1].stream.media.channels.get(), 2);
    assert_eq!(packets[2].stream.media.channels.get(), 1);
    assert_eq!(events.len(), 5);
}

#[test]
fn a_video_pes_can_span_pictures_and_a_picture_can_span_pes() {
    let mut data = tables();
    let sps = Sps {
        width_mbs: 5,
        height_units: 3,
        ..Sps::default()
    };
    let config = ParameterSets::new(sps, Pps::default()).unwrap();
    let (media, _, sets) = H264::describe(&config);
    let first = [&sets[..], &[0, 0, 0, 1, 0x65, 0xb8, 0x11, 0x55]].concat();
    let second = [0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 0x41, 0xb8, 0x22];
    let third = [0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 0x41, 0xb8, 0x33];
    let split = first.len() - 1;
    data.extend(frame(VIDEO, 0, true, &pes(true, 4500, &first[..split])));
    data.extend(frame(
        VIDEO,
        1,
        true,
        &pes(true, 7500, &[&first[split..], &second, &third].concat()),
    ));
    let events = receive(&data, 1);
    assert_eq!(events.len(), 4);
    let Event::Track(t) = &events[0] else {
        panic!()
    };
    let AnyStream::Video(desc) = &t.stream else {
        panic!()
    };
    assert_eq!(desc.media, media);
    assert_eq!(desc.time_base, TimeBase::new(1, 90_000).unwrap());
    assert_eq!(desc.codec.init_data, sets);
    let expected = [
        (&first[..], Some(4500)),
        (&second[..], Some(7500)),
        (&third[..], None),
    ];
    for (i, (bytes, pts)) in expected.into_iter().enumerate() {
        let Event::Packet(sample) = &events[i + 1] else {
            panic!()
        };
        let AnyPacket::Video(p) = &sample.packet else {
            panic!()
        };
        assert!(Arc::ptr_eq(desc, &p.stream));
        assert_eq!(p.flags.random_access, i == 0);
        assert_eq!(p.timing.pts, pts);
        assert_eq!(p.data.as_ref(), bytes);
    }
}

#[test]
fn program_choice_survives_reset_but_holds_no_stale_data() {
    let mut data = tables();
    data.extend(section(42, 2, 7, &[0xe1, 2, 0xf0, 0, 15, 0xe1, 2, 0xf0, 0]));
    data.extend(frame(AUDIO, 0, true, &pes(false, 0, &adts(1))));
    data.extend(frame(258, 0, true, &pes(false, 0, &adts(2))));
    let mut reader = MpegTsDemuxer::with_program(7);
    reader.push(&data[..440], |_| panic!()).unwrap();
    reader.reset();
    let mut events = vec![];
    reader.push(&data, |e| events.push(e)).unwrap();
    assert_eq!(reader.programs().collect::<Vec<_>>(), [3, 7]);
    assert_eq!(reader.selected_program(), Some(7));
    reader.finish(|e| events.push(e)).unwrap();
    assert_eq!(events.len(), 2);
    let Event::Packet(p) = &events[1] else {
        panic!()
    };
    assert_eq!(p.track, 258);
    let AnyPacket::Audio(a) = &p.packet else {
        panic!()
    };
    assert_eq!(a.data, Bytes::from_static(&[2]));
}

#[test]
fn incomplete_input_and_missing_tables_are_explicit() {
    let mut data = tables();
    data.extend(frame(AUDIO, 0, true, &pes(false, 0, &adts(5)[..6])));
    let mut ts = MpegTsDemuxer::new();
    ts.push(&data, |_| {}).unwrap();
    assert_eq!(ts.finish(|_| {}), Err(Error::Truncated));
    ts.reset();
    ts.push(&[0; 400], |_| {}).unwrap();
    assert!(matches!(ts.finish(|_| {}), Err(Error::Invalid(_))));
}

// A downstream convention, one private audio unit per complete PES.
struct PrivateAudio {
    stream: Arc<StreamDesc<Audio>>,
    timing: PacketTiming,
    data: Vec<u8>,
}

impl MpegTsCodecMapping for PrivateAudio {
    type Media = Audio;
    fn push(
        &mut self,
        input: PesInput<'_>,
        emit: &mut dyn FnMut(Packet<Audio>),
    ) -> Result<(), Error> {
        match input {
            PesInput::Start { timing, .. } => self.timing = timing,
            PesInput::Data(data) => self.data.extend(data),
            PesInput::Reset => self.data.clear(),
            PesInput::End => emit(Packet {
                stream: self.stream.clone(),
                data: std::mem::take(&mut self.data).into(),
                timing: self.timing,
                flags: PacketFlags {
                    random_access: true,
                },
            }),
            PesInput::Finish => assert!(self.data.is_empty()),
        }
        Ok(())
    }
}

#[test]
fn private_pes_mapping_handles_loss_and_a_descriptor_change_without_global_state() {
    let mut data = section(0, 0, 1, &[0, 3, 0xe0, 40]).to_vec();
    let map = |version| {
        versioned(
            40,
            2,
            3,
            version,
            &[0xe1, 1, 0xf0, 0, 6, 0xe1, 1, 0xf0, 3, 0x80, 1, version],
        )
    };
    data.extend(map(0));
    data.extend(frame(AUDIO, 0, true, &pes(false, 1800, &[1, 2])[..15]));
    // A lost continuation aborts the first PES.
    let valid = pes(false, 3600, &[3, 4]);
    data.extend(frame(AUDIO, 2, true, &valid[..15]));
    data.extend(frame(AUDIO, 3, false, &valid[15..]));
    data.extend(map(1));
    data.extend(frame(AUDIO, 0, true, &pes(false, 5400, &[5, 6])));

    let events = receive(&data, 3);
    assert!(matches!(events[0], Event::Unsupported { track: 257, .. }));
    assert!(audio(&events).is_empty());
    let mut ts = MpegTsDemuxer::new().with_audio_mapping(6, |d, time_base| {
        assert_eq!(time_base.ratio(), (1, 90_000));
        assert_eq!(d[..2], [0x80, 1]);
        Ok(PrivateAudio {
            stream: Arc::new(StreamDesc {
                media: Audio {
                    sample_rate: 48_000.try_into().unwrap(),
                    channels: 2.try_into().unwrap(),
                },
                time_base,
                codec: CodecParameters {
                    codec: CodecId("example.org/audio"),
                    framing: FramingId("example.org/unit"),
                    init_data: Bytes::copy_from_slice(&d[2..]),
                },
            }),
            timing: PacketTiming::default(),
            data: Vec::new(),
        })
    });
    for _ in 0..2 {
        let mut events = Vec::new();
        ts.push(&data, |e| events.push(e)).unwrap();
        ts.finish(|e| events.push(e)).unwrap();
        assert_eq!(ts.selected_program(), Some(3));
        let packets = audio(&events);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0].data.as_ref(), [3, 4]);
        assert_eq!(packets[1].data.as_ref(), [5, 6]);
        assert_eq!(packets[0].timing.pts, Some(3600));
        assert_eq!(packets[1].timing.pts, Some(5400));
        assert_eq!(packets[0].stream.codec.init_data.as_ref(), [0]);
        assert_eq!(packets[1].stream.codec.init_data.as_ref(), [1]);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Track(_)))
                .count(),
            2
        );
        ts.reset();
    }
}

#[test]
fn an_unsupported_layout_does_not_stop_a_second_audio_pid() {
    let mut data = section(0, 0, 1, &[0, 3, 0xe0, 40]).to_vec();
    data.extend(section(
        40,
        2,
        3,
        &[0xe1, 1, 0xf0, 0, 15, 0xe1, 2, 0xf0, 0, 15, 0xe1, 1, 0xf0, 0],
    ));
    let mut pce = adts(0);
    pce[3] = 0;
    data.extend(frame(258, 0, true, &pes(false, 0, &pce)));
    data.extend(frame(258, 1, true, &pes(false, 1920, &pce)));
    data.extend(frame(AUDIO, 0, true, &pes(false, 0, &adts(5))));
    let events = receive(&data, 7);
    assert!(matches!(events[0], Event::Unsupported { track: 258, .. }));
    assert_eq!(events.len(), 3);
    assert_eq!(audio(&events)[0].data.as_ref(), [5]);
}

#[test]
fn pts_and_dts_can_straddle_a_wrap_and_a_short_tail_keeps_the_last_picture() {
    let mut data = tables();
    let config = ParameterSets::new(Sps::default(), Pps::default()).unwrap();
    let (_, _, sets) = H264::describe(&config);
    let mut packet = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0xc0, 10];
    packet.extend(stamp(3, 1800));
    packet.extend(stamp(1, WRAP - 1800));
    packet.extend_from_slice(&sets);
    packet.extend([0, 0, 0, 1, 0x65, 0xb8, 0x11, 0x55]);
    data.extend(frame(VIDEO, 0, true, &packet));
    data.extend([0x47, 0x41, 1, 0x10, 0]);
    let events = receive(&data, 15);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Discontinuity { track: None }))
    );
    let Event::Packet(sample) = events.last().unwrap() else {
        panic!()
    };
    let AnyPacket::Video(packet) = &sample.packet else {
        panic!()
    };
    assert_eq!(packet.timing.dts, Some(WRAP as i64 - 1800));
    assert_eq!(packet.timing.pts, Some(WRAP as i64 + 1800));
}

#[test]
fn selecting_a_different_program_drops_partial_units_even_if_the_pid_is_reused() {
    let mut ts = MpegTsDemuxer::new();
    let mut data = tables();
    data.extend(frame(AUDIO, 0, true, &pes(false, 0, &adts(7)[..4])));
    data.extend(frame(0x1fff, 0, false, &[0xff; 184]));
    ts.push(&data, |_| panic!("incomplete unit")).unwrap();
    assert_eq!(ts.selected_program(), Some(3));
    assert_eq!(ts.programs().collect::<Vec<_>>(), [3, 7]);
    ts.select_program(Some(3), |_| panic!("same selection"))
        .unwrap();
    let mut events = Vec::new();
    ts.select_program(Some(7), |e| events.push(e)).unwrap();
    assert_eq!(ts.selected_program(), Some(7));
    assert!(matches!(
        events.as_slice(),
        [Event::Discontinuity { track: None }]
    ));
    let map = section(42, 2, 7, &[0xe1, 1, 0xf0, 0, 15, 0xe1, 1, 0xf0, 0]);
    let sound = frame(AUDIO, 0, true, &pes(false, 9000, &adts(8)));
    ts.push(&[map, sound].concat(), |e| events.push(e)).unwrap();
    ts.finish(|e| events.push(e)).unwrap();
    let packets = audio(&events);
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].data.as_ref(), [8]);
    assert_eq!(packets[0].timing.pts, Some(4800));
    assert_eq!(ts.select_program(None, |_| {}), Err(Error::Finished));
    ts.reset();
    ts.push(&data, |_| panic!()).unwrap();
    assert_eq!(ts.selected_program(), Some(7));
    ts.select_program(None, |_| panic!()).unwrap();
    assert_eq!(ts.selected_program(), Some(3));
}

#[test]
fn a_scrambled_pid_is_reported_once_and_does_not_interrupt_clear_audio() {
    let mut data = tables();
    for i in 0..4 {
        let mut scrambled = frame(VIDEO, i, true, &[0x11; 184]);
        scrambled[3] |= 0x80;
        data.extend(scrambled);
    }
    data.extend(frame(AUDIO, 2, true, &pes(false, 9000, &adts(8))));
    let events = receive(&data, 7);
    assert_eq!(events.len(), 3);
    assert!(matches!(events[0], Event::Unsupported { track: 256, .. }));
    assert_eq!(audio(&events)[0].timing.pts, Some(4800));
}

#[test]
fn video_switches_configuration_only_when_a_slice_selects_it() {
    let describe = |id, width| {
        let sps = Sps {
            id,
            width_mbs: width,
            height_units: 3,
            ..Default::default()
        };
        let pps = Pps {
            id,
            sps_id: id,
            ..Default::default()
        };
        H264::describe(&ParameterSets::new(sps, pps).unwrap())
    };
    let (first, _, a) = describe(0, 5);
    let (next, _, b) = describe(1, 6);
    let mut data = tables();
    // Advertise the second pair one picture before using it.
    for (i, (sets, idr, pps)) in [
        (&a[..], true, 0xb8),
        (&b[..], false, 0xb8),
        (&[][..], true, 0xb4),
    ]
    .into_iter()
    .enumerate()
    {
        let unit = [
            &[0, 0, 1, 9, 0xf0],
            sets,
            &[0, 0, 1, if idr { 0x65 } else { 0x41 }, pps, 0x11],
        ]
        .concat();
        data.extend(frame(
            VIDEO,
            i as u8,
            true,
            &pes(true, i as u64 * 3000, &unit),
        ));
    }
    let events = receive(&data, 19);
    assert_eq!(events.len(), 5);
    let packet = |i: usize| {
        let Event::Packet(s) = &events[i] else {
            panic!("missing packet")
        };
        let AnyPacket::Video(p) = &s.packet else {
            panic!("missing picture")
        };
        p
    };
    assert!(Arc::ptr_eq(&packet(1).stream, &packet(2).stream));
    assert_eq!(packet(1).stream.media, first);
    assert_eq!(packet(2).stream.codec.init_data, a);
    assert_eq!(packet(4).stream.media, next);
    assert_eq!(packet(4).stream.codec.init_data, b);
    assert_eq!(packet(4).timing.pts, Some(6000));
}

#[test]
fn a_private_stream_hint_applies_only_to_the_named_pid() {
    let mut data = section(0, 0, 1, &[0, 3, 0xe0, 40]).to_vec();
    data.extend(section(
        40,
        2,
        3,
        &[
            0xe1, 1, 0xf0, 0, 6, 0xe1, 1, 0xf0, 0, 6, 0xe1, 2, 0xf0, 0, 15, 0xe1, 3, 0xf0, 0,
        ],
    ));
    for pid in [AUDIO, 258, 259] {
        data.extend(frame(pid, 1, true, &pes(false, 0, &adts(pid as u8))));
    }
    let mut ts = MpegTsDemuxer::new()
        .with_private_stream_type(AUDIO, 0x0f)
        .with_private_stream_type(259, 0x1b); // PMT already specifies ADTS here.
    let mut events = Vec::new();
    ts.push(&data, |e| events.push(e)).unwrap();
    ts.finish(|e| events.push(e)).unwrap();
    assert!(matches!(events[0], Event::Unsupported { track: 258, .. }));
    let packets = events
        .into_iter()
        .filter_map(|event| match event {
            Event::Packet(s) if matches!(s.packet, AnyPacket::Audio(_)) => Some(s.track),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(packets, [257, 259]);
}
