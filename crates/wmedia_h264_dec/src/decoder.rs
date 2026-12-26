//! Decoding of pictures on the processor.
use crate::{
    Error,
    job::{Data, Job, Position, Runner},
    picture::{Layout, Picture, Pool},
    slice::{Scales, Slice},
};
use std::{sync::Arc, time::Duration};
use wmedia_core::decode::{Backend as _, Outcome};
use wmedia_dsp::h264::{BlockFns, DspFns};
use wmedia_h264::{
    Pps, Sps,
    decode::{self, Backend},
};

pub(crate) struct Software {
    kernels: &'static BlockFns,
    filters: &'static DspFns,
    pub runner: Runner,
    scales: Vec<(Arc<Pps>, Arc<Scales>)>,
    pool: Arc<Pool>,
    // Slices of the current picture.
    slices: Vec<Slice>,
    data: Vec<Data>,
    // Pictures that they refer to, with their IDs.
    references: Vec<(u32, Arc<Picture>)>,
    // Replacement for whatever is lost next.
    last: Option<Arc<Picture>>,
}

impl Software {
    pub fn new(runner: Runner) -> Self {
        Self {
            kernels: BlockFns::detect(),
            filters: DspFns::detect(),
            runner,
            scales: Vec::new(),
            pool: Arc::default(),
            slices: Vec::new(),
            data: Vec::new(),
            references: Vec::new(),
            last: None,
        }
    }

    fn scales(&mut self, sps: &Sps, pps: &Arc<Pps>) -> Arc<Scales> {
        if let Some((_, scales)) = self.scales.iter().find(|(p, _)| Arc::ptr_eq(p, pps)) {
            return scales.clone();
        }
        // Sets that changed leave their old values behind.
        if self.scales.len() >= 8 {
            self.scales.clear();
        }
        let scales = Arc::new(Scales::new(sps, pps));
        self.scales.push((pps.clone(), scales.clone()));
        scales
    }
}

fn layout(sps: &Sps) -> Layout {
    Layout {
        width: sps.width_mbs as usize,
        height: sps.height_mbs() as usize,
    }
}

impl Backend for Software {
    fn fits(&self, sps: &Sps) -> bool {
        layout(sps) == self.pool.layout()
    }

    fn configure(&mut self, sps: &Sps) -> Result<(), Error> {
        self.reset();
        self.pool = Pool::new(layout(sps));
        Ok(())
    }

    fn slice(&mut self, slice: decode::Slice<'_, Arc<Picture>>) -> Result<bool, Error> {
        let scales = self.scales(slice.sps, slice.pps);
        let data = Data {
            bytes: slice.data.to_vec().into(),
            header: slice.header_bits,
        };
        let Some(slice) = Slice::new(slice, scales, &mut self.references) else {
            return Ok(false);
        };
        self.slices.push(slice);
        self.data.push(data);
        Ok(true)
    }
}

impl wmedia_core::decode::Backend for Software {
    type Picture = Arc<Picture>;
    type Error = Error;

    fn submit(&mut self) -> Result<Arc<Picture>, Error> {
        let (planes, motion) = self.pool.take();
        let (numbers, references) = std::mem::take(&mut self.references).into_iter().unzip();
        let picture = Picture::new(&self.pool, &planes, &motion, numbers);
        let last = self.last.replace(picture.clone());
        self.runner.run(Box::new(Job {
            planes,
            motion,
            picture: picture.clone(),
            layout: self.pool.layout(),
            slices: std::mem::take(&mut self.slices),
            data: std::mem::take(&mut self.data),
            references,
            last,
            syntax: self.pool.syntax(),
            kernels: self.kernels,
            filters: self.filters,
            runner: self.runner.clone(),
            progress: Position::default(),
        }));
        Ok(picture)
    }

    // Jobs that still run keep what they need.
    fn reset(&mut self) {
        self.slices.clear();
        self.data.clear();
        self.references.clear();
        self.last = None;
    }

    fn is_complete(&self, picture: &Arc<Picture>) -> bool {
        picture.is_complete()
    }

    fn wait(&self, picture: &Arc<Picture>, limit: Duration) -> bool {
        self.runner.wait(picture, limit)
    }

    fn outcome(&self, picture: &Arc<Picture>) -> Outcome {
        let outcome = picture.outcome().unwrap_or_default();
        let used = picture.numbers.iter().zip(outcome.used);
        Outcome {
            lost: outcome.lost,
            missing: outcome.missing,
            unknown: false,
            used: used.filter(|(_, used)| *used).map(|(id, _)| *id).collect(),
        }
    }
}
