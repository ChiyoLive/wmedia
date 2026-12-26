#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod config;
pub use config::{H264Config, Profile, Tools};
mod dpb;
pub use dpb::PReferences;
use dpb::{PictureId, References};
mod error;
pub use error::Error;
use error::invalid;
mod headers;
use headers::Slice;
mod lookahead;
pub use lookahead::{EncodingMode, InputAnalyzer, PreparedFrame};
mod picture;
mod preset;
#[cfg(feature = "residual-stats")]
pub use picture::PictureStats;
mod quant;
mod rate;
mod slices;
pub mod tuning;
pub use rate::RateControl;
pub use tuning::SearchTuning;
pub use wmedia_core::Threads;

use picture::{Picture, Trial};
use std::sync::{Arc, OnceLock};
use wmedia_core::{
    Encoder, Frame, Output, Packet, PacketFlags, PacketTiming, Plane, Rounding, Session,
    StreamDesc, SubmitError, TimeBase, Video, Yuv420p,
};
pub use wmedia_h264::Vbv;
use wmedia_h264::{H264, ParameterSets};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entropy {
    #[default]
    Cavlc,
    // P slices use cabac_init_idc zero.
    Cabac,
}

// The part of the settings that the block loops read.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CodingTools {
    pub entropy: Entropy,
    pub subpixel: bool,
    pub mode_decision: bool,
    pub variance_aq: bool,
}

/// Progressive H.264 encoder with the settings of a [H264Config].
pub struct H264Encoder {
    config: H264Config,
    stream: Arc<StreamDesc<Video>>,
    // The description of `stream` in the form that slice headers need.
    sets: Arc<ParameterSets>,
    tools: CodingTools,
    rdo: Option<EncodingMode>,
    angular: bool,
    bands: Vec<slices::Band>,
    executor: slices::Executor,
    joined: OnceLock<[Vec<u8>; 3]>,
    tuning: SearchTuning,
    feedback: tuning::Feedback,
    rate: rate::Controller,
    filter: bool,
    period: TimeBase,
    dpb: dpb::Dpb,
    p_references: PReferences,
    reordered: bool,
    pyramid: bool,
    // Part of the published PPS. The lookahead queue is temporarily
    // detached while a packet is being encoded.
    weighted_p: bool,
    parallel_lookahead: bool,
    parallel_b: bool,
    prepared_b: Option<(u32, u8)>,
    allow_b_refinement: bool,
    allow_scroll: bool,
    recording_costs: bool,
    gop_plan: lookahead::GopPlan,
    live_preset: bool,
    b_exhausted: bool,
    interval: u32,
    position: u32,
    next_reference: u8,
    force: bool,
    last_qp: Option<u8>,
    #[cfg(feature = "residual-stats")]
    stats: PictureStats,
    id: u16,
    lookahead: Option<Box<lookahead::Lookahead>>,
    pan: Option<Box<lookahead::Pan>>,
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    frame_depth: u8,
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    frames: Option<Box<slices::frames::Pipeline>>,
    ready: Option<Packet<Video>>,
    finished: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Branch {
    Flat,
    Middle,
    Left,
    Right,
}

// The coding order can differ from the display order. Attach activity to
// its source pixels and take the timestamp from the next decode slot.
struct Source<'a> {
    frame: &'a Frame<Yuv420p>,
    activity: &'a [picture::Activity],
    quiet: bool,
    dts: Option<i64>,
}

enum Dispatch {
    Packet(Packet<Video>),
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    Scheduled {
        idr: bool,
    },
}

impl Dispatch {
    fn packet(self) -> Result<Packet<Video>, Error> {
        match self {
            Self::Packet(packet) => Ok(packet),
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            Self::Scheduled { .. } => Err(Error::Internal),
        }
    }
}

// A B picture has two prediction distances. Only anchors can
// consume an AQ map or use a scene-level stationary hint.
enum Analysis<'a> {
    Anchor {
        following_b: Option<&'a Frame<Yuv420p>>,
        target: Option<&'a lookahead::Adjusted>,
        search: tuning::MotionTuning,
        repeated: &'a [bool],
        temporal: Option<&'a [i8]>,
        path: Option<&'a lookahead::MotionPath<'a>>,
        stationary: bool,
        feedback_delta: u8,
    },
    Bidirectional(Branch, Option<&'a [i8]>, Option<Sibling<'a>>),
}

#[derive(Clone, Copy)]
struct Sibling<'a> {
    frame: &'a Frame<Yuv420p>,
    activity: &'a [picture::Activity],
    quiet: bool,
    temporal: Option<&'a [i8]>,
    display: u32,
    offset: i8,
    branch: Branch,
}

