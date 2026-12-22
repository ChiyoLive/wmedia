#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod dpb;
pub use dpb::PReferences;
use dpb::{PictureId, References};
mod lookahead;
pub use lookahead::{EncodingMode, InputAnalyzer, PreparedFrame};
mod picture;
#[cfg(feature = "residual-stats")]
pub use picture::PictureStats;
mod quant;
mod rate;
mod slices;
pub mod tuning;
pub use rate::RateControl;
pub use tuning::Tuning;

use picture::{Picture, Trial};
use std::sync::{Arc, OnceLock};
use wmedia_core::{
    Encoder, Frame, Output, Packet, PacketFlags, PacketTiming, Plane, Rounding, Session,
    StreamDesc, SubmitError, TimeBase, Video, Yuv420p,
};
pub use wmedia_h264::Error;
use wmedia_h264::{H264, ParameterSets, Slice, nal};

/// Backwards-compatible name for the P0 intra-only constructor.
pub type IntraEncoder = H264Encoder;

/// Entropy coding and corresponding profile.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entropy {
    /// Constrained Baseline.
    #[default]
    Cavlc,
    /// Main profile, P slices use cabac_init_idc zero.
    Cabac,
}

/// Optional coding tools. Defaults preserve the original live configuration.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodingTools {
    /// Slice entropy coding.
    pub entropy: Entropy,
    /// Refine the integer search at half- and quarter-luma resolution.
    pub subpixel: bool,
    /// Use rate-weighted motion search, early skip and SATD mode decisions
    /// for both single-slice pictures and independent slices.
    pub mode_decision: bool,
    /// Redistribute slice QP by local luma variance (up to three QP steps).
    pub variance_aq: bool,
}

/// Progressive H.264 encoder. Defaults to immediate IDR/P output.
pub struct H264Encoder {
    stream: Arc<StreamDesc<Video>>,
    tools: CodingTools,
    rdo: Option<EncodingMode>,
    angular: bool,
    bands: Vec<slices::Band>,
    executor: slices::Executor,
    joined: OnceLock<[Vec<u8>; 3]>,
    tuning: Tuning,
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
    interval: u32,
    position: u32,
    next_reference: u8,
    force: bool,
    last_qp: Option<u8>,
    #[cfg(feature = "residual-stats")]
    stats: PictureStats,
    id: u16,
    lookahead: Option<Box<lookahead::Lookahead>>,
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

// A B picture has two prediction distances. Only anchors can
// consume an AQ map or use a scene-level stationary hint.
enum Analysis<'a> {
    Anchor {
        following_b: Option<&'a Frame<Yuv420p>>,
        target: Option<&'a lookahead::Adjusted>,
        search: tuning::MotionTuning,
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
    display: u32,
    offset: i8,
    branch: Branch,
}

impl H264Encoder {
    /// P0 constant-QP, all-IDR path with deblocking disabled.
    pub fn new(
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
        qp: u8,
    ) -> Result<Self, Error> {
        let mut enc = Self::live(size, interval, time_base, 1, RateControl::Cqp(qp))?;
        enc.filter = false;
        Ok(enc)
    }

    /// Create a filtered IDR/P sequence. Supply seconds per frame and seconds
    /// per packet tick separately. GOP length includes the initial IDR.
    pub fn live(
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
        keyframe_interval: u32,
        mode: RateControl,
    ) -> Result<Self, Error> {
        Self::with_tools(
            size,
            interval,
            time_base,
            keyframe_interval,
            mode,
            CodingTools::default(),
        )
    }

    /// Configure the live encoder before creating the stream description.
    pub fn with_tools(
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
        keyframe_interval: u32,
        mode: RateControl,
        tools: CodingTools,
    ) -> Result<Self, Error> {
        Self::with_slices(
            size,
            interval,
            time_base,
            keyframe_interval,
            mode,
            tools,
            std::num::NonZeroU8::MIN,
        )
    }

    /// Constrained Baseline (CAVLC) or Main (CABAC) with independent row
    /// slices. The worker and geometry limits are the same as for [Self::high].
    pub fn with_slices(
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
        keyframe_interval: u32,
        mode: RateControl,
        tools: CodingTools,
        slices: std::num::NonZeroU8,
    ) -> Result<Self, Error> {
        let sets = match tools.entropy {
            Entropy::Cavlc => ParameterSets::baseline(size, interval)?,
            Entropy::Cabac => ParameterSets::main(size, interval)?,
        };
        Self::open(
            interval,
            keyframe_interval,
            mode,
            tools,
            StreamDesc::for_codec::<H264>(&sets, time_base),
            slices::Band::split(size, slices, false)?,
        )
    }

