//! What a journal and a damaged media file still give.
use super::*;
use std::{fs, io::Write, process::Stdio};
use wmedia_format::{Journal, RecoverError, Recovered, Recovery};

/// What an application does.
enum Step<'a> {
    Add(&'a Sound, &'static str, Option<i64>),
    Video(&'a Packet<Video>),
    Audio(u32, &'a Packet<Audio>),
    End(u32, i64),
}

/// 1.5 seconds with B pictures. The second track is a guest who comes and
/// goes between two units of a running encoder, the third stays without
/// sound and the last gets only packets that are too early.
struct Session {
    video: Vec<Packet<Video>>,
    sounds: [Sound; 3],
}

impl Session {
    fn new() -> Self {
        let sound = |rate, channels, pitch| {
            let media = format(rate, channels);
            chord(media, 0, rate as usize * 2, pitch)
        };
        Self {
            video: pictures(0, 90, true),
            sounds: [
                sound(48_000, 2, 220.),
                sound(44_100, 1, 440.),
                sound(48_000, 2, 330.),
            ],
        }
    }

    fn steps(&self) -> Vec<Step<'_>> {
        let [master, guest, early] = &self.sounds;
        let mut steps = vec![Step::Add(master, "Master", Some(0))];
        let mut next = [0; 4];
        for (i, picture) in self.video.iter().enumerate() {
            steps.push(Step::Video(picture));
            if i == 20 {
                steps.push(Step::Add(guest, "嘉宾", Some(17_777)));
                steps.push(Step::Add(early, "empty", None));
                steps.push(Step::Add(early, "early", Some(1 << 40)));
            }
            for (track, from, sound) in [(2, 0, master), (3, 21, guest), (5, 30, early)] {
                let at = &mut next[track as usize - 2];
                while let Some(p) = sound.packets.get(*at)
                    && seconds(p) <= seconds(picture)
                {
                    *at += 1;
                    if i >= from && !(track == 3 && i > 70) {
                        steps.push(Step::Audio(track, p));
                    }
                }
            }
            if i == 70 {
                steps.push(Step::End(3, 44_444));
            }
        }
        steps
    }
}

const SESSION: [u8; 16] = *b"session number 1";

fn journal(keep_index: bool) -> Journal {
    Journal {
        session: SESSION,
        keep_index,
    }
}

/// What is on the disk, and how much of it belongs to each checkpoint.
struct Disk {
    mux: Recording,
    media: Vec<u8>,
    journal: Vec<u8>,
    checkpoints: Vec<Mark>,
}

#[derive(Clone, Copy, Debug)]
struct Mark {
    steps: usize,
    media: usize,
    journal: usize,
}

/// Record with a checkpoint after every `every` steps and at the end.
fn record(steps: &[Step], journal: Journal, every: usize) -> Disk {
    let mut d = Disk {
        mux: Recording::new(Container::Mp4)
            .with_journal(journal)
            .unwrap(),
        media: Vec::new(),
        journal: Vec::new(),
        checkpoints: Vec::new(),
    };
    for (i, step) in steps.iter().enumerate() {
        match *step {
            Step::Add(sound, name, valid) => {
                let mut track = AudioTrack::new(sound.stream.clone());
                track.name = name.into();
                track.first_valid_sample = valid;
                d.mux.add_audio(track).unwrap();
            }
            Step::Video(p) => d.media.extend_from_slice(&d.mux.video(p).unwrap()),
            Step::Audio(id, p) => {
                let written = d.mux.audio(TrackId(id), p).unwrap();
                d.media.extend_from_slice(&written.into_bytes());
            }
            Step::End(id, end) => d.mux.end_audio(TrackId(id), end).unwrap(),
        }
        if (i + 1) % every == 0 || i + 1 == steps.len() {
            let point = d.mux.checkpoint().unwrap();
            assert_eq!(point.media, d.media.len() as u64);
            d.journal.extend_from_slice(&point.journal);
            d.checkpoints.push(Mark {
                steps: i + 1,
                media: d.media.len(),
                journal: d.journal.len(),
            });
        }
    }
    d
}

/// The file that the same steps give without a crash.
fn normal(steps: &[Step]) -> (Vec<u8>, Finished) {
    let mut d = record(steps, journal(true), usize::MAX);
    let end = d.mux.finish().unwrap();
    d.media.extend_from_slice(&end.data);
    (d.media, end)
}

