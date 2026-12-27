//! What an application writes into the start of a finished file.
use super::*;
use wmedia_format::Patch;
use wmedia_format::demux::{Event, Mp4Demuxer};

fn apply(file: &mut [u8], patch: &Patch) {
    file[patch.offset as usize..][..patch.data.len()].copy_from_slice(&patch.data);
}

/// Three seconds with B pictures and two sound tracks, and the end.
fn record(kind: Container) -> (Vec<u8>, Finished) {
    let video = pictures(100, 180, true);
    let start = video[0].timing.dts.unwrap() * 800;
    let mut file = File {
        mux: Recording::new(kind),
        data: Vec::new(),
    };
    let sounds = [220., 330.].map(|pitch| chord(format(48_000, 2), start, 144_000, pitch));
    let ids = [0, 1].map(|i| file.add(&sounds[i], ["a", "b"][i], i == 0, None));
    let mut next = 0;
    for p in &video {
        file.video(p);
        while next < 140 && start_of(&sounds[0].packets[next]) as f64 / 48_000. <= seconds(p) {
            for (id, s) in ids.iter().zip(&sounds) {
                file.audio(*id, &s.packets[next]);
            }
            next += 1;
        }
    }
    file.finish()
}

fn read(file: &[u8]) -> Vec<Event> {
    let mut events = Vec::new();
    Mp4Demuxer::read(&Bytes::copy_from_slice(file), |e| events.push(e)).unwrap();
    events
}

#[test]
fn a_flat_file_becomes_one_box_of_media() {
    let (plain, end) = record(Container::Mp4);
    let patch = end.patch.unwrap();
    let mut file = plain.clone();
    apply(&mut file, &patch);
    // The start of the file and its index stay where they are.
    let media = plain.len() - end.data.len();
    assert_eq!(
        file[..patch.offset as usize],
        plain[..patch.offset as usize]
    );
    let after = patch.offset as usize + 16;
    assert_eq!((patch.data.len(), &file[after..]), (16, &plain[after..]));
    let at = patch.offset as usize;
    assert_eq!((word(&file, at), &file[at + 4..at + 8]), (1, &b"mdat"[..]));
    assert_eq!(long(&file, at + 8), (media - at) as u64);
    let old: Vec<_> = boxes(&plain).iter().map(|b| b.0.to_vec()).collect();
    assert_eq!(old[..2], [b"ftyp", b"free"]);
    assert!(old.len() > 400);
    let (a, b) = (read(&plain), read(&file));
    assert!(a.len() > 400);
    assert_eq!(format!("{a:?}"), format!("{b:?}"));
}

#[test]
fn a_fragmented_file_gets_an_index_and_a_duration() {
    let (plain, end) = record(Container::FragmentedMp4);
    let mut file = plain.clone();
    apply(&mut file, end.patch.as_ref().unwrap());
    let moov = find(&file, &[b"moov"]).unwrap();
    let names: Vec<_> = boxes(find(moov, &[b"mvex"]).unwrap())
        .iter()
        .map(|b| b.0.to_vec())
        .collect();
    assert_eq!(names, [b"mehd", b"trex", b"trex", b"trex"]);

    // Places and times of all fragments, independent of the writer.
    let mut fragments = Vec::new();
    let (mut at, mut last) = (0, 0.);
    for (name, body) in boxes(&file) {
        if name == b"moof" {
            let get = |name| find(body, &[b"traf", name]).unwrap();
            let (trun, id) = (get(b"trun"), word(get(b"tfhd"), 4));
            let delay = if trun[2] & 8 != 0 { word(trun, 24) } else { 0 };
            let time = long(get(b"tfdt"), 4) + u64::from(delay);
            let scale = if id == 1 { 60. } else { 48_000. };
            last = f64::max(last, (time + u64::from(word(trun, 12))) as f64 / scale);
            fragments.push((id, time, at, word(trun, 20) == 0x02000000));
        }
        at += body.len() as u64 + 8;
    }
    let mehd = find(moov, &[b"mvex", b"mehd"]).unwrap();
    assert!((long(mehd, 4) as f64 / 1e6 - last).abs() < 1e-6, "{last}");

    let mfra = find(&end.data, &[b"mfra"]).unwrap();
    let tables = boxes(mfra);
    assert_eq!(tables.len(), 4);
    assert_eq!(tables[3].0, b"mfro");
    assert_eq!(word(tables[3].1, 4) as usize, end.data.len());
    for (i, (name, t)) in tables[..3].iter().enumerate() {
        let id = i as u32 + 1;
        assert_eq!((*name, word(t, 4), word(t, 8)), (&b"tfra"[..], id, 0));
        let count = word(t, 12) as usize;
        assert_eq!(t.len(), 16 + 19 * count);
        let own: Vec<_> = fragments.iter().filter(|f| f.0 == id && f.3).collect();
        // Every keyframe, and the sound about once a second.
        assert_eq!(count, if id == 1 { own.len() } else { 3 });
        let mut before = None;
        for row in t[16..].as_chunks::<19>().0 {
            let (time, place) = (long(row, 0), long(row, 8));
            assert_eq!(row[16..], [1; 3]);
            assert!(own.iter().any(|f| (f.1, f.2) == (time, place)));
            if let Some(before) = before.replace(time)
                && id != 1
            {
                assert!((48_000..49_024).contains(&(time - before)));
            }
        }
    }
    assert_eq!(format!("{:?}", read(&plain)), format!("{:?}", read(&file)));
}

#[test]
fn flv_has_nothing_to_patch() {
    let mut file = File {
        mux: Recording::new(Container::Flv),
        data: Vec::new(),
    };
    file.video(&pictures(0, 1, false)[0]);
    let (_, end) = file.finish();
    assert_eq!((end.data.len(), end.patch), (0, None));
}

#[test]
#[ignore = "requires ffprobe and ffmpeg"]
fn a_patch_changes_nothing_that_plays() {
    for kind in [Container::Mp4, Container::FragmentedMp4] {
        let (plain, end) = record(kind);
        let mut patched = plain.clone();
        apply(&mut patched, end.patch.as_ref().unwrap());
        let files = [("plain", plain), ("patched", patched)]
            .map(|(name, data)| Temp::new(&format!("{kind:?}_{name}"), &data));
        let results = files.each_ref().map(|f| {
            let packets = f.probe(&[
                "-show_entries",
                "packet=stream_index,pts,dts,size,pos,flags",
            ]);
            let all = ["-map", "0", "-f", "framemd5", "-"];
            (packets, f.run("ffmpeg", &["-xerror", "-i"], &all))
        });
        assert!(results[0].0.lines().count() > 400);
        assert!(results[0] == results[1]);
        let long: f64 = files[1]
            .probe(&["-show_entries", "format=duration"])
            .trim()
            .parse()
            .unwrap();
        assert!((3.0..3.1).contains(&long), "{long}");
        // FFmpeg finds the keyframe before. The picture changes at 100 / 60.
        let two = files[1].probe(&[
            "-select_streams",
            "v",
            "-read_intervals",
            "2.5%+#1",
            "-show_entries",
            "packet=dts_time,flags",
        ]);
        assert!(two.starts_with("1.666667,K"), "{two}");
    }
}
