//! Open the library preset with the options and workers of this command.
use wmedia::core::{TimeBase, Video};
use wmedia::h264_enc::{EncodingMode, H264Config, H264Encoder, Profile, RateControl};

pub(crate) struct Session {
    pub encoder: H264Encoder,
    #[cfg(not(target_arch = "wasm32"))]
    pub pool: Option<std::sync::Arc<rayon_core::ThreadPool>>,
}

pub(crate) fn open(
    size: Video,
    interval: TimeBase,
    mode: EncodingMode,
    rate: RateControl,
    keyint: u32,
    args: &super::Args,
) -> super::Result<Session> {
    let slices = size
        .height
        .get()
        .div_ceil(16)
        .min(if cfg!(target_arch = "wasm32") {
            1
        } else {
            u32::from(args.slices)
        }) as u8;
    let mut config = H264Config {
        slices,
        keyframe_interval: Some(keyint),
        color: args.color(),
        ..H264Config::preset_with_profile(mode, args.profile().unwrap_or(Profile::High), rate)?
    };
    if args.game_detail() {
        // Preserve persistent detail and favor larger B partitions.
        config.search.game_detail = true;
        config.search.b_prediction.partition_cost = Some(14);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let pool = if slices > 1 {
        let builder = rayon_core::ThreadPoolBuilder::new().num_threads(usize::from(slices));
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let builder = if !args.system_scheduling
            && let Some(mask) = super::hybrid::worker_mask(slices)
        {
            eprintln!("Windows CPU: {slices} slice workers, affinity {mask:#x}");
            builder.start_handler(move |_| super::hybrid::apply(mask))
        } else {
            builder
        };
        let pool = std::sync::Arc::new(builder.build()?);
        config.threads.pool = Some(pool.clone());
        Some(pool)
    } else {
        None
    };
    Ok(Session {
        encoder: H264Encoder::new(config, size, interval, interval)?,
        #[cfg(not(target_arch = "wasm32"))]
        pool,
    })
}