fn recover(journal: &[u8], media: &[u8]) -> Result<Recovered, RecoverError> {
    let mut recovery = Recovery::new(journal, media.len() as u64)?;
    while let Some(range) = recovery.next_read() {
        recovery.check(&media[range.start as usize..range.end as usize])?;
    }
    recovery.finish()
}

fn complete(media: &[u8], recovered: &Recovered) -> Vec<u8> {
    [&media[..recovered.media as usize], &recovered.data].concat()
}

/// The last checkpoint that has a picture and is on the disk as a whole.
fn trusted(marks: &[Mark], media: usize, journal: usize) -> Option<Mark> {
    (marks.iter().rev().copied()).find(|m| m.media > 0 && m.media <= media && m.journal <= journal)
}

#[test]
fn b2_recovery_gives_the_same_file_as_a_normal_end() {
    let session = Session::new();
    let steps = session.steps();
    for every in [1, 7, 64] {
        let (kept, released) = (
            record(&steps, journal(true), every),
            record(&steps, journal(false), every),
        );
        assert_eq!(kept.media, released.media);
        assert_eq!(kept.journal, released.journal);
        // Every checkpoint is slow with one after each step.
        for mark in released.checkpoints.iter().step_by(1 + 40 / every) {
            if mark.media == 0 {
                continue;
            }
            let (media, journal) = (&kept.media[..mark.media], &kept.journal[..mark.journal]);
            let recovered = recover(journal, media).unwrap();
            let (file, end) = normal(&steps[..mark.steps]);
            assert!(complete(media, &recovered) == file, "{mark:?}");
            assert_eq!(recovered.tracks, end.tracks);
            assert_eq!(Some(&recovered.patch), end.patch.as_ref());
            assert_eq!((recovered.lost_media, recovered.lost_checkpoints), (0, 0));
            let (_, duration, _) = index(&end.data);
            assert_eq!(recovered.duration.as_micros(), duration.into());
        }
        let tracks = kept.mux.finish().unwrap().tracks;
        assert_eq!(released.mux.tracks(), tracks);
        assert_eq!(tracks[2].content, Content::NoPackets);
        assert_eq!(tracks[3].content, Content::NoValidSamples);
        let Content::Sound { valid, .. } = &tracks[1].content else {
            panic!()
        };
        assert_eq!(*valid, 17_777..44_444);
        // Its index is only in the journal.
        assert_eq!(released.mux.finish().err(), Some(MuxError::Journal));
    }
    // Except for the box with the session, a journal changes nothing.
    let (with, _) = normal(&steps);
    let mut plain = File::new();
    for step in &steps {
        match *step {
            Step::Add(sound, name, valid) => _ = plain.add(sound, name, false, valid),
            Step::Video(p) => plain.video(p),
            Step::Audio(id, p) => plain.audio(TrackId(id), p),
            Step::End(id, end) => plain.mux.end_audio(TrackId(id), end).unwrap(),
        }
    }
    let (plain, _) = plain.finish();
    assert_eq!(with.len(), plain.len() + 40);
    let names = |file| -> Vec<_> { boxes(file).into_iter().map(|(n, _)| n.to_vec()).collect() };
    let mut names_with = names(&with);
    assert_eq!(names_with.remove(1), b"uuid");
    assert_eq!(names_with, names(&plain));
}

#[test]
fn b1_any_cut_falls_back_to_the_last_whole_checkpoint() {
    let session = Session::new();
    let steps = session.steps();
    let d = record(&steps, journal(false), 40);
    let marks = &d.checkpoints;
    let expected: Vec<_> = marks
        .iter()
        .map(|m| (m.media > 0).then(|| normal(&steps[..m.steps]).0))
        .collect();
    let wanted = |mark: Mark| {
        let i = marks.iter().position(|m| m.steps == mark.steps).unwrap();
        expected[i].as_ref().unwrap()
    };
    let test = |media: usize, journal: usize| {
        let result = recover(&d.journal[..journal], &d.media[..media]);
        let Some(mark) = trusted(marks, media, journal) else {
            let error = result.unwrap_err();
            let short = journal < 32;
            assert_eq!(
                error == RecoverError::NotAJournal,
                short,
                "{media} {journal}"
            );
            assert!(short || error == RecoverError::Nothing);
            return;
        };
        let recovered = result.unwrap();
        assert!(complete(&d.media, &recovered) == *wanted(mark));
        let intact = marks.iter().filter(|m| m.journal <= journal).count();
        let used = marks.iter().filter(|m| m.steps <= mark.steps).count();
        assert_eq!(recovered.lost_checkpoints, (intact - used) as u64);
        assert_eq!(recovered.lost_media, (media - mark.media) as u64);
    };
    for journal in 0..=d.journal.len() {
        test(d.media.len(), journal);
    }
    let ends = marks
        .iter()
        .flat_map(|m| [m.media.saturating_sub(1), m.media, m.media + 1]);
    for media in (0..d.media.len()).step_by(997).chain(ends) {
        test(media.min(d.media.len()), d.journal.len());
    }
    // Neither end has to be the shorter one.
    for (i, m) in marks.iter().enumerate() {
        test(m.media, marks[(i * 5 + 3) % marks.len()].journal);
    }
}

