//! Decoding of one picture, row by row. A job that needs rows of another
//! picture first is kept there, so that it never blocks a thread.
use crate::{
    cabac,
    cavlc::{self, Cavlc},
    deblock::deblock_row,
    growing::Writer,
    macroblock::{Cursor, Kind, Split, Syntax, decode_row},
    picture::{Layout, MotionWriter, Need, Outcome, Picture},
    reconstruct::{Target, conceal_row, reconstruct_row},
    slice::{NO_SLOT, Slice},
};
#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
use std::time::Instant;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    time::Duration,
};
use wmedia_core::{Bytes, Listener};
use wmedia_dsp::h264::{BlockFns, DspFns};
use wmedia_h264::{SliceKind, bits::BitReader};

/// Where jobs run. Without a pool they run on the thread that adds them.
#[derive(Clone, Default)]
pub(crate) struct Runner {
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub pool: Option<Arc<rayon_core::ThreadPool>>,
    pub listener: Arc<Listener>,
}

impl Runner {
    pub fn run(&self, job: Box<Job>) {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if let Some(pool) = &self.pool {
            pool.spawn_fifo(move || job.drive());
            return;
        }
        job.drive();
    }

    /// Wait for a picture, but not longer than the limit. A thread of the
    /// pool helps with the work.
    pub fn wait(&self, picture: &Picture, limit: Duration) -> bool {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if let Some(pool) = &self.pool
            && pool.current_thread_index().is_some()
        {
            let start = Instant::now();
            while !picture.is_complete() {
                if start.elapsed() >= limit {
                    return false;
                }
                rayon_core::yield_now();
            }
            return true;
        }
        picture.wait(limit)
    }

    /// Tell the application that a picture is complete. Without a pool it is
    /// in a call of the decoder and sees that itself.
    fn notify(&self) {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if self.pool.is_some() {
            self.listener.wake();
        }
    }
}

/// Entropy coded data of a slice.
pub(crate) struct Data {
    pub bytes: Bytes,
    /// Length of the slice header in bits.
    pub header: usize,
}

enum State {
    Cabac(Box<cabac::State>),
    Cavlc(cavlc::State),
}

/// Slice between two rows.
struct Active {
    index: usize,
    cursor: Cursor,
    state: State,
}

struct Blocked(Arc<Picture>, Need);

pub(crate) struct Job {
    // The writers go first, so that the memory is free with the picture.
    pub planes: [Writer<u8>; 3],
    pub motion: MotionWriter,
    pub picture: Arc<Picture>,
    pub layout: Layout,
    pub slices: Vec<Slice>,
    pub data: Vec<Data>,
    /// Pictures that the slices refer to, by slot.
    pub references: Vec<Arc<Picture>>,
    /// Replacement for lost macroblocks.
    pub last: Option<Arc<Picture>>,
    pub syntax: Syntax,
    pub kernels: &'static BlockFns,
    pub filters: &'static DspFns,
    pub runner: Runner,
    pub progress: Position,
}

/// How far a job is.
#[derive(Default)]
pub(crate) struct Position {
    active: Option<Active>,
    next_slice: usize,
    // Macroblock behind the last one that was decoded.
    end: usize,
    row: usize,
    // The syntax of the row is complete.
    parsed: bool,
    outcome: Outcome,
}

impl Job {
    /// Run until the picture is complete or has to wait for another one.
    fn drive(mut self: Box<Self>) {
        loop {
            let result = catch_unwind(AssertUnwindSafe(|| self.advance()));
            match result {
                Ok(Ok(())) => return self.finish(),
                Ok(Err(Blocked(picture, need))) => match picture.suspend(need, self) {
                    Some(job) => self = job,
                    None => return,
                },
                // Others may wait for this picture whatever happened.
                Err(_) => {
                    self.progress.outcome.lost = true;
                    return self.finish();
                }
            }
        }
    }

    fn finish(mut self: Box<Self>) {
        self.planes.iter_mut().for_each(Writer::publish_all);
        self.motion.publish(usize::MAX);
        let outcome = std::mem::take(&mut self.progress.outcome);
        let syntax = std::mem::take(&mut self.syntax);
        self.picture.finish(outcome, syntax);
        self.wake();
        self.runner.notify();
    }