impl H264Encoder {
    /// Open an encoder. `interval` is the duration of one picture in seconds
    /// and `time_base` the unit of packet timestamps.
    pub fn new(
        config: H264Config,
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
    ) -> Result<Self, Error> {
        let resolved = config.resolve(size, interval, time_base)?;
        let mut rate = rate::Controller::new(config.rate, interval)?;
        rate.set_peak(config.max_bitrate)?;
        let search = config.search;
        rate.abr = search.abr;
        rate.reserve_idr(search.vbv_skip.is_some_and(|v| v.reserve_idr));
        let tools = config.coding_tools();
        // Save the caller's policy before picture offsets and motion feedback.
        // Never expand a custom search or a time-budgeted one.
        let live = config.mode == EncodingMode::Live
            && config.tools.rdo
            && rate.is_abr()
            && config.search_budget.is_none();
        let preset = live.then(|| SearchTuning::preset(EncodingMode::Live));
        let allow_b_refinement = preset
            .is_some_and(|p| search.motion == p.motion && search.b_prediction == p.b_prediction);
        // Adaptive slices choose their own rows at each IDR.
        let leading =
            search.leading_rows && !search.balance_slices && tools.entropy == Entropy::Cavlc;
        let slices = config.slices.try_into().map_err(|_| Error::Internal)?;
        let bands = slices::Band::split_rows(size, slices, config.high(), leading)?;
        let lookahead = (config.mode != EncodingMode::ZeroLatency).then(|| {
            Box::new(lookahead::Lookahead::new(
                config.mode,
                config.b_frames,
                config.tools.temporal_aq.then_some(rate.crf()),
            ))
        });
        Ok(Self {
            tools,
            rdo: config.tools.rdo.then_some(config.mode),
            angular: config.tools.directional_intra,
            tuning: search,
            feedback: tuning::Feedback::new(config.search_budget),
            rate,
            stream: StreamDesc::for_codec::<H264>(&resolved.sets, time_base),
            sets: Arc::new(resolved.sets),
            bands,
            executor: slices::Executor::new(&config.threads),
            joined: OnceLock::new(),
            filter: config.tools.deblocking,
            period: interval,
            dpb: Default::default(),
            p_references: config.p_references,
            reordered: config.b_frames > 0,
            pyramid: config.b_pyramid,
            weighted_p: resolved.weighted_p,
            parallel_lookahead: config.parallel_lookahead,
            parallel_b: config.parallel_b_frames,
            prepared_b: None,
            allow_b_refinement,
            allow_scroll: config.mode == EncodingMode::ZeroLatency
                && config.high()
                && config.tools.rdo
                && config.search_budget.is_none()
                && search.motion == SearchTuning::preset(EncodingMode::ZeroLatency).motion,
            recording_costs: config.mode == EncodingMode::Recording
                && config.b_frames == 3
                && config.b_pyramid
                && config.tools.temporal_aq
                && config.tools.rdo
                && config.p_references != PReferences::One
                && config.search_budget.is_none()
                && rate.is_crf()
                && search == SearchTuning::preset(EncodingMode::Recording),
            gop_plan: lookahead::GopPlan::default(),
            live_preset: preset == Some(search),
            b_exhausted: false,
            interval: resolved.keyframe_interval,
            position: 0,
            next_reference: 1,
            force: false,
            last_qp: None,
            #[cfg(feature = "residual-stats")]
            stats: PictureStats::default(),
            id: 0,
            lookahead,
            pan: (config.mode == EncodingMode::ZeroLatency && config.high()).then(Box::default),
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            frame_depth: resolved.pictures,
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            frames: None,
            ready: None,
            finished: false,
            config,
        })
    }

    /// Settings in use, including the last accepted bitrate.
    pub fn config(&self) -> &H264Config {
        &self.config
    }

    /// Change settings. Before the first picture and after a reset, every
    /// setting can change, and the stream description follows. In between,
    /// only the bitrate and the thread pool can, and a pool that schedules
    /// several pictures at once stays in use until the reset. An error
    /// leaves the old settings in place.
    pub fn reconfigure(&mut self, config: H264Config) -> Result<(), Error> {
        if !self.finished && self.last_qp.is_none() && self.in_flight() == 0 {
            let mut next = Self::new(
                config,
                self.stream.media,
                self.period,
                self.stream.time_base,
            )?;
            if next.stream == self.stream {
                next.stream = self.stream.clone();
            }
            *self = next;
            return Ok(());
        }
        if let Some(setting) = self.config.frozen_difference(&config) {
            return Err(invalid(
                setting,
                "can only change before the first picture or after a reset",
            ));
        }
        if config.rate != self.config.rate
            && let Some(vbv) = config.rate.vbv()
        {
            self.set_bitrate(vbv.bitrate)?;
        }
        self.executor = slices::Executor::new(&config.threads);
        self.config.threads = config.threads;
        Ok(())
    }