#[test]
fn b1_damage_is_found_and_never_used() {
    let session = Session::new();
    let steps = session.steps();
    let d = record(&steps, journal(false), 40);
    let [.., two, one, last] = d.checkpoints[..] else {
        panic!()
    };
    let file = |m: Mark| normal(&steps[..m.steps]).0;
    let (before, before_that) = (file(one), file(two));

    // The disk made the file longer but lost what was in it.
    let mut media = d.media.clone();
    media[(one.media + last.media) / 2..].fill(0);
    let recovered = recover(&d.journal, &media).unwrap();
    assert_eq!(recovered.lost_checkpoints, 1);
    assert_eq!(recovered.lost_media, (last.media - one.media) as u64);
    assert!(complete(&media, &recovered) == before);
    // More of it. Each changed bit counts.
    media[one.media - 1] ^= 1;
    assert!(complete(&media, &recover(&d.journal, &media).unwrap()) == before_that);
    media[40 + 28..].fill(0);
    assert_eq!(
        recover(&d.journal, &media).unwrap_err(),
        RecoverError::Nothing
    );

    // The journal ends in zeros or in something else.
    for tail in [&[0; 4096][..], &[255; 4096], &d.journal] {
        let journal = [&d.journal[..one.journal], tail].concat();
        let recovered = recover(&journal, &d.media).unwrap();
        assert!(complete(&d.media, &recovered) == before);
    }
    // Any changed byte hides its block and all after it.
    for at in 0..d.journal.len() {
        let mut journal = d.journal.clone();
        journal[at] ^= 1 << (at % 8);
        let result = recover(&journal, &d.media);
        match trusted(&d.checkpoints, usize::MAX, at) {
            Some(mark) => assert_eq!(result.unwrap().media, mark.media as u64),
            None => assert!(matches!(
                result.unwrap_err(),
                RecoverError::NotAJournal | RecoverError::Version(_) | RecoverError::Nothing
            )),
        }
    }
}

#[test]
fn b1_files_of_different_recordings_do_not_mix() {
    let session = Session::new();
    let steps = session.steps();
    let ours = record(&steps, journal(false), 40);
    let other = Journal {
        session: *b"session number 2",
        ..journal(false)
    };
    let theirs = record(&steps, other, 40);
    let session = |d: &Disk| {
        Recovery::new(&d.journal, d.media.len() as u64)
            .unwrap()
            .session()
    };
    assert_eq!((session(&ours), session(&theirs)), (SESSION, other.session));
    let mixed = recover(&ours.journal, &theirs.media);
    assert_eq!(mixed.unwrap_err(), RecoverError::Session);
    // A file without a session, and one that is no MP4.
    let (plain, _) = {
        let mut file = File::new();
        session_free(&mut file, &steps);
        file.finish()
    };
    for media in [plain, vec![0; ours.media.len()]] {
        let mixed = recover(&ours.journal, &media);
        assert_eq!(mixed.unwrap_err(), RecoverError::Session);
    }
    // Blocks of the other journal, also where they would continue ours.
    for m in &ours.checkpoints[..2] {
        let journal = [&ours.journal[..m.journal], &theirs.journal[m.journal..]].concat();
        let blocks = recover(&journal, &ours.media);
        assert_eq!(blocks.is_ok(), m.media > 0);
        assert!(blocks.is_err() || blocks.unwrap().media == m.media as u64);
    }
    let journal = [&ours.journal[..32], &theirs.journal[32..]].concat();
    let mixed = recover(&journal, &ours.media);
    assert_eq!(mixed.unwrap_err(), RecoverError::Nothing);

    // A later version is not guessed.
    let mut later = ours.journal.clone();
    later[8] = 2;
    assert_eq!(
        recover(&later, &ours.media).unwrap_err(),
        RecoverError::Version(2)
    );
}