    /// High profile with CABAC and one to sixteen row slices.
    /// Mode decision enables adaptive 4×4 or 8×8 luma transforms.
    /// By default, each slice uses one worker, including the caller. The slice count
    /// cannot exceed the number of macroblock rows. Wasm supports one slice.
    pub fn high(
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
        keyframe_interval: u32,
        mode: RateControl,
        tools: CodingTools,
        slices: std::num::NonZeroU8,
    ) -> Result<Self, Error> {
        if tools.entropy != Entropy::Cabac {
            return Err(Error::Range);
        }
        let sets = ParameterSets::high(size, interval)?;
        Self::open(
            interval,
            keyframe_interval,
            mode,
            tools,
            StreamDesc::for_codec::<H264>(&sets, time_base),
            slices::Band::split(size, slices, true)?,
        )
    }

    fn open(
        interval: TimeBase,
        keyframe_interval: u32,
        mode: RateControl,
        tools: CodingTools,
        stream: Arc<StreamDesc<Video>>,
        bands: Vec<slices::Band>,
    ) -> Result<Self, Error> {
        if keyframe_interval == 0 {
            return Err(Error::Range);
        }
        Ok(Self {
            tools,
            rdo: None,
            angular: false,
            tuning: Tuning::default(),
            feedback: Default::default(),
            rate: rate::Controller::new(mode, interval)?,
            stream,
            bands,
            executor: slices::Executor::default(),
            joined: OnceLock::new(),
            filter: true,
            period: interval,
            dpb: Default::default(),
            p_references: PReferences::Auto,
            reordered: false,
            pyramid: false,
            weighted_p: false,
            parallel_lookahead: false,
            parallel_b: false,
            prepared_b: None,
            interval: keyframe_interval,
            position: 0,
            next_reference: 1,
            force: false,
            last_qp: None,
            #[cfg(feature = "residual-stats")]
            stats: PictureStats::default(),
            id: 0,
            lookahead: None,
            ready: None,
            finished: false,
        })
    }

    /// Share an application-owned bounded Rayon pool between sessions.
    /// Pass None to return to scoped workers. The slice count and bitstream
    /// are independent of scheduling. Single-slice sessions stay on the caller.
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub fn set_slice_pool(&mut self, pool: Option<Arc<rayon_core::ThreadPool>>) {
        self.executor.pool = pool;
    }

    /// Allow independent temporal AQ analysis of the newest input to
    /// overlap coding of a picture whose dependencies were planned earlier.
    /// Uses only the caller's slice pool. No work survives receive. Select
    /// before input or after reset. Disabled by default.
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub fn set_parallel_lookahead(&mut self, enabled: bool) -> Result<(), Error> {
        if self.finished || self.last_qp.is_some() || self.in_flight() != 0 {
            return Err(Error::Range);
        }
        self.parallel_lookahead = enabled;
        Ok(())
    }

    /// Overlap the first B picture's spatial AQ and forward strip search
    /// with its anchor. For two independent disposable pictures, allow
    /// concurrent coding with one extra picture and bitstream. Packet order and
    /// reference commits remain serial. A VBV or QP mismatch discards the
    /// speculative work. Disabled when wall-clock feedback is active.
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub fn set_parallel_b_frames(&mut self, enabled: bool) -> Result<(), Error> {
        if self.finished || self.in_flight() != 0 || self.last_qp.is_some() {
            return Err(Error::Range);
        }
        self.parallel_b = enabled;
        Ok(())
    }

    /// Start a fresh GOP on the next accepted input. Rejected sends preserve the request.
    pub fn request_idr(&mut self) {
        self.force = true;
    }

    /// Change the CBR or ABR target for the next accepted frame, preserving buffer credit.
    pub fn set_bitrate(&mut self, bits_per_second: u32) -> Result<(), Error> {
        if let Some(queue) = &mut self.lookahead {
            let mut check = self.rate;
            check.set_bitrate(bits_per_second)?;
            queue.next_rate = Some(bits_per_second);
            Ok(())
        } else {
            self.rate.set_bitrate(bits_per_second)
        }
    }

    /// Slice quantizer of the most recently encoded frame.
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

    /// Effective stream configuration including SPS and PPS.
    pub fn stream(&self) -> &Arc<StreamDesc<Video>> {
        &self.stream
    }

    fn pts(time_base: TimeBase, input: &Frame<Yuv420p>) -> Result<Option<i64>, Error> {
        input
            .pts
            .map(|t| {
                t.rescale(time_base, Rounding::Nearest)
                    .map(|t| t.ticks)
                    .ok_or(Error::Range)
            })
            .transpose()
    }