    fn submitted(&self) -> usize {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        {
            self.frames.as_ref().map_or(0, |p| p.len())
        }
        #[cfg(not(all(feature = "rayon", not(target_arch = "wasm32"))))]
        {
            0
        }
    }

    fn pipelined(&self) -> bool {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        {
            self.frames.is_some()
        }
        #[cfg(not(all(feature = "rayon", not(target_arch = "wasm32"))))]
        {
            false
        }
    }

    /// Code the next accepted picture as an IDR picture. A rejected one
    /// leaves the request in place.
    pub fn request_idr(&mut self) {
        self.force = true;
    }

    /// Change the target bitrate from the next accepted picture on. The VBV
    /// size, its fullness and the maximum bitrate stay. A target above the
    /// maximum or above the level of the stream is an error and leaves an
    /// earlier request in place.
    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error> {
        if self
            .sets
            .sps()
            .max_bitrate()
            .is_none_or(|most| bitrate > most)
        {
            return Err(invalid("bitrate", "above the level of the stream"));
        }
        if let Some(queue) = &mut self.lookahead {
            let mut check = self.rate;
            check.set_bitrate(bitrate)?;
            queue.next_rate = Some(bitrate);
        } else {
            self.rate.set_bitrate(bitrate)?;
        }
        self.config.rate = self.config.rate.with_bitrate(bitrate);
        Ok(())
    }

    /// Slice quantizer of the most recently committed frame.
    pub fn last_qp(&self) -> Option<u8> {
        self.last_qp
    }

    /// Diagnostics for the last committed output, or none before encoding or after reset.
    #[cfg(feature = "residual-stats")]
    pub fn picture_stats(&self) -> Option<PictureStats> {
        self.last_qp.map(|_| self.stats)
    }

    /// Committed CABAC residual costs in 1/256 bits on the last output.
    /// The entries are intra luma, inter 4×4 luma, inter 8×8 luma and chroma.
    /// Excludes block patterns, QP deltas, PCM, termination and NAL escaping.
    /// Returns None before output, after reset and for CAVLC.
    #[cfg(feature = "residual-stats")]
    pub fn residual_bits_q8(&self) -> Option<[u64; 4]> {
        let stats = self.picture_stats()?;
        (self.tools.entropy == Entropy::Cabac).then_some(stats.residual_q8)
    }

    /// Visible rows of the last successfully encoded frame, with padded strides.
    /// Valid until the next successful encode or reset.
    pub fn reconstruction(&self) -> Option<[Plane<'_>; 3]> {
        self.last_qp?;
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if let Some(frames) = &self.frames {
            return frames.planes(&self.joined);
        }
        let first = self.bands[0].planes(false);
        if self.bands.len() == 1 && self.joined.get().is_none() {
            return Some(first);
        }
        let data = self.joined.get_or_init(|| self.gather(false));
        Some(std::array::from_fn(|i| Plane {
            data: &data[i],
            stride: first[i].stride,
        }))
    }

    fn gather(&self, disposable: bool) -> [Vec<u8>; 3] {
        std::array::from_fn(|i| {
            let height = self.stream.media.height.get() as usize >> usize::from(i != 0);
            let mut out = Vec::with_capacity(self.bands[0].planes(disposable)[i].stride * height);
            for band in &self.bands {
                out.extend_from_slice(band.planes(disposable)[i].data);
            }
            out
        })
    }

    fn pts(time_base: TimeBase, input: &Frame<Yuv420p>) -> Result<Option<i64>, Error> {
        input
            .pts
            .map(|t| {
                t.rescale(time_base, Rounding::Nearest)
                    .map(|t| t.ticks)
                    .ok_or(Error::Timestamp)
            })
            .transpose()
    }

