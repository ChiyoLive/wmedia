//! A recording is read again and decoded with our own decoders. What is heard
//! and seen after a seek is compared with the sound of an encoder decoded
//! without a break.
use super::*;
use std::{collections::BTreeMap, ops::Range};
use wmedia_audio::aac::AacDecoder;
use wmedia_core::{AnyPacket, AnyStream, Decoder};
use wmedia_format::demux::{Event, MediaReader, SeekState, Step};
use wmedia_h264_dec::H264Decoder;

/// The first picture is shown two pictures after the start of the file.
const SHOWN: i64 = 1600;

fn send<D: Decoder>(decoder: &mut D, packet: Packet<D::Media>) {
    assert!(decoder.send(packet).is_ok());
}

/// Everything that the encoder made, decoded in one go from its first unit.
fn reference(sound: &Sound) -> BTreeMap<i64, [f32; 2]> {
    let mut decoder = AacDecoder::new();
    let mut heard = BTreeMap::new();
    for packet in &sound.packets {
        let at = start_of(packet);
        send(&mut decoder, packet.clone());
        listen(&mut decoder, at, &(i64::MIN..i64::MAX), &mut heard);
    }
    heard
}

/// Keep the samples of the next block that are in this range.
fn listen(
    decoder: &mut AacDecoder,
    at: i64,
    valid: &Range<i64>,
    heard: &mut BTreeMap<i64, [f32; 2]>,
) {
    let Output::Ready(block) = decoder.receive().unwrap() else {
        panic!("one block for each unit")
    };
    let sides = [block.channel(0).unwrap(), block.channel(1).unwrap()];
    for (i, (&a, &b)) in sides[0].iter().zip(sides[1]).enumerate() {
        let at = at + i as i64;
        if valid.contains(&at) {
            assert!(heard.insert(at, [a, b]).is_none(), "{at} comes twice");
        }
    }
}

/// An application that keeps its decoders and resets them for each seek.
struct Player<'a> {
    file: &'a Bytes,
    reader: MediaReader,
    video: H264Decoder,
    sound: BTreeMap<u32, (Range<i64>, AacDecoder)>,
}

/// Pictures by time in pictures, in the order of the decoder, and sound by
/// track and sample.
#[derive(Default)]
struct Played {
    pictures: Vec<(i64, Vec<u8>)>,
    sound: BTreeMap<u32, BTreeMap<i64, [f32; 2]>>,
}

impl<'a> Player<'a> {
    fn new(file: &'a Bytes) -> Self {
        let mut player = Self {
            file,
            reader: MediaReader::new(file.len() as u64),
            video: H264Decoder::default(),
            sound: BTreeMap::new(),
        };
        while !matches!(player.next(), Some(Event::Info)) {}
        let info = player.reader.info().unwrap();
        assert_eq!(info.seek, SeekState::Ready);
        for track in info.tracks.iter().filter_map(|t| t.track()) {
            if let AnyStream::Audio(_) = track.stream {
                let valid = track.presentation.clone().unwrap();
                player.sound.insert(track.id, (valid, AacDecoder::new()));
            }
        }
        player
    }

    fn next(&mut self) -> Option<Event> {
        match self.reader.poll(0, self.file).unwrap() {
            Step::Event(event) => Some(event),
            Step::End => None,
            Step::Read(range) => panic!("{range:?} is there"),
        }
    }

    /// Play from this sample to the end of the file.
    fn play(&mut self, from: i64) -> Played {
        self.reader
            .seek(Timestamp {
                ticks: from,
                time_base: TimeBase::new(1, 48_000).unwrap(),
            })
            .unwrap();
        self.video.reset().unwrap();
        for (_, decoder) in self.sound.values_mut() {
            decoder.reset().unwrap();
        }
        let mut played = Played::default();
        while let Some(event) = self.next() {
            let Event::Packet(sample) = event else {
                assert!(matches!(event, Event::Track(_)), "{event:?}");
                continue;
            };
            match sample.packet {
                AnyPacket::Video(packet) => {
                    send(&mut self.video, packet);
                    self.look(from, &mut played);
                }
                AnyPacket::Audio(packet) => {
                    let (valid, decoder) = self.sound.get_mut(&sample.track).unwrap();
                    let valid = valid.start.max(from)..valid.end;
                    let at = start_of(&packet);
                    send(decoder, packet);
                    let heard = played.sound.entry(sample.track).or_default();
                    listen(decoder, at, &valid, heard);
                }
            }
        }
        self.video.finish().unwrap();
        self.look(from, &mut played);
        played.sound.retain(|_, heard| !heard.is_empty());
        played
    }