    fn encode(
        &mut self,
        input: &Frame<Yuv420p>,
        activity: &[picture::Activity],
        kind: Slice,
        offset: i8,
        display: u32,
        analysis: Analysis<'_>,
    ) -> Result<Packet<Video>, Error> {
        let pts = Self::pts(self.stream.time_base, input)?;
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
        let (target, chroma_discount) = match analysis {
            Analysis::Anchor {
                target: Some(t), ..
            } => (Some(t.frame.view()), t.budget.is_some()),
            _ => (None, false),
        };
        let picture = PictureId(display);
        let dual = self.dual_search();
        let mut references = self.dpb.references(kind, picture, dual)?;
        if let References::Bidirectional([left, right]) = references {
            references = References::Bidirectional(match branch {
                Branch::Left => [left, 1],
                Branch::Right => [1, right],
                _ => [left, right],
            });
        }
        let role = if branch == Branch::Middle {
            Some(wmedia_h264::PyramidRole::Middle)
        } else if self.pyramid {
            self.dpb
                .pyramid_role(kind, references == References::History(1))
        } else {
            None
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
        // Seed the feedback QP before applying temporary picture offsets.
        let nominal = rate
            .start(&frame, idr)
            .saturating_add(feedback_delta)
            .saturating_add(motion_delta)
            .min(51);
        // A future P anchor is submitted ahead of its dependent B picture.
        // Use each picture's own nominal QP, before offsets or VBV retries.
        let mut b_prediction = self.tuning.b_prediction;
        b_prediction.live_midpoint &=
            self.rdo == Some(EncodingMode::Live) && self.rate.is_abr() && branch == Branch::Flat;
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
        let overhead = prefix.len() + 5 * bands.len();
        let limit = self.rate.payload_limit(overhead);
        let skip = self.tuning.vbv_skip.filter(|_| {
            self.tools.mode_decision && matches!(kind, Slice::Predicted(_) | Slice::Disposable(_))
        });
        let mut recovering = self.rate.skip_recovery;
        let mut peak_retry = false;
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
                // following_b is only populated for parallel preparation.
                paired_anchor: matches!(kind, Slice::Predicted(_)) && display > self.position,
                weighted_p: self.weighted_p,
                following_b,
                activity,
                frame: target.as_ref().unwrap_or(&frame),
                temporal,
                path,
                references,
                branch,
                role,
                kind,
                anchor_spans: self.dpb.anchor_spans(picture),
                poc: self.reordered.then_some((display as u8).wrapping_mul(2)),
                tools: self.tools,
                contrast_aq: self.tuning.contrast_aq,
                temporal_model: self.tuning.temporal_model,
                rdo: self.rdo,
                stationary,
                search,
                min_skip_mse,
                inter4_rdo: if self.rdo == Some(EncodingMode::Recording) {
                    self.tuning.inter4_rdo
                } else {
                    tuning::Inter4Rdo::Off
                },
                inter8_rate: self.tuning.inter8_rate,
                inter4_trellis: self.tuning.inter4_trellis,
                local_trellis: self.tuning.local_trellis,
                chroma_discount,
                game_detail: self.tuning.game_detail && self.rdo == Some(EncodingMode::Recording),
                structural_rdo: self.tuning.structural_rdo,
                b_prediction: b_prediction.for_slice(qp),
                angular: self.angular,
                intra_satd: self.angular && self.tuning.intra_satd,
                qp,
                limit,
                filter: self.filter && !matches!(kind, Slice::Bidirectional(_)),
                prepare,
                split,
            };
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
                Some(slices::Job {
                    activity: &[],
                    frame,
                    references,
                    branch: p.branch,
                    qp,
                    poc: Some((p.display as u8).wrapping_mul(2)),
                    limit: usize::MAX,
                    ..job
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
                None => self.executor.encode(bands, job, paired)?,
            };
            prepare = false;
            // Escaping can only increase the payload. A complete set of
            // slices may exceed the frame budget even if no single slice
            // triggered the row-level check. Avoid assembling that packet.
            let mut large_overshoot = matches!(trial, Trial::OverBudget { early: true });
            if let Trial::Complete { all_skip } = trial {
                let payload = bands.iter().map(|band| band.rbsp.len()).sum::<usize>();
                if payload <= limit {
                    data.clear();
                    data.reserve_exact(overhead + payload);
                    data.extend_from_slice(prefix);
                    for band in bands.iter() {
                        nal::append_annex_b(&mut data, nal_header, &band.rbsp)?;
                    }
                    // A transient lookahead adjustment must not carry into the
                    // controller's base QP. Preserve genuine VBV retries.
                    let feedback = if qp == start { nominal } else { qp };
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
                } else if split && payload >= limit.saturating_mul(3) / 2 {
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
        self.joined.take();
        if branch == Branch::Middle {
            slices::Band::commit_middle(&mut self.bands);
            self.dpb.commit_middle();
            self.next_reference = (self.next_reference + 1) % 16;
        } else if let References::Bidirectional([_, remaining]) = references {
            let keep = branch == Branch::Left || remaining > 1 || dual;
            for band in &mut self.bands {
                band.present_b(keep)
            }
            if !keep {
                self.dpb.retire_older()
            }
        } else if matches!(kind, Slice::Disposable(_)) {
            // Retain a diagnostic copy across retries, without replacing
            // the pre-flash reference used for the next prediction.
            self.joined.get_or_init(|| self.gather(true));
        } else {
            let depth = if idr {
                0
            } else if self.weighted_p && dual && self.p_references == PReferences::Auto {
                3
            } else {
                usize::from(dual || display > self.position)
            };
            let retained = self.dpb.commit(picture, depth);
            slices::Band::commit(&mut self.bands, retained);
            self.next_reference = if idr {
                1
            } else {
                (self.next_reference + 1) % 16
            };
        }
        self.prepared_b = next;
        self.last_qp = Some(qp);
        if idr {
            self.id = self.id.wrapping_add(1);
            self.position = 0;
        }
        self.position = (self.position + 1) % self.interval;
        Ok(Packet {
            stream: self.stream.clone(),
            data: data.into(),
            timing: PacketTiming {
                pts,
                dts: pts,
                duration: None,
            },
            flags: PacketFlags { random_access: idr },
        })
    }
}

impl Session for H264Encoder {
    type Error = Error;
    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        Ok(())
    }
    fn reset(&mut self) -> Result<(), Error> {
        self.ready = None;
        self.prepared_b = None;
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
        self.feedback.reset();
        self.dpb = Default::default();
        self.last_qp = None;
        Ok(())
    }
}

impl H264Encoder {
    /// Submit a prepared input with the same ownership and backpressure
    /// rules as [Encoder::send]. Stale analysis is recomputed as needed.
    pub fn send_prepared(
        &mut self,
        prepared: PreparedFrame,
    ) -> Result<(), SubmitError<Frame<Yuv420p>, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(prepared.frame));
        }
        if self.ready.is_some() || self.lookahead.as_ref().is_some_and(|l| l.full()) {
            return Err(SubmitError::Full(prepared.frame));
        }
        if prepared.frame.view().size() != self.stream.media {
            return Err(SubmitError::Unsupported(prepared.frame));
        }
        if let Some(queue) = &mut self.lookahead {
            let pts = match Self::pts(self.stream.time_base, &prepared.frame) {
                Ok(t) => t,
                Err(error) => return Err(SubmitError::Failed(prepared.frame, error)),
            };
            let dts = if self.reordered {
                let step = self
                    .period
                    .rescale(1, self.stream.time_base, Rounding::Nearest);
                let Some(decode) = queue.decode_time(pts, step, self.pyramid) else {
                    return Err(SubmitError::Failed(prepared.frame, Error::Range));
                };
                Some(decode)
            } else {
                None
            };
            let plan =
                self.reordered && self.rate.is_crf() && self.rdo == Some(EncodingMode::Recording);
            let overlap = self.parallel_lookahead && self.feedback.target.is_none();
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            let overlap = overlap
                && self
                    .executor
                    .pool
                    .as_ref()
                    .is_some_and(|pool| pool.current_num_threads() > 1);
            queue.push(
                prepared,
                std::mem::take(&mut self.force),
                [pts, dts],
                &self.tuning,
                plan,
                overlap,
            );
            return Ok(());
        }
        let frame = prepared.frame;
        let kind = if self.force || self.position == 0 {
            Slice::Idr(self.id)
        } else {
            Slice::Predicted(self.next_reference)
        };
        match self.encode(
            &frame,
            &[],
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
                temporal: None,
                path: None,
                stationary: false,
                feedback_delta: 0,
            },
        ) {
            Ok(packet) => {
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
    fn send(&mut self, frame: Self::Input) -> Result<(), SubmitError<Self::Input, Error>> {
        self.send_prepared(frame.into())
    }
    fn receive(&mut self) -> Result<Output<Packet<Video>>, Error> {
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
