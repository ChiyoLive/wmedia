//! One point of a track, the unit that tools/video/enc/tracks.py runs and times.
use super::{DEFAULT_WORKERS, Run, coding_tools, frame_interval};
use crate::Result;
use clap::{Args, ValueEnum, value_parser};
use std::{env, fs::File, path::PathBuf};
use wmedia_core::{TimeBase, Video};
use wmedia_h264_enc::{EncodingMode, Profile, RateControl, SearchTuning};

/// Settings of [Command::Track](super::Command::Track).
#[derive(Args)]
pub struct Track {
    mode: Mode,
    /// Tool set, such as aq-b2-rdo, or a preset, such as live-balanced
    tools: String,
    /// Bitrate in bit/s, CRF for recording, or qp=N for the I/P modes
    point: String,
    /// 720, 1080 or WIDTHxHEIGHT@FPS
    #[arg(value_parser = track_format)]
    format: (u32, u32, TimeBase),
    /// Number of pictures
    #[arg(value_parser = value_parser!(u32).range(1..))]
    frames: u32,
    /// Packed 8-bit I420
    input: PathBuf,
    /// A keyframe every 60 pictures, as in the four-thread archive
    #[arg(long)]
    legacy_gop: bool,
    /// Also write the reconstruction and check every packet
    #[arg(long)]
    verify: bool,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Mode {
    /// No delay, Constrained High with RDO or Constrained Baseline without it
    Zero,
    Live,
    Recording,
    /// Single-slice I and P pictures, Baseline profile
    IpBase,
    /// Single-slice I and P pictures, higher profiles
    IpHigh,
}

fn track_format(value: &str) -> std::result::Result<(u32, u32, TimeBase), String> {
    let (size, fps) = match value {
        "720" => ("1280x720", "60"),
        "1080" => ("1920x1080", "60"),
        _ => value.split_once('@').ok_or("expected WIDTHxHEIGHT@FPS")?,
    };
    let (width, height) = size.split_once('x').ok_or("expected WIDTHxHEIGHT@FPS")?;
    let number = |s: &str| s.parse::<u32>().map_err(|e| e.to_string());
    let (w, h) = (number(width)?, number(height)?);
    if !(2..=4096).contains(&w) || !(64..=2160).contains(&h) || w % 2 != 0 || h % 2 != 0 {
        return Err("expected even I420 dimensions".into());
    }
    Ok((w, h, frame_interval(fps)?))
}

pub(super) fn track(args: Track) -> Result<()> {
    let Track {
        mode,
        format: (width, height, interval),
        frames,
        legacy_gop: legacy,
        verify,
        ..
    } = args;
    let preset = args.tools.as_str();
    let point = args.point.as_str();
    let live_policy = match preset {
        "live-balanced" => Some(SearchTuning::live_balanced()),
        "live-refined" => Some(SearchTuning::live_refined()),
        _ => None,
    };
    let zero = matches!(preset, "zero-realtime" | "zero-fast");
    let name = if zero {
        "modes"
    } else if live_policy.is_some() {
        "aq-b-rdo-angles"
    } else {
        preset
    };
    let angular = name.ends_with("-angles");
    let name = name.strip_suffix("-angles").unwrap_or(name);
    let rdo = name.ends_with("-rdo");
    let name = name.strip_suffix("-rdo").unwrap_or(name);
    let (name, b_frames) = if let Some(n) = name.strip_suffix("-b3") {
        (n, 3)
    } else if let Some(n) = name.strip_suffix("-b2") {
        (n, 2)
    } else if let Some(n) = name.strip_suffix("-b") {
        (n, 1)
    } else {
        (name, 0)
    };
    let mb_tree = name == "aq-tree";
    let (mut profile, tools) = coding_tools(if mb_tree { "aq" } else { name })?;
    let ip = matches!(mode, Mode::IpBase | Mode::IpHigh);
    if ip && preset != "modes" {
        return Err("single-slice I/P diagnostics require the modes tool set".into());
    }
    if matches!(mode, Mode::IpBase) || (mode == Mode::Zero && !rdo) {
        profile = Profile::Baseline;
    } else if mode == Mode::Zero && rdo {
        profile = Profile::High;
    }
    let track = match mode {
        Mode::Zero | Mode::IpBase | Mode::IpHigh => EncodingMode::ZeroLatency,
        Mode::Live => EncodingMode::Live,
        Mode::Recording => EncodingMode::Recording,
    };
    if track != EncodingMode::ZeroLatency && profile == Profile::Baseline {
        return Err("buffered tracks require CABAC".into());
    }
    let mode = match track {
        EncodingMode::ZeroLatency if ip && point.starts_with("qp=") => {
            RateControl::Cqp(point[3..].parse()?)
        }
        EncodingMode::ZeroLatency | EncodingMode::Live => {
            let bitrate = point.parse()?;
            RateControl::Abr {
                bitrate,
                vbv_size: bitrate,
            }
        }
        EncodingMode::Recording => RateControl::Crf(point.parse()?),
    };
    // Consume every override so a misspelling or retired experiment cannot
    // silently produce a benchmark of the defaults.
    let mut options = env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.to_str()?;
            #[cfg(windows)]
            let key = key.to_ascii_uppercase();
            key.starts_with("WMEDIA_BENCH_")
                .then(|| (key.to_owned(), value))
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    if live_policy.is_some() && track != EncodingMode::Live {
        return Err(format!("{preset} requires the Live track").into());
    }
    let mut tuning = if zero {
        if track != EncodingMode::ZeroLatency {
            return Err(format!("{preset} requires the ZeroLatency track").into());
        }
        if preset == "zero-fast" {
            SearchTuning::zero_fast()
        } else {
            SearchTuning::zero_realtime()
        }
    } else {
        live_policy.unwrap_or_default()
    };
    if let Some(v) = options.remove("WMEDIA_BENCH_DIRECT_SKIP") {
        if b_frames == 0 {
            return Err("direct skip requires B pictures".into());
        }
        tuning.b_prediction.direct_skip = v.to_str().ok_or("invalid direct skip scale")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTRA_SATD") {
        if !angular || v != "1" {
            return Err("expected WMEDIA_BENCH_INTRA_SATD=1 with -angles".into());
        }
        tuning.intra_satd = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_BALANCE_SLICES") {
        if v != "1" {
            return Err("expected WMEDIA_BENCH_BALANCE_SLICES=1".into());
        }
        tuning.balance_slices = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_MERGE_SKIPPED_SLICES") {
        if v != "1" {
            return Err("expected WMEDIA_BENCH_MERGE_SKIPPED_SLICES=1".into());
        }
        tuning.merge_skipped_slices = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_CONTRAST_AQ") {
        if !tools.spatial_aq || v != "1" {
            return Err("expected WMEDIA_BENCH_CONTRAST_AQ=1 with variance AQ".into());
        }
        tuning.contrast_aq = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTRA_PROBE") {
        let mut policy = wmedia_h264_enc::tuning::IntraProbe::default();
        let value = v.to_str().ok_or("invalid intra probe")?;
        let value = if let Some(value) = value.strip_suffix(",rdo") {
            if !rdo {
                return Err("intra probe comparison requires High RDO".into());
            }
            policy.rdo = true;
            value
        } else {
            value
        };
        let mut fields = value.split(',');
        policy.bits = fields.next().ok_or("missing intra probe cost")?.parse()?;
        if let Some(percent) = fields.next() {
            policy.change_percent = percent.parse()?;
        }
        if let Some(change) = fields.next() {
            if track != EncodingMode::Live {
                return Err("cadence detection requires Live".into());
            }
            policy.cadence_min_change = Some(change.parse()?);
        }
        if fields.next().is_some() {
            return Err("expected bits[,change_percent[,cadence_min_change]][,rdo]".into());
        }
        if !(rdo
            || profile == Profile::Baseline && tools.mode_decision && policy.change_percent == 0)
        {
            return Err(
                "intra probe requires RDO or CAVLC mode decision with change_percent=0".into(),
            );
        }
        tuning.motion.intra_probe = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_SCROLL") {
        let mut policy = wmedia_h264_enc::tuning::ScrollSearch::default();
        policy.distance = v.to_str().ok_or("invalid scroll distance")?.parse()?;
        tuning.motion.scroll = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_P_SUB") {
        if !rdo {
            return Err("P subpartitions require RDO".into());
        }
        tuning.motion.subpartition_cost =
            Some(v.to_str().ok_or("invalid subpartition cost")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_DEBLOCK") {
        if b_frames == 0 || v != "1" {
            return Err("expected WMEDIA_BENCH_B_DEBLOCK=1 with B pictures".into());
        }
        tuning.b_prediction.deblock = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_TRELLIS") {
        if !rdo || b_frames == 0 || v != "1" {
            return Err("expected WMEDIA_BENCH_B_TRELLIS=1 with B pictures and RDO".into());
        }
        tuning.b_prediction.inter_trellis = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_INTRA") {
        if !rdo || b_frames == 0 || v != "1" {
            return Err("expected WMEDIA_BENCH_B_INTRA=1 with B pictures and RDO".into());
        }
        tuning.b_prediction.intra8x8 = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_MIDPOINT") {
        if track != EncodingMode::Live || !rdo || b_frames == 0 || v != "1" {
            return Err(
                "expected WMEDIA_BENCH_LIVE_MIDPOINT=1 with Live B pictures and RDO".into(),
            );
        }
        tuning.b_prediction.live_midpoint = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_TEMPORAL") {
        if !rdo || b_frames == 0 {
            return Err("temporal direct prediction requires B pictures and RDO".into());
        }
        tuning.b_prediction.temporal_direct_min_qp =
            Some(v.to_str().ok_or("invalid temporal direct QP")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_TEMPORAL_8X8") {
        if v != "1" || tuning.b_prediction.temporal_direct_min_qp.is_none() {
            return Err(
                "expected WMEDIA_BENCH_B_TEMPORAL_8X8=1 with WMEDIA_BENCH_B_TEMPORAL".into(),
            );
        }
        tuning.b_prediction.temporal_8x8 = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_TEMPORAL_COVERAGE") {
        if tuning.b_prediction.temporal_direct_min_qp.is_none() {
            return Err("temporal coverage requires WMEDIA_BENCH_B_TEMPORAL".into());
        }
        tuning.b_prediction.temporal_min_coverage =
            Some(v.to_str().ok_or("invalid temporal coverage")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_SPATIAL_PROBE") {
        if !rdo || b_frames == 0 {
            return Err("spatial direct probe requires B pictures and RDO".into());
        }
        tuning.b_prediction.spatial_probe_percent = Some(
            v.to_str()
                .ok_or("invalid spatial probe percentage")?
                .parse()?,
        );
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_CHALLENGERS") {
        use wmedia_h264_enc::tuning::BChallengers;
        if !rdo || b_frames == 0 {
            return Err("B challengers require B pictures and RDO".into());
        }
        tuning.b_prediction.challengers = match v.to_str() {
            Some("intra") => BChallengers::Intra,
            Some("all") => BChallengers::All,
            _ => return Err("expected WMEDIA_BENCH_B_CHALLENGERS=intra or all".into()),
        };
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTRA_CLUSTERS") {
        if !rdo {
            return Err("intra clusters require RDO".into());
        }
        let values = v
            .to_str()
            .ok_or("invalid intra clusters")?
            .split(',')
            .map(str::parse::<u8>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let [neighbours, max_qp, max_percent] = values[..] else {
            return Err("expected neighbours,qp,percent for intra clusters".into());
        };
        tuning.motion.intra_clusters = Some(wmedia_h264_enc::tuning::IntraClusters {
            neighbours,
            max_qp,
            max_percent,
        });
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_PAIR_QP") {
        if track != EncodingMode::Live || b_frames == 0 {
            return Err("pair QP limits require Live with B pictures".into());
        }
        let (regular, moving) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .ok_or("expected regular,moving pair QP limits")?;
        tuning.groups.pair_qp = [regular.parse()?, moving.parse()?];
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_PARTITION") {
        if b_frames == 0 {
            return Err("B partitions require B pictures".into());
        }
        tuning.b_prediction.partition_cost =
            Some(v.to_str().ok_or("invalid partition cost")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_DISPOSABLE_REPEAT") {
        if track != EncodingMode::Recording || !rdo || b_frames == 0 {
            return Err("disposable repeats require reordered Recording RDO".into());
        }
        let (change, delta) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .ok_or("expected min_change,qp_delta")?;
        let mut policy = wmedia_h264_enc::tuning::DisposableRepeat::default();
        policy.min_change = change.parse()?;
        policy.qp_delta = delta.parse()?;
        tuning.disposable_repeat = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_MOTION_RUN") {
        if track != EncodingMode::Live || !rdo || b_frames == 0 {
            return Err("motion runs require Live with reordered RDO".into());
        }
        tuning.groups.live_motion_run = Some(v.to_str().ok_or("invalid motion run")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_MOTION_FLOOR") {
        if !rdo || b_frames == 0 {
            return Err("B motion floor requires reordered RDO".into());
        }
        tuning.groups.motion_floor = v.to_str().ok_or("invalid motion floor")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_REPEAT_FEEDBACK") {
        if track != EncodingMode::Live || !rdo {
            return Err("repeat feedback requires Live RDO".into());
        }
        let mut policy = wmedia_h264_enc::tuning::RepeatFeedback::default();
        let mut fields = v.to_str().ok_or("invalid repeat policy")?.split(',');
        policy.min_change = fields.next().ok_or("missing minimum change")?.parse()?;
        policy.repeat_qp = fields.next().ok_or("missing repeat QP")?.parse()?;
        policy.recovery_frames = fields.next().ok_or("missing recovery interval")?.parse()?;
        policy.disposable = match (fields.next(), fields.next()) {
            (None, None) => false,
            (Some("disposable"), None) => true,
            _ => return Err("expected min_change,repeat_qp,recovery_frames[,disposable]".into()),
        };
        tuning.repeat_feedback = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_STILL_MISSES") {
        if track != EncodingMode::Live || !rdo || b_frames == 0 {
            return Err("expected reordered Live RDO for still band tuning".into());
        }
        tuning.live_still_misses = Some(v.to_str().ok_or("invalid still band threshold")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_TRANSITIONS") {
        if track != EncodingMode::Live || !rdo || (v != "1" && v != "credit") {
            return Err("expected WMEDIA_BENCH_LIVE_TRANSITIONS=1 or credit with Live RDO".into());
        }
        tuning.live_transitions = true;
        tuning.live_transition_credit = v == "credit";
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_IDR_BUDGET") {
        if track != EncodingMode::Live || !rdo || (v != "1" && v != "measured") {
            return Err("expected WMEDIA_BENCH_LIVE_IDR_BUDGET=1|measured with Live RDO".into());
        }
        tuning.live_idr_budget = true;
        tuning.live_idr_recheck = v == "measured";
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_STARTUP") {
        if track != EncodingMode::Live || !rdo {
            return Err("motion-aware startup requires Live RDO".into());
        }
        let mut policy = wmedia_h264_enc::tuning::LiveStartup::default();
        let (change, delta) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .ok_or("expected min_change,max_qp_delta[,detail_percent]")?;
        policy.min_change = change.parse()?;
        if let Some((delta, detail)) = delta.split_once(',') {
            policy.max_qp_delta = delta.parse()?;
            policy.detail_percent = detail.parse()?;
        } else {
            policy.max_qp_delta = delta.parse()?;
        }
        tuning.live_startup = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_RESIDUAL") {
        if v != "1" || !mb_tree {
            return Err("expected WMEDIA_BENCH_LIVE_RESIDUAL=1 with temporal AQ".into());
        }
        tuning
            .live_startup
            .as_mut()
            .ok_or("expected WMEDIA_BENCH_LIVE_STARTUP")?
            .residual = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_VBV_SKIP") {
        if !matches!(mode, RateControl::Abr { .. }) {
            return Err("VBV skip requires ABR".into());
        }
        let mut policy = wmedia_h264_enc::tuning::VbvSkip::default();
        let mut values = v.to_str().ok_or("invalid VBV skip policy")?.split(',');
        policy.credit_percent = values.next().ok_or("missing credit threshold")?.parse()?;
        policy.first_qp = values.next().ok_or("missing first QP")?.parse()?;
        policy.max_rmse = values.next().ok_or("missing maximum RMSE")?.parse()?;
        match (values.next(), values.next()) {
            (None, None) => (),
            (Some("retry"), None) => policy.after_overflow = true,
            (Some("reserve"), None) => policy.reserve_idr = true,
            _ => return Err("expected credit_percent,first_qp,max_rmse[,retry|reserve]".into()),
        }
        tuning.vbv_skip = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_P_VECTOR_RATE") {
        tuning.motion.p_vector_rate = v.to_str().ok_or("invalid P vector price")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_OLDER_SEARCH") {
        if !rdo || track == EncodingMode::ZeroLatency {
            return Err("older P search requires buffered RDO".into());
        }
        let (threshold, bits) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .ok_or("expected WMEDIA_BENCH_OLDER_SEARCH=threshold,bits")?;
        tuning.motion.older_threshold = Some(threshold.parse()?);
        tuning.motion.older_reference_bits = bits.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_CAVLC_I16") {
        if track != EncodingMode::ZeroLatency || !tools.mode_decision {
            return Err("CAVLC intra16 requires ZeroLatency modes".into());
        }
        tuning.motion.cavlc_intra16 = Some(v.to_str().ok_or("invalid intra16 threshold")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_TEMPORAL_SEED") {
        if !mb_tree || (v != "1" && v != "3") {
            return Err("expected WMEDIA_BENCH_TEMPORAL_SEED=1 or 3 with temporal AQ".into());
        }
        tuning.motion.temporal_seed = true;
        tuning.motion.temporal_neighbors = v == "3";
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_STRUCTURAL_RDO") {
        if !rdo {
            return Err("structural distortion requires RDO".into());
        }
        tuning.structural_rdo = v.to_str().ok_or("invalid structural RDO weight")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTER4_RDO") {
        use wmedia_h264_enc::tuning::Inter4Rdo;
        if !rdo || track != EncodingMode::Recording {
            return Err("4x4 coefficient search requires Recording with RDO".into());
        }
        tuning.inter4_rdo = match v.to_str() {
            Some("full") => Inter4Rdo::Full,
            Some("incremental") => Inter4Rdo::Incremental,
            _ => return Err("expected WMEDIA_BENCH_INTER4_RDO=full or incremental".into()),
        };
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_ZERO_MVD_QP") {
        tuning.motion.zero_mvd_min_qp = Some(v.to_str().ok_or("invalid zero MVD QP")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_SATD_REFINEMENT") {
        tuning.motion.satd_refinement = Some(v.to_str().ok_or("invalid SATD refinement")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_SKIP_RDO") {
        if !rdo {
            return Err("skip comparison requires RDO".into());
        }
        let mut fields = v.to_str().ok_or("invalid skip comparison")?.split(',');
        let rate = fields.next().ok_or("expected rate,mse[,min_qp]")?;
        let mse = fields.next().ok_or("expected rate,mse[,min_qp]")?;
        tuning.motion.skip_rdo_min_qp = fields.next().unwrap_or("0").parse()?;
        if fields.next().is_some() {
            return Err("expected rate,mse[,min_qp]".into());
        }
        tuning.motion.skip_rdo = Some(wmedia_h264_enc::tuning::SkipRdo {
            rate: rate.parse()?,
            mse: mse.parse()?,
        });
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTER8_RATE") {
        if !rdo {
            return Err("8x8 coefficient pricing requires RDO".into());
        }
        let text = v.to_str().ok_or("invalid coefficient price")?;
        let weight = if let Some(weight) = text.strip_suffix(",local") {
            tuning.local_trellis = true;
            weight
        } else {
            text
        };
        tuning.inter8_rate = weight.parse()?;
        if tuning.local_trellis && tuning.inter8_rate == 0 {
            return Err("local coefficient pricing needs a nonzero INTER8_RATE".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTRA_TRELLIS") {
        if v != "1" || !rdo {
            return Err("expected WMEDIA_BENCH_INTRA_TRELLIS=1 with RDO".into());
        }
        tuning.intra_trellis = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTER4_TRELLIS") {
        if v != "1" || !rdo || tuning.inter8_rate == 0 {
            return Err("expected WMEDIA_BENCH_INTER4_TRELLIS=1 with INTER8_RATE and RDO".into());
        }
        tuning.inter4_trellis = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_ABR") {
        if !matches!(mode, RateControl::Abr { .. }) {
            return Err("expected ABR control".into());
        }
        let mut p = tuning.abr.unwrap_or_default();
        let mut fields = v.to_str().ok_or("invalid ABR policy")?.split(',');
        let mut next = || {
            fields
                .next()
                .ok_or("expected soft_qp,release,step,recovery")
        };
        p.soft_qp = next()?.parse()?;
        p.release_percent = next()?.parse()?;
        p.step_percent = next()?.parse()?;
        p.recovery_frames = next()?.parse()?;
        use wmedia_h264_enc::tuning::AbrResponse;
        p.response = match (fields.next(), fields.next()) {
            (None, None) => AbrResponse::Steps,
            (Some("qstep"), None) => AbrResponse::Qstep,
            (Some("overshoot"), None) => AbrResponse::Overshoot,
            (Some(drop), None) => {
                p.floor_drop = drop.parse()?;
                AbrResponse::Steps
            }
            _ => {
                return Err(
                    "expected soft_qp,release,step,recovery[,floor_drop|qstep|overshoot]".into(),
                );
            }
        };
        tuning.abr = Some(p);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTER_SEARCH") {
        use wmedia_h264_enc::tuning::MotionSearch;
        tuning.motion.strategy = match v.to_str() {
            Some("independent") => MotionSearch::Independent,
            Some("coupled") => MotionSearch::Coupled,
            Some("projected") => MotionSearch::Projected,
            Some("thorough") => MotionSearch::Thorough,
            Some("hierarchical") => MotionSearch::Hierarchical,
            _ => {
                return Err(
                    "expected independent, projected, coupled, hierarchical or thorough inter search".into(),
                );
            }
        };
    }
    for (name, enabled) in [
        ("WMEDIA_BENCH_SPARSE_HINTS", &mut tuning.motion.sparse_hints),
        (
            "WMEDIA_BENCH_PARTITION_NEIGHBORS",
            &mut tuning.motion.partition_neighbors,
        ),
    ] {
        if let Some(v) = options.remove(name) {
            if v != "1" {
                return Err(format!("expected {name}=1").into());
            }
            *enabled = true;
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_DC_PENALTY") {
        tuning.motion.dc_penalty = match v.to_str() {
            Some("0") => false,
            Some("1") => true,
            _ => return Err("expected WMEDIA_BENCH_DC_PENALTY=0 or 1".into()),
        };
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_PROJECTED") {
        tuning.motion.gradient_refinement = match v.to_str() {
            Some("1") => false,
            Some("gradient") => true,
            _ => return Err("expected WMEDIA_BENCH_PROJECTED=1 or gradient".into()),
        };
        tuning.motion.projected_refinement = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_PARTITION_FLOW") {
        let mut fields = v.to_str().ok_or("invalid partition flow")?.split(',');
        let mut next = || fields.next().ok_or("expected gain,limit,threshold");
        tuning.motion.partition_flow = Some(wmedia_h264_enc::tuning::PartitionFlow {
            gain: next()?.parse()?,
            limit: next()?.parse()?,
            threshold: next()?.parse()?,
        });
        if fields.next().is_some() {
            return Err("expected gain,limit,threshold".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_PARTITION_PROBE") {
        let mut fields = v.to_str().ok_or("invalid partition probe")?.split(',');
        let mut next = || fields.next().ok_or("expected threshold,floor,contrast");
        tuning.motion.partition_probe = Some(wmedia_h264_enc::tuning::PartitionProbe {
            threshold: next()?.parse()?,
            floor: next()?.parse()?,
            contrast: next()?.parse()?,
        });
        if fields.next().is_some() {
            return Err("expected threshold,floor,contrast".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_MOVING_SKIP") {
        if track != EncodingMode::ZeroLatency {
            return Err("moving skip requires ZeroLatency".into());
        }
        let mut fields = v.to_str().ok_or("invalid moving skip")?.split(',');
        let mut next = || fields.next().ok_or("expected luma,peak,energy,chroma");
        tuning.motion.moving_skip = Some(wmedia_h264_enc::tuning::MovingSkip {
            luma: next()?.parse()?,
            peak: next()?.parse()?,
            energy: next()?.parse()?,
            chroma: next()?.parse()?,
        });
        if fields.next().is_some() {
            return Err("expected luma,peak,energy,chroma".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_RESIDUAL_SKIP") {
        if v != "1" || track != EncodingMode::ZeroLatency {
            return Err("expected WMEDIA_BENCH_RESIDUAL_SKIP=1 with ZeroLatency".into());
        }
        tuning.motion.residual_skip = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_PAIRED_RMS") {
        if v != "1" || !rdo || b_frames == 0 {
            return Err("paired RMS requires 1 and buffered RDO with B pictures".into());
        }
        tuning.motion.paired_rms = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_PAIRED_SEARCH_QP") {
        if !rdo || b_frames == 0 {
            return Err("paired P search requires buffered RDO with B pictures".into());
        }
        tuning.motion.paired_search_min_qp =
            Some(v.to_str().ok_or("invalid refinement QP")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_FAST_SEARCH_QP") {
        if track != EncodingMode::ZeroLatency {
            return Err("CAVLC search tiers require ZeroLatency".into());
        }
        tuning.motion.fast_search_max_qp = Some(v.to_str().ok_or("invalid search QP")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_QUIET") {
        if track != EncodingMode::ZeroLatency {
            return Err("quiet search requires ZeroLatency".into());
        }
        let mut p = wmedia_h264_enc::tuning::QuietSearch::default();
        p.min_exact = v.to_str().ok_or("invalid quiet threshold")?.parse()?;
        tuning.motion.quiet = Some(p);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_COARSE") {
        if track != EncodingMode::ZeroLatency {
            return Err("coarse search requires ZeroLatency".into());
        }
        let (cap, growth) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .ok_or("expected cap,growth")?;
        let mut p = wmedia_h264_enc::tuning::CoarseSearch::default();
        p.vector_price_cap = cap.parse()?;
        p.skip_growth = growth.parse()?;
        tuning.motion.coarse = Some(p);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTER_PRICES") {
        let text = v.to_str().ok_or("invalid inter prices")?;
        let mut fields = text.split(',');
        let mut next = || fields.next().ok_or("expected discount,cap,price");
        tuning.motion.simple_skip_discount = next()?.parse()?;
        tuning.motion.vector_price_cap = next()?.parse()?;
        tuning.motion.inter4_price = next()?.parse()?;
        if fields.next().is_some() {
            return Err("expected discount,cap,price".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_SEARCH") {
        let text = v.to_str().ok_or("invalid search parameters")?;
        let mut values = text.split(',');
        tuning.motion.diamond_iterations = values.next().ok_or("missing iterations")?.parse()?;
        tuning.motion.early_exit_divisor = values.next().ok_or("missing exit divisor")?.parse()?;
        tuning.motion.partition_threshold = values
            .next()
            .ok_or("missing partition threshold")?
            .parse()?;
        if values.next().is_some() {
            return Err("expected iterations,divisor,threshold".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_PAN") {
        if !mb_tree || b_frames == 0 {
            return Err("B displacement limits require temporal AQ and B pictures".into());
        }
        use wmedia_h264_enc::tuning::{PanLimit, StepLimit};
        let text = v.to_str().ok_or("invalid pan limit")?;
        tuning.groups.pan_limit = Some(match text.split(',').collect::<Vec<_>>().as_slice() {
            [percent] => PanLimit::PerStep {
                percent: percent.parse()?,
            },
            [percent, pixels] => PanLimit::AnchorPath {
                percent: percent.parse()?,
                pixels: pixels.parse()?,
            },
            [steps, distance, percent, pixels] => {
                tuning.groups.step_limit = Some(StepLimit {
                    percent: steps.parse()?,
                    pixels: distance.parse()?,
                });
                PanLimit::AnchorPath {
                    percent: percent.parse()?,
                    pixels: pixels.parse()?,
                }
            }
            _ => return Err("expected percent, percent,pixels or two percent,pixels pairs".into()),
        });
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_TREE_ALLOCATION") {
        use wmedia_h264_enc::tuning::TemporalModel;
        tuning.temporal_model = match v.to_str() {
            Some("log") if mb_tree => TemporalModel::Logarithmic,
            Some("visibility") if mb_tree => TemporalModel::Visibility,
            _ => {
                return Err(
                    "expected WMEDIA_BENCH_TREE_ALLOCATION=log or visibility with temporal AQ"
                        .into(),
                );
            }
        };
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_DEPENDENCY") {
        if !mb_tree || b_frames == 0 {
            return Err("scheduled B dependencies require temporal AQ and B pictures".into());
        }
        tuning.b_dependency_strength = v.to_str().ok_or("invalid strength")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_ZERO_PENALTY") {
        tuning.motion.zero_penalty = v.to_str().ok_or("invalid zero penalty")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_QP") {
        if b_frames == 0 {
            return Err("B QP override requires B pictures".into());
        }
        let (base, outer) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .filter(|(_, outer)| !outer.contains(','))
            .ok_or("expected WMEDIA_BENCH_B_QP=base,outer")?;
        tuning.qp.disposable_b = base.parse()?;
        tuning.qp.outer_b_delta = outer.parse()?;
    }
    let pyramid = if let Some(v) = options.remove("WMEDIA_BENCH_B_PYRAMID") {
        if b_frames != 3 {
            return Err("reference B requires -b3".into());
        }
        let value = v.to_str().ok_or("invalid reference B QP")?;
        let qp = if let Some(qp) = value.strip_suffix(",adaptive") {
            if !mb_tree {
                return Err("adaptive B pyramid requires temporal AQ".into());
            }
            tuning.groups.adaptive_pyramid = true;
            qp
        } else {
            value
        };
        tuning.qp.reference_b = qp.parse()?;
        true
    } else {
        false
    };
    if let Some(v) = options.remove("WMEDIA_BENCH_B_FULL_SPAN") {
        if v != "1" || b_frames == 0 {
            return Err("full-span groups require B pictures and a value of 1".into());
        }
        tuning.groups.full_span = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_SPARSE_GROUPS") {
        if v != "1" || !mb_tree || b_frames == 0 {
            return Err("sparse groups require temporal AQ, B pictures and a value of 1".into());
        }
        tuning.groups.sparse_groups = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_ANCHORS") {
        if !mb_tree || b_frames != 3 || track != EncodingMode::Recording || !rdo {
            return Err("anchor prices require Recording with aq-tree-b3-rdo".into());
        }
        let values = v
            .to_str()
            .ok_or("invalid group costs")?
            .split(',')
            .map(str::parse::<u8>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        tuning.groups.anchor_tenths = values.try_into().map_err(|_| "expected four group costs")?;
    }
    let frame_depth = if let Some(value) = options.remove("WMEDIA_BENCH_FRAME_DEPTH") {
        let depth = value
            .to_str()
            .ok_or("invalid pipeline depth")?
            .parse::<u8>()?;
        if depth == 0 || b_frames == 0 || usize::from(depth) > track.lookahead() {
            return Err(
                "frame pipeline requires B pictures and a depth within the lookahead".into(),
            );
        }
        depth
    } else {
        0
    };
    let parallel_b = match options.remove("WMEDIA_BENCH_PARALLEL_B") {
        None => false,
        Some(v) if v == "1" && b_frames >= 1 => true,
        _ => return Err("expected WMEDIA_BENCH_PARALLEL_B=1 with B pictures".into()),
    };
    let parallel_lookahead = match options.remove("WMEDIA_BENCH_OVERLAP") {
        None => false,
        Some(v) if v == "1" && mb_tree => true,
        _ => return Err("expected WMEDIA_BENCH_OVERLAP=1 with temporal AQ".into()),
    };
    let live_budget = options
        .remove("WMEDIA_BENCH_LIVE_BUDGET_US")
        .map(|v| -> Result<_> {
            let micros = v.to_str().ok_or("invalid search budget")?.parse()?;
            Ok(std::time::Duration::from_micros(micros))
        })
        .transpose()?;
    let mut count = |key: &str, default: u8| -> Result<std::num::NonZeroU8> {
        let Some(v) = options.remove(key) else {
            return Ok(default.try_into()?);
        };
        if ip {
            return Err("the I/P diagnostic uses one slice and one worker".into());
        }
        Ok(v.to_str().ok_or("invalid count")?.parse()?)
    };
    let slices = count("WMEDIA_BENCH_SLICES", if ip { 1 } else { 4 })?;
    let workers = count("WMEDIA_BENCH_WORKERS", if ip { 1 } else { DEFAULT_WORKERS })?;
    if let Some(key) = options.keys().next() {
        return Err(format!("unknown benchmark option {key}").into());
    }
    if frame_depth > 0
        || parallel_b
        || parallel_lookahead
        || pyramid
        || tuning != Default::default()
        || live_budget.is_some()
    {
        eprintln!(
            "track tuning={tuning:?} pyramid={pyramid} frame_depth={frame_depth} parallel_lookahead={parallel_lookahead} parallel_b={parallel_b} live_budget={live_budget:?}"
        );
    }
    let run = Run {
        tuning,
        live_budget,
        dir: PathBuf::from("."),
        size: Video {
            width: width.try_into()?,
            height: height.try_into()?,
        },
        interval,
        frames,
        log: File::create("run.log")?,
        vmaf: false,
        keyint: if ip || legacy {
            60
        } else {
            track
                .recommended_keyframe_interval(interval)
                .ok_or("frame rate cannot represent the keyframe interval")?
        },
        profile,
        tools,
        track,
        b_frames,
        pyramid,
        parallel_lookahead,
        parallel_b,
        frame_depth,
        mb_tree,
        rdo,
        angular,
        slices: Some(slices),
        workers,
        preset: String::new(),
    };
    let fps = run.encode(mode, "stream.264", Some(&args.input), verify)?;
    println!("encode_fps={fps:.3}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{super::fps_text, *};

    #[test]
    fn zero_presets_require_immediate_output() {
        for preset in ["zero-realtime", "zero-fast"] {
            for mode in [Mode::Live, Mode::Recording] {
                let args = Track {
                    mode,
                    tools: preset.into(),
                    point: "24".into(),
                    format: track_format("720").unwrap(),
                    frames: 120,
                    input: "unused.yuv".into(),
                    legacy_gop: false,
                    verify: false,
                };
                let err = track(args).unwrap_err();
                assert_eq!(
                    err.to_string(),
                    format!("{preset} requires the ZeroLatency track")
                );
            }
        }
    }

    #[test]
    fn track_formats_preserve_legacy_inputs_and_native_crops() {
        for (input, w, h, rate) in [
            ("1080", 1920, 1080, "60"),
            ("720", 1280, 720, "60"),
            ("2340x1080@30", 2340, 1080, "30"),
            ("1280x590@30", 1280, 590, "30"),
            ("1920x804@24000/1001", 1920, 804, "24000/1001"),
            ("1280x720@25", 1280, 720, "25"),
            ("1920x1080@60000/2002", 1920, 1080, "30000/1001"),
        ] {
            let (width, height, base) = track_format(input).unwrap();
            assert_eq!((width, height, fps_text(base).as_str()), (w, h, rate));
        }
        assert_eq!(frame_interval("30000/1001").unwrap().ratio(), (1001, 30000));
        for bad in [
            "590",
            "1280x590",
            "1921x1080@30",
            "1920x1079@30",
            "0x0@60",
            "1920x1080@0",
            "1920x1080@30000/0",
            "1920x1080@29.97",
            "1920x1080@2147483648",
            "1920x1080@30/1/2",
        ] {
            assert!(track_format(bad).is_err());
        }
    }
}