    fn look(&mut self, from: i64, played: &mut Played) {
        while let Output::Ready(frame) = self.video.receive().unwrap() {
            let pts = frame.pts.unwrap();
            let (n, d) = pts.time_base.ratio();
            let at = pts.ticks * i64::from(n) * 60 / i64::from(d);
            // One that is still on the screen at that time is the first.
            if (at + 1) * 800 > from {
                let view = frame.view();
                let plane = view.plane(0).unwrap();
                let rows = plane.data.chunks(plane.stride).take(48);
                let luma = rows.flat_map(|row| &row[..48]).copied().collect();
                played.pictures.push((at, luma));
            }
        }
    }
}

/// Ends that are no multiples of 1024, from encoders that start with the track
/// and from one that has run for long, and one track of 300 samples.
#[test]
fn a_seek_gives_the_same_sound_and_pictures_as_reading_on() {
    let video = pictures(0, 720, true);
    let stereo = format(48_000, 2);
    let shared = chord(stereo, -50_001, 700_000, 550.);
    let sounds = [
        (&shared, 0..576_000 - 11),
        (&chord(stereo, 480_000, 48_000, 440.), 480_000..528_000),
        (&shared, 200_123..250_777),
        (&chord(stereo, 300_500, 300, 330.), 300_500..300_800),
    ];
    let mut file = File::new();
    file.video(&video[0]);
    let ids: Vec<_> = sounds
        .iter()
        .map(|(s, valid)| file.add(s, "声音", false, Some(valid.start)))
        .collect();
    for p in &video[1..] {
        file.video(p);
    }
    for (id, (s, valid)) in ids.iter().zip(&sounds) {
        for p in &s.packets {
            // A subscriber gets the units from shortly before its start.
            if (valid.start - 3000..valid.end).contains(&start_of(p)) {
                file.audio(*id, p);
            }
        }
        file.mux.end_audio(*id, valid.end).unwrap();
    }
    let data = Bytes::from(file.finish().0);

    let mut player = Player::new(&data);
    let guest = &player.sound[&ids[1].0].0;
    assert_eq!(*guest, 481_600..529_600);
    let whole = player.play(0);
    assert_eq!(whole.pictures.len(), 720);
    for (i, (at, _)) in whole.pictures.iter().enumerate() {
        assert_eq!(*at, i as i64 + 2, "display order");
    }
    for (id, (s, valid)) in ids.iter().zip(&sounds) {
        let mut wanted = reference(s);
        wanted.retain(|at, _| valid.contains(at));
        let wanted = wanted.into_iter().map(|(at, v)| (at + SHOWN, v)).collect();
        assert!(whole.sound[&id.0] == wanted, "track {}", id.0);
        assert_eq!(wanted.len() as i64, valid.end - valid.start);
    }

    // Between keyframes, at the ends of tracks, at the end of the file, and
    // back at the start more than once.
    let mut places = vec![SHOWN, 150_001, 96_000 + SHOWN, 95_999 + SHOWN];
    for (_, valid) in &sounds {
        for edge in [valid.start, valid.end] {
            places.extend([-1025, -1, 0, 1, 700].map(|d| edge + SHOWN + d));
        }
    }
    places.extend([577_000, 0, 0]);
    for from in places {
        let played = player.play(from);
        let mut pictures = whole.pictures.clone();
        pictures.retain(|(at, _)| (at + 1) * 800 > from);
        assert!(played.pictures == pictures, "pictures from {from}");
        let mut sound = whole.sound.clone();
        sound.retain(|_, heard| {
            heard.retain(|&at, _| at >= from);
            !heard.is_empty()
        });
        assert!(played.sound == sound, "sound from {from}");
    }
}
