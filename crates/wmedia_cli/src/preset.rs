//! Open the library preset with the options and workers of this command.
use wmedia::core::{TimeBase, Video};
use wmedia::h264_enc::{EncodingMode, H264Encoder, RateControl};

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
    let mut enc = H264Encoder::preset(
        mode,
        size,
        interval,
        interval,
        keyint,
        rate,
        slices.try_into()?,
    )?;
    enc.set_color(args.color())?;
    if args.game_detail() {
        // Preserve persistent detail and favor larger B partitions.
        let mut policy = enc.tuning();
        policy.game_detail = true;
        policy.b_prediction.partition_cost = Some(14);
        enc.set_tuning(policy)?;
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
        enc.set_preset_pool(pool.clone())?;
        Some(pool)
    } else {
        None
    };
    Ok(Session {
        encoder: enc,
        #[cfg(not(target_arch = "wasm32"))]
        pool,
    })
}