    fn wake(&self) {
        for job in self.picture.resume() {
            self.runner.run(job);
        }
    }

    fn advance(&mut self) -> Result<(), Blocked> {
        let height = self.layout.height;
        self.progress
            .outcome
            .used
            .resize(self.references.len(), false);
        while self.progress.row < height {
            let row = self.progress.row;
            if !self.progress.parsed {
                self.parse_row(row)?;
                self.progress.parsed = true;
            }
            self.check_references(row)?;
            self.finish_row(row);
            self.syntax.next_row();
            self.progress.row += 1;
            self.progress.parsed = false;
        }
        Ok(())
    }

    fn parse_row(&mut self, row: usize) -> Result<(), Blocked> {
        let end = (row + 1) * self.layout.width;
        let position = &mut self.progress;
        loop {
            let active = match &mut position.active {
                Some(active) => active,
                None => {
                    let index = position.next_slice;
                    let Some(slice) = self.slices.get(index).filter(|s| s.first_mb < end) else {
                        self.syntax.lost_until(self.layout.width);
                        return Ok(());
                    };
                    position.next_slice += 1;
                    if slice.first_mb < position.end {
                        // One of the two overlapping slices is damaged.
                        position.outcome.lost = true;
                        continue;
                    }
                    self.syntax
                        .lost_until(slice.first_mb - row * self.layout.width);
                    let data = &self.data[index];
                    let state = if slice.cabac {
                        let first = data.header.div_ceil(8).min(data.bytes.len());
                        let init = (slice.kind != SliceKind::I).then_some(slice.cabac_init);
                        State::Cabac(cabac::State::new(&data.bytes[first..], init, slice.qp))
                    } else {
                        State::Cavlc(cavlc::State::new(data.header))
                    };
                    position.active.insert(Active {
                        index,
                        cursor: Cursor::new(slice, index as u16 + 1),
                        state,
                    })
                }
            };
            let slice = &self.slices[active.index];
            // Direct prediction reads the motion of the next picture.
            if let Some(next) = slice.lists[1].first()
                && !next.picture.has(Need::Motion(end))
            {
                return Err(Blocked(next.picture.clone(), Need::Motion(end)));
            }
            let data = &self.data[active.index];
            let motion = &mut self.motion.rest();
            let (cursor, syntax) = (&mut active.cursor, &mut self.syntax);
            let ended = match &mut active.state {
                State::Cabac(state) => {
                    let first = data.header.div_ceil(8).min(data.bytes.len());
                    state.read(&data.bytes[first..], |entropy| {
                        decode_row(slice, entropy, cursor, syntax, motion)
                    })
                }
                State::Cavlc(state) => match Cavlc::resume(BitReader::new(&data.bytes), state) {
                    Ok(mut entropy) => {
                        let ended = decode_row(slice, &mut entropy, cursor, syntax, motion);
                        *state = entropy.suspend();
                        ended
                    }
                    Err(error) => Err(error),
                },
            };
            position.end = active.cursor.mb;
            // An error ends the slice, and the rest stays lost.
            if !matches!(ended, Ok(false)) {
                position.active = None;
            }
            if position.end >= end {
                return Ok(());
            }
        }
    }