fn session_free(file: &mut File, steps: &[Step]) {
    for step in steps {
        if let Step::Video(p) = step {
            file.video(p);
        }
    }
}

#[test]
fn b1_recovery_can_be_repeated_and_interrupted() {
    let session = Session::new();
    let steps = session.steps();
    let d = record(&steps, journal(true), 40);
    let Finished {
        data: index, patch, ..
    } = d.mux.finish().unwrap();
    let wanted = [&d.media[..], &index].concat();
    // The final index only got so far, or arrived as zeros. An earlier
    // recovery looks the same.
    for part in [0, 1, 8, index.len() / 2, index.len()] {
        let zeros = [&d.media[..], &vec![0; part]].concat();
        for media in [&wanted[..d.media.len() + part], &zeros] {
            let recovered = recover(&d.journal, media).unwrap();
            assert_eq!(recovered.lost_media, part as u64);
            assert_eq!(recovered.lost_checkpoints, 0);
            assert!(complete(media, &recovered) == wanted);
        }
    }

    // The finish wrote its patch too, all of it or a part, and then the end of
    // the file got lost. Everything that has been stored is still good.
    let patch = patch.unwrap();
    let at = patch.offset as usize;
    for mark in d.checkpoints.iter().filter(|m| m.media > 0) {
        for bytes in [0, 5, 16] {
            let mut media = wanted[..mark.media].to_vec();
            media[at..at + bytes].copy_from_slice(&patch.data[..bytes]);
            let recovered = recover(&d.journal, &media).unwrap();
            assert_eq!(recovered.media, mark.media as u64);
            let mut file = complete(&media, &recovered);
            file[at..at + 16].copy_from_slice(&recovered.patch.data);
            let names: Vec<_> = boxes(&file[..at]).iter().map(|b| b.0.to_vec()).collect();
            assert_eq!(names, [b"ftyp", b"uuid"]);
            let covered = u64::from_be_bytes(file[at + 8..at + 16].try_into().unwrap());
            let moov = at + covered as usize;
            assert_eq!(
                (moov, &file[moov + 4..moov + 8]),
                (mark.media, &b"moov"[..])
            );
        }
    }
    // Before it each byte counts.
    let mut media = wanted.clone();
    media[at - 1] ^= 1;
    assert_eq!(
        recover(&d.journal, &media).unwrap_err(),
        RecoverError::Session
    );

    // Misuse is an error and never a wrong file.
    let mut recovery = Recovery::new(&d.journal, d.media.len() as u64).unwrap();
    assert_eq!(recovery.check(&[]), Err(RecoverError::Length));
    let range = recovery.next_read().unwrap();
    recovery.check(&d.media[..range.end as usize]).unwrap();
    assert_eq!(recovery.finish().unwrap_err(), RecoverError::Unchecked);
}

#[test]
fn a_journal_begins_before_the_first_picture_of_a_flat_mp4() {
    for kind in [Container::FragmentedMp4, Container::Flv] {
        assert!(!kind.capabilities().journal);
        let mux = Recording::new(kind).with_journal(journal(true));
        assert_eq!(mux.err(), Some(MuxError::Container));
    }
    let video = pictures(0, 1, false);
    let mut mux = Recording::new(Container::Mp4);
    assert_eq!(mux.checkpoint(), Err(MuxError::Journal));
    mux.video(&video[0]).unwrap();
    let mux = mux.with_journal(journal(true));
    assert_eq!(mux.err(), Some(MuxError::Journal));

    // Tracks from before are in the journal.
    let sound = chord(format(48_000, 2), 0, 3000, 440.);
    let mut mux = Recording::new(Container::Mp4);
    let mut track = AudioTrack::new(sound.stream.clone());
    track.name = "声音".into();
    let id = mux.add_audio(track).unwrap();
    let mut mux = mux.with_journal(journal(false)).unwrap();
    let first = mux.checkpoint().unwrap();
    assert_eq!(first.media, 0);
    assert_eq!(
        recover(&first.journal, &[]).unwrap_err(),
        RecoverError::Nothing
    );
    let mut media = mux.video(&video[0]).unwrap().to_vec();
    // What was refused is not in the journal.
    assert!(mux.audio(TrackId(9), &sound.packets[1]).is_err());
    media.extend_from_slice(&mux.audio(id, &sound.packets[1]).unwrap().into_bytes());
    assert!(mux.audio(id, &sound.packets[3]).is_err());
    let second = mux.checkpoint().unwrap();
    assert!(mux.checkpoint().unwrap().journal.is_empty());
    let recovered = recover(&[first.journal, second.journal].concat(), &media).unwrap();
    assert_eq!(recovered.tracks, mux.tracks());
    assert_eq!(recovered.tracks[0].name, "声音");
}