    fn encode(
        &mut self,
        source: Source<'_>,
        kind: Slice,
        offset: i8,
        display: u32,
        analysis: Analysis<'_>,
    ) -> Result<Dispatch, Error> {
        let Source {
            frame: input,
            activity,
            quiet,
            dts,
        } = source;
        let pts = Self::pts(self.stream.time_base, input)?;
        let timing = PacketTiming {
            pts,
            dts: if self.reordered { dts } else { pts },
            duration: None,
        };
        let (contrast_aq, temporal_model) = self.tuning.allocation(quiet);
        let pipeline = self.pipelined();
        let idr = matches!(kind, Slice::Idr(_));
        let (branch, following_b) = match analysis {
            Analysis::Bidirectional(b, ..) => (b, None),
            Analysis::Anchor { following_b, .. } => (Branch::Flat, following_b),
        };
        let nal_header = match kind {
            Slice::Bidirectional(_) if branch == Branch::Middle => 0x41,
            Slice::Idr(_) => 0x65,
            Slice::Predicted(_) => 0x41,
            Slice::Disposable(_) | Slice::Bidirectional(_) => 0x01,
        };
        let frame = input.view();
        // Keep the unmodified source for scheduling, timestamps and
        // rate control. Only the encoding target may share fine detail.
        let (coding_input, chroma_discount) = match analysis {
            Analysis::Anchor {
                target: Some(t), ..
            } => (&t.frame, t.budget.is_some()),
            _ => (input, false),
        };
        // A prepared input already has source activity. Measure that same
        // source for an ordinary send when the coding target is filtered.
        let measured;
        let activity = if self.tools.variance_aq
            && activity.is_empty()
            && !std::ptr::eq(coding_input, input)
        {
            measured = picture::Activity::measure(input);
            &measured[..]
        } else {
            activity
        };
        let coding_view = coding_input.view();
        let picture = PictureId(display);
        let dual = self.dual_search();
        // Both layouts advertise four reference slots. A returning
        // sequence has no reference B picture in this entire GOP, so
        // every slot is available to a consecutive P or IDR anchor.
        let full_history = dual
            && self.p_references == PReferences::Auto
            && (self.weighted_p || self.gop_plan == lookahead::GopPlan::Returning);
        let mut references = self.dpb.references(kind, picture, dual)?;
        if let References::Bidirectional([left, right]) = references {
            references = References::Bidirectional(match branch {
                Branch::Left => [left, 1],
                Branch::Right => [1, right],
                _ => [left, right],
            });
        }
        let gaps = if self.pyramid {
            self.dpb
                .anchor_gaps(kind, references == References::History(1))
        } else {
            None
        };
        let repeated = match &analysis {
            Analysis::Anchor { repeated, .. } => *repeated,
            Analysis::Bidirectional(..) => &[],
        };
        let (temporal, path, stationary, peer, mut search, feedback_delta) = match analysis {
            Analysis::Anchor {
                temporal,
                path,
                stationary,
                search,
                feedback_delta,
                ..
            } => (temporal, path, stationary, None, search, feedback_delta),
            Analysis::Bidirectional(_, map, peer) => {
                (map, None, false, peer, self.effective_motion_tuning(), 0)
            }
        };
        // A rejected frame must not become the baseline for a motion
        // change or affect the next rate decision.
        let mut rate = self.rate;
        let motion_delta = if idr {
            0
        } else {
            rate.motion_delta(&frame, &self.bands)?
        };
        let refine_live = self.live_abr_headroom(None);
        if refine_live {
            // Preserve the caller's tuning and the lookahead's per-picture
            // decisions. Refine the integer partition winners in this job only.
            search.partition_flow = Some(Default::default());
        }
        // Seed the feedback QP before applying temporary picture offsets.
        let nominal = rate
            .start(&frame, idr)
            .saturating_add(feedback_delta)
            .saturating_add(motion_delta)
            .min(51);
        // Stable motion can keep the same anchors over the full group.
        // Spend the extra search on the midrange where better predictors
        // still affect the reconstruction without slowing the finest QPs.
        if refine_live
            && self.gop_plan == lookahead::GopPlan::Steady
            && matches!(kind, Slice::Bidirectional(_))
            && (24..=36).contains(&nominal)
        {
            search.strategy = tuning::MotionSearch::Thorough;
        }
        if self.recording_costs
            && self.gop_plan == lookahead::GopPlan::Steady
            && let Some(skip) = &mut search.skip_rdo
        {
            skip.rate = 8;
        }
        // A future P anchor is submitted ahead of its dependent B picture.
        // Use each picture's own nominal QP, before offsets or VBV retries.
        let mut b_prediction = self.tuning.b_prediction;
        b_prediction.live_midpoint &= self.live_abr_rdo() && branch == Branch::Flat;
        let midpoint = references == References::Bidirectional([1, 1]);
        let anchor =
            matches!(kind, Slice::Predicted(_)) && display.checked_sub(self.position) == Some(1);
        let discount = if b_prediction.live_midpoint && (anchor || midpoint) {
            search.prepare_live_pair(nominal)
        } else {
            0
        };
        b_prediction.live_midpoint &= midpoint;
        let start = if self.rate.fixed_qp() {
            nominal
        } else {
            nominal
                .saturating_add_signed(b_prediction.midpoint_offset(nominal, offset, discount))
                .min(51)
        };
        let recheck_idr = idr && self.tuning.live_idr_recheck;
        let mut planned = start;
        let mut qp = start;
        let mut data = Vec::new();
        let prefix: &[u8] = if idr {
            &self.stream.codec.init_data
        } else {
            &[]
        };
        // Keep the last committed pictures intact until the new IDR
        // fits the rate budget, including any retries at a higher QP.
        let mut replacement = if idr && self.tuning.balance_slices {
            slices::Band::balanced(&self.bands, &frame, self.last_qp.is_none())?
        } else {
            None
        };
        let bands = replacement.as_mut().unwrap_or(&mut self.bands);
        // All slices and VBV retries use the same source pair. Only the
        // first trial builds the preview for the next picture.
        let mut preview = None;
        let pan = self.pan.as_mut().map(|p| {
            if bands.len() > 1 && self.executor.supports_pair() {
                debug_assert!(std::ptr::eq(coding_input, input));
                let (estimate, rows) = p.prepare_sliced(input, idr);
                preview = rows;
                estimate
            } else {
                p.prepare(input, idr)
            }
        });
        let pan = pan.map(|estimate| {
            if self.allow_scroll && !idr && !dual {
                slices::Band::scroll(bands, &frame, estimate)
            } else {
                estimate.shift
            }
        });
        let overhead = prefix.len() + 5 * bands.len();
        let limit = self.rate.payload_limit(overhead);
        let skip = self.tuning.vbv_skip.filter(|_| {
            self.tools.mode_decision && matches!(kind, Slice::Predicted(_) | Slice::Disposable(_))
        });
        let mut recovering = self.rate.skip_recovery;
        let mut peak_retry = false;
        let refine_b = self.allow_b_refinement
            && branch != Branch::Middle
            && matches!(kind, Slice::Bidirectional(_));
        let mut refined_b = false;
        let cached = self.prepared_b.take() == Some((display, qp));
        let peer_frame = peer.map(|p| p.frame.view());
        let mut next = None;
        let mut prepare = true;
        #[cfg(feature = "residual-stats")]
        let mut retries = 0;
        loop {
            let split = bands.len() > 1;
            let min_skip_mse = skip
                .filter(|p| !p.after_overflow || recovering)
                .map_or(0, |p| {
                    if peak_retry {
                        u32::from(p.max_rmse).pow(2)
                    } else {
                        self.rate.skip_mse(qp, p, self.position, self.interval)
                    }
                });
            let job = slices::Job {
                // A future anchor is submitted ahead of its B pictures.
                paired_anchor: matches!(kind, Slice::Predicted(_)) && display > self.position,
                #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
                full_history,
                weighted_p: self.weighted_p,
                references,
                branch,
                gaps,
                kind,
                anchor_spans: self.dpb.anchor_spans(picture),
                poc: self.reordered.then_some((display as u8).wrapping_mul(2)),
                tools: self.tools,
                contrast_aq,
                temporal_model,
                retain_spatial: self.gop_plan == lookahead::GopPlan::Quiet,
                rdo: self.rdo,
                refine_live,
                pan,
                stationary,
                search,
                min_skip_mse,
                inter4_rdo: if self.rdo == Some(EncodingMode::Recording) {
                    self.tuning.inter4_rdo
                } else {
                    tuning::Inter4Rdo::Off
                },
                inter8_rate: if refine_live {
                    16
                } else {
                    self.tuning.inter8_rate
                },
                inter4_trellis: refine_live || self.tuning.inter4_trellis,
                local_trellis: refine_live || self.tuning.local_trellis,
                chroma_discount,
                game_detail: self.tuning.game_detail && self.rdo == Some(EncodingMode::Recording),
                intra_trellis: self.tuning.intra_trellis && self.rdo.is_some(),
                structural_rdo: self.tuning.structural_rdo,
                b_prediction: b_prediction.for_slice(qp),
                angular: self.angular,
                intra_satd: self.angular && self.tuning.intra_satd,
                qp,
                limit,
                filter: self.filter && !matches!(kind, Slice::Bidirectional(_)),
                // Rebuild both search guides without recoding a paired sibling.
                prepare: prepare || refined_b,
                split,
            };
            let plan = slices::Plan {
                sets: &self.sets,
                frame: &coding_view,
                activity,
                path,
                repeated,
                temporal,
                following_b,
                job,
            };
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            if let Some(frames) = &mut self.frames {
                let retry = slices::frames::Retry {
                    recheck_idr,
                    refine_b,
                    merge: self.tuning.merge_skipped_slices,
                    prediction: b_prediction,
                    skip,
                    position: self.position,
                    interval: self.interval,
                };
                let task = slices::frames::Input::new(
                    coding_input,
                    plan,
                    nal_header,
                    nominal,
                    retry,
                    self.rate.take_repeat_start(),
                );
                frames.submit(timing, task);
                break;
            }
            let paired = if prepare && let (Some(p), Some(frame)) = (peer, peer_frame.as_ref()) {
                let nominal = self.rate.start(frame, false);
                let qp = if self.rate.fixed_qp() {
                    nominal
                } else {
                    nominal.saturating_add_signed(p.offset).min(51)
                };
                let references = if p.branch == Branch::Right {
                    References::Bidirectional([1, 1])
                } else {
                    self.dpb.references(kind, PictureId(p.display), false)?
                };
                next = Some((p.display, qp));
                let (contrast_aq, temporal_model) = self.tuning.allocation(p.quiet);
                Some(slices::Plan {
                    frame,
                    // Visibility and spatial activity belong to each input,
                    // even when the two B pictures share reference frames.
                    activity: p.activity,
                    temporal: p.temporal,
                    job: slices::Job {
                        references,
                        b_prediction: b_prediction.for_slice(qp),
                        branch: p.branch,
                        qp,
                        contrast_aq,
                        temporal_model,
                        poc: Some((p.display as u8).wrapping_mul(2)),
                        limit: usize::MAX,
                        ..job
                    },
                    ..plan
                })
            } else {
                None
            };
            let prior = if cached && prepare {
                slices::Band::take_sibling(bands, limit)
            } else {
                None
            };
            let trial = match prior {
                Some(result) => result,
                None => self.executor.encode(bands, plan, paired, preview.take())?,
            };
            prepare = false;
            // Escaping can only increase the payload. A complete set of
            // slices may exceed the frame budget even if no single slice
            // triggered the row-level check. Avoid assembling that packet.
            let mut large_overshoot = matches!(trial, Trial::OverBudget { early: true });
            if let Trial::Complete { all_skip } = trial {
                let payload = slices::Payload::collect(
                    bands.iter().map(|b| &b.work),
                    &self.sets,
                    job,
                    self.tuning.merge_skipped_slices,
                )?;
                if payload.len <= limit {
                    data.clear();
                    payload.append(&mut data, prefix, nal_header)?;
                    if recheck_idr
                        && qp == start
                        && let Some(next) = rate.recheck_idr(data.len(), qp)
                    {
                        planned = next;
                        qp = next;
                        #[cfg(feature = "residual-stats")]
                        {
                            retries += 1;
                        }
                        continue;
                    }
                    // A transient lookahead adjustment must not carry into the
                    // controller's base QP. Preserve genuine VBV retries.
                    let feedback = if qp == planned { nominal } else { qp };
                    if rate.accept(&mut data, feedback, all_skip, idr) {
                        self.rate = rate;
                        #[cfg(feature = "residual-stats")]
                        {
                            // Snapshot before the DPB moves the accepted pictures.
                            // A disposable P never replaces the displayed anchor.
                            self.stats = PictureStats {
                                bidirectional: matches!(kind, Slice::Bidirectional(_)),
                                reference: nal_header & 0x60 != 0,
                                initial_qp: start,
                                retries,
                                ..PictureStats::default()
                            };
                            for band in bands.iter() {
                                band.collect_stats(&mut self.stats);
                            }
                        }
                        // Only accepted packets can start or end a recovery episode.
                        self.rate.skip_recovery = recovering
                            && self.tuning.vbv_skip.is_some_and(|p| {
                                p.after_overflow
                                    && self.rate.skip_mse(51, p, self.position, self.interval) > 0
                            });
                        break;
                    }
                } else if split && payload.len >= limit.saturating_mul(3) / 2 {
                    large_overshoot = true;
                }
            }
            #[cfg(feature = "residual-stats")]
            {
                retries += 1;
            }
            if qp == 51 {
                // Keep the last attempt within the configured distortion
                // ceiling. It still has to fit the entire Annex B packet.
                if !peak_retry
                    && skip.is_some_and(|p| {
                        p.reserve_idr && min_skip_mse < u32::from(p.max_rmse).pow(2)
                    })
                {
                    peak_retry = true;
                    continue;
                }
                if !recovering
                    && skip.is_some_and(|p| {
                        p.after_overflow
                            && self.rate.skip_mse(qp, p, self.position, self.interval) > 0
                    })
                {
                    recovering = true;
                    continue;
                }
                // At QP 51, searching both lists independently can cost
                // fewer bits than the coupled search's chroma residuals.
                if refine_b && !refined_b {
                    search.strategy = tuning::MotionSearch::Thorough;
                    refined_b = true;
                    continue;
                }
                // The same head retains both its references and credit until reset.
                self.b_exhausted = refined_b;
                return Err(Error::BufferExceeded);
            }
            // Use larger retries only at low QPs with a substantial overshoot.
            // Keep the last few steps small and always try QP 51.
            let step = if qp < 36 && large_overshoot { 8 } else { 4 };
            qp = (qp + step).min(51);
        }
        if let Some(new) = replacement {
            self.bands = new;
        }
        // Picture numbers follow the plan. Physical buffers and rate
        // credit advance only when their ordered output is accepted.
        if !pipeline {
            self.joined.take();
            self.last_qp = Some(qp);
        }
        if branch == Branch::Middle {
            if !pipeline {
                slices::Band::commit_middle(&mut self.bands);
            }
            self.dpb.commit_middle();
            self.next_reference = (self.next_reference + 1) % 16;
        } else if let References::Bidirectional([_, remaining]) = references {
            let keep = branch == Branch::Left || remaining > 1 || dual;
            if !pipeline {
                for band in &mut self.bands {
                    band.present_b(keep)
                }
            }
            if !keep {
                self.dpb.retire_older()
            }
        } else if matches!(kind, Slice::Disposable(_)) {
            // Retain a diagnostic copy across retries, without replacing
            // the pre-flash reference used for the next prediction.
            if !pipeline {
                self.joined.get_or_init(|| self.gather(true));
            }
        } else {
            let depth = if idr {
                0
            } else if full_history {
                3
            } else {
                usize::from(dual || display > self.position)
            };
            let retained = self.dpb.commit(picture, depth);
            if !pipeline {
                slices::Band::commit(&mut self.bands, retained);
            }
            self.next_reference = if idr {
                1
            } else {
                (self.next_reference + 1) % 16
            };
        }
        self.prepared_b = next;
        if idr {
            self.id = self.id.wrapping_add(1);
            self.position = 0;
        }
        self.position = (self.position + 1) % self.interval;
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if pipeline {
            return Ok(Dispatch::Scheduled { idr });
        }
        Ok(Dispatch::Packet(Packet {
            stream: self.stream.clone(),
            data: data.into(),
            timing,
            flags: PacketFlags { random_access: idr },
        }))
    }
}