    // Whether all samples that a row is predicted from are done.
    fn check_references(&mut self, row: usize) -> Result<(), Blocked> {
        let Layout { width, height } = self.layout;
        let mbs = &self.syntax.mbs;
        if let Some(last) = &self.last
            && self.syntax.lost
        {
            let need = Need::Lines(16 * (row + 1));
            if !last.has(need) {
                return Err(Blocked(last.clone(), need));
            }
        }
        let bottom = 16 * height;
        let complete = |p: &Arc<Picture>| p.has(Need::Lines(bottom));
        if self.references.iter().all(complete) {
            return Ok(());
        }
        // Lines above the end of the lowest window in each picture. The
        // interpolation reaches three samples further than the block.
        let mut lines = [0i32; 256];
        let motion = self.motion.rest();
        for (x, mb) in mbs.iter().enumerate() {
            if mb.kind != Kind::Inter {
                continue;
            }
            let at = row * width + x - motion.first;
            if mb.split == Split::Whole {
                for list in 0..2 {
                    let slot = motion.slots[at][list][0];
                    if slot != NO_SLOT {
                        let [_, y] = motion.vectors[list][at][0];
                        let end = 16 * (row + 1) as i32 + (i32::from(y) >> 2) + 3;
                        let lowest = &mut lines[usize::from(slot)];
                        *lowest = (*lowest).max(end).max(1);
                    }
                }
                continue;
            }
            for list in 0..2 {
                for (quarter, &slot) in motion.slots[at][list].iter().enumerate() {
                    if slot == NO_SLOT {
                        continue;
                    }
                    let blocks: &[usize] = match (mb.split, mb.quarters[quarter]) {
                        // The vector of the lowest block is that of all.
                        (Split::Quarters, Split::Whole) => &[4],
                        (Split::Quarters, _) => &[0, 1, 4, 5],
                        _ => &[4],
                    };
                    for &block in blocks {
                        let block = quarter % 2 * 2 + quarter / 2 * 8 + block;
                        let [_, y] = motion.vectors[list][at][block];
                        let end = 4 * (block as i32 / 4 + 1) + (i32::from(y) >> 2) + 3;
                        let lowest = &mut lines[usize::from(slot)];
                        *lowest = (*lowest).max(16 * row as i32 + end).max(1);
                    }
                }
            }
        }
        for (picture, lines) in self.references.iter().zip(lines) {
            let need = Need::Lines((lines as usize).min(bottom));
            if !picture.has(need) {
                return Err(Blocked(picture.clone(), need));
            }
        }
        Ok(())
    }

    fn finish_row(&mut self, row: usize) {
        let height = self.layout.height;
        let mut motion = self.motion.rest();
        let [y, cb, cr] = &mut self.planes;
        let (planes, first) = {
            let [(a, y), (b, cb), (c, cr)] = [y.rest(), cb.rest(), cr.rest()];
            ([y, cb, cr], [a, b, c])
        };
        // check_references has acquired every line needed by this row.
        // Snapshot the published prefixes once per picture, not for every
        // partition and component that predicts from it.
        let sources: Vec<_> = self
            .references
            .iter()
            .map(|p| [0, 1, 2].map(|i| p.plane(i)))
            .collect();
        let mut target = Target {
            sources: &sources,
            planes,
            first,
            layout: self.layout,
            kernels: self.kernels,
            outcome: &mut self.progress.outcome,
            second: [0; 256],
        };
        if self.syntax.lost {
            conceal_row(
                &mut target,
                &self.syntax,
                &mut motion,
                self.last.as_deref(),
                row,
            );
        }
        reconstruct_row(&mut target, &self.syntax, &self.slices, &motion, row);
        // The next row's intra predictors need only this unfiltered
        // scanline. Save it and filter now, while the pixels are hot.
        let ready = row + 1;
        if ready < height {
            for (i, line) in self.syntax.last_line.iter_mut().enumerate() {
                let stride = self.layout.stride(i);
                let lines = if i == 0 { 16 } else { 8 };
                let start = (ready * lines - 1) * stride - first[i];
                let width = self.layout.width * lines;
                line.resize(width, 0);
                line.copy_from_slice(&target.planes[i][start..][..width]);
            }
        }
        deblock_row(
            self.filters,
            &mut target,
            &motion,
            &self.syntax,
            &self.slices,
            row,
        );
        if ready == height {
            return;
        }
        // The next filter still reads four lines of luma and two of chroma.
        for (i, plane) in self.planes.iter_mut().enumerate() {
            let lines = if i == 0 {
                16 * ready - 4
            } else {
                8 * ready - 2
            };
            plane.publish(lines * self.layout.stride(i));
        }
        // Prediction and filters look at the motion of the row above.
        self.motion
            .publish(ready.saturating_sub(1) * self.layout.width);
        self.wake();
    }
}