const VARIABLE: &str = "WMEDIA_TEST_RECORDING";

/// Runs in a process of its own, which the test below kills.
#[test]
#[ignore = "only started by the test below"]
fn records_until_it_is_killed() {
    let Some(base) = std::env::var_os(VARIABLE) else {
        return;
    };
    let base = PathBuf::from(base);
    let session = Session::new();
    let mut media = fs::File::create(base.with_extension("partial")).unwrap();
    let mut log = fs::File::create(base.with_extension("journal")).unwrap();
    let mut mux = Recording::new(Container::Mp4)
        .with_journal(journal(false))
        .unwrap();
    let master = &session.sounds[0];
    let mut track = AudioTrack::new(master.stream.clone());
    track.first_valid_sample = Some(0);
    let id = mux.add_audio(track).unwrap();
    // The same 90 pictures again and again, for hours if nobody kills it.
    let mut heard = 0;
    for round in 0..100_000 {
        for picture in &session.video {
            let mut p = picture.clone();
            let shift = |t: Option<i64>| t.map(|t| t + round * 90);
            (p.timing.pts, p.timing.dts) = (shift(p.timing.pts), shift(p.timing.dts));
            media.write_all(&mux.video(&p).unwrap()).unwrap();
            while (heard as f64 - 1.) * 1024. / 48_000. <= seconds(&p) {
                let mut s = master.packets[heard % 90].clone();
                s.timing.pts = Some((heard as i64 - 1) * 1024);
                s.timing.dts = None;
                heard += 1;
                let written = mux.audio(id, &s).unwrap().into_bytes();
                media.write_all(&written).unwrap();
            }
        }
        let point = mux.checkpoint().unwrap();
        media.sync_data().unwrap();
        log.write_all(&point.journal).unwrap();
        log.sync_data().unwrap();
        println!("checkpoint {}", point.media);
    }
}

#[test]
#[ignore = "requires ffprobe and ffmpeg"]
fn a_killed_process_leaves_a_file_that_plays() {
    use std::io::{BufRead, BufReader};
    let base = std::env::temp_dir().join(format!("wmedia_{}_killed", std::process::id()));
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "recovery::records_until_it_is_killed"])
        .args(["--ignored", "--nocapture"])
        .env(VARIABLE, &base)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let stored = lines
        .filter_map(|l| l.unwrap().strip_prefix("checkpoint ")?.parse::<u64>().ok())
        .nth(9)
        .unwrap();
    child.kill().unwrap();
    child.wait().unwrap();

    let (media, log) = (
        base.with_extension("partial"),
        base.with_extension("journal"),
    );
    let (bytes, journal) = (fs::read(&media).unwrap(), fs::read(&log).unwrap());
    fs::remove_file(media).unwrap();
    fs::remove_file(log).unwrap();
    let recovered = recover(&journal, &bytes).unwrap();
    // All that the process had confirmed is there.
    assert!(recovered.media >= stored);
    let file = Temp::new("killed", &complete(&bytes, &recovered));
    let count = file.probe(&["-count_packets", "-show_entries", "stream=nb_read_packets"]);
    let count: Vec<usize> = count
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect();
    assert!(count[0] >= 900 && count[0].is_multiple_of(90), "{count:?}");
    let Content::Sound { valid, packets, .. } = &recovered.tracks[0].content else {
        panic!()
    };
    assert_eq!(count[1] as u64, *packets);
    // It decodes to the end without an error.
    let heard = file.decode(0);
    assert!(heard.len() as i64 >= valid.end);
    file.run("ffmpeg", &["-xerror", "-i"], &["-f", "null", "-"]);
}