impl Session for H264Encoder {
    type Error = Error;
    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        Ok(())
    }
    fn reset(&mut self) -> Result<(), Error> {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        {
            self.frames = None;
        }
        self.ready = None;
        self.prepared_b = None;
        self.b_exhausted = false;
        if let Some(pan) = &mut self.pan {
            pan.reset();
        }
        if let Some(queue) = &mut self.lookahead {
            queue.clear();
        }
        self.finished = false;
        self.id = 0;
        self.next_reference = 1;
        self.joined.take();
        self.position = 0;
        self.force = false;
        self.rate.reset();
        // Queued pictures can hold a bitrate that never came into effect.
        self.config.rate = self.rate.mode();
        self.feedback.reset();
        self.dpb = Default::default();
        self.gop_plan = lookahead::GopPlan::default();
        self.last_qp = None;
        Ok(())
    }
}

impl H264Encoder {
    fn live_abr_rdo(&self) -> bool {
        self.rdo == Some(EncodingMode::Live) && self.rate.is_abr()
    }

    // Changes to reference quality can raise the retry cost under
    // a tight VBV. Require room for one second at the applicable rate,
    // including an update queued on the input about to be dispatched.
    fn live_abr_headroom(&self, pending: Option<u32>) -> bool {
        self.live_preset
            && self.config.max_bitrate.is_none()
            && matches!(self.rate.mode(), RateControl::Abr { bitrate, vbv_size }
                if vbv_size >= pending.unwrap_or(bitrate))
    }

    /// Submit a prepared input with the same ownership and backpressure
    /// rules as [Encoder::send]. Stale analysis is recomputed as needed.
    pub fn send_prepared(
        &mut self,
        prepared: PreparedFrame,
    ) -> Result<(), SubmitError<Frame<Yuv420p>, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(prepared.frame));
        }
        if self.ready.is_some()
            || self
                .lookahead
                .as_ref()
                .is_some_and(|l| l.full(self.submitted()))
        {
            return Err(SubmitError::Full(prepared.frame));
        }
        if prepared.frame.view().size() != self.stream.media {
            return Err(SubmitError::Unsupported(prepared.frame));
        }
        if let Some(queue) = &self.lookahead {
            let pts = match Self::pts(self.stream.time_base, &prepared.frame) {
                Ok(t) => t,
                Err(error) => return Err(SubmitError::Failed(prepared.frame, error)),
            };
            let dts = if self.reordered {
                let step = self
                    .period
                    .rescale(1, self.stream.time_base, Rounding::Nearest);
                let Some(decode) = queue.decode_time(pts, step, self.pyramid) else {
                    return Err(SubmitError::Failed(prepared.frame, Error::Timestamp));
                };
                Some(decode)
            } else {
                None
            };
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            if self.frame_depth != 0 && self.frames.is_none() {
                let Some(pool) = self.executor.pool.clone() else {
                    return Err(SubmitError::Failed(prepared.frame, Error::Internal));
                };
                self.frames = Some(Box::new(slices::frames::Pipeline::new(
                    self,
                    pool,
                    self.frame_depth.into(),
                )));
            }
            let pipeline = self.pipelined();
            let overlap = !pipeline && self.parallel_lookahead && self.feedback.target.is_none();
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            let overlap = overlap
                && self
                    .executor
                    .pool
                    .as_ref()
                    .is_some_and(|pool| pool.current_num_threads() > 1);
            let options = lookahead::InputOptions {
                recording_costs: self.recording_costs,
                plan_groups: self.reordered
                    && self.rate.is_crf()
                    && self.rdo == Some(EncodingMode::Recording),
                live_transitions: self.tuning.live_transitions && self.live_abr_rdo(),
                overlap,
            };
            let queue = self.lookahead.as_mut().expect("selected lookahead");
            let force = std::mem::take(&mut self.force);
            let push = || queue.push(prepared, force, [pts, dts], &self.tuning, options);
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            if let Some(frames) = &self.frames {
                frames.pool.install(push);
                return Ok(());
            }
            push();
            return Ok(());
        }
        let frame = prepared.frame;
        let kind = if self.force || self.position == 0 {
            Slice::Idr(self.id)
        } else {
            Slice::Predicted(self.next_reference)
        };
        match self
            .encode(
                Source {
                    frame: &frame,
                    activity: &[],
                    quiet: false,
                    dts: None,
                },
                kind,
                0,
                if matches!(kind, Slice::Idr(_)) {
                    0
                } else {
                    self.position
                },
                Analysis::Anchor {
                    following_b: None,
                    target: None,
                    search: self.effective_motion_tuning(),
                    repeated: &[],
                    temporal: None,
                    path: None,
                    stationary: false,
                    feedback_delta: 0,
                },
            )
            .and_then(Dispatch::packet)
        {
            Ok(packet) => {
                if let Some(pan) = &mut self.pan {
                    pan.commit();
                }
                self.force = false;
                self.ready = Some(packet);
                Ok(())
            }
            Err(error) => Err(SubmitError::Failed(frame, error)),
        }
    }
}

impl Encoder for H264Encoder {
    type Input = Frame<Yuv420p>;
    type Media = Video;
    fn stream(&self) -> &Arc<StreamDesc<Video>> {
        &self.stream
    }
    fn send(&mut self, frame: Self::Input) -> Result<(), SubmitError<Self::Input, Error>> {
        self.send_prepared(frame.into())
    }
    fn receive(&mut self) -> Result<Output<Packet<Video>>, Error> {
        if self.b_exhausted {
            return Err(Error::BufferExceeded);
        }
        if let Some(mut queue) = self.lookahead.take() {
            let start = self.feedback.target.map(|_| std::time::Instant::now());
            let output = queue.receive(self);
            if let Some(start) = start
                && matches!(output, Ok(Output::Ready(_)))
            {
                self.feedback.record(start.elapsed());
            }
            self.lookahead = Some(queue);
            return output;
        }
        Ok(match self.ready.take() {
            Some(packet) => Output::Ready(packet),
            None if self.finished => Output::End,
            None => Output::NeedInput,
        })
    }
}

#[cfg(test)]
impl H264Encoder {
    fn change(&mut self, edit: impl FnOnce(&mut H264Config)) -> Result<(), Error> {
        let mut config = self.config.clone();
        edit(&mut config);
        self.reconfigure(config)
    }
}
