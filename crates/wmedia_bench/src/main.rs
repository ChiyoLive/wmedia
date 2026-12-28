//! Command line of the benchmark harness.
#![forbid(unsafe_code)]
use clap::{Parser, Subcommand};
use std::{collections::BTreeMap, io::stdin};
use wmedia_bench::{
    Point, Result, audio, bd_rate, demux, mux,
    video::{dec, enc},
};

/// Benchmark harness of wmedia. Commands name the direction, then the format.
#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    direction: Direction,
}

#[derive(Subcommand)]
enum Direction {
    /// Print the compiler, target, build profile and benchmark features
    BuildInfo,
    /// Drive an encoder
    #[command(subcommand)]
    Enc(Encoder),
    /// Drive a decoder
    #[command(subcommand)]
    Dec(Decoder),
    /// Record a raw stream into a container
    Mux(mux::Run),
    /// Open a media file, seek in it and read it
    Demux(demux::Run),
    /// Extra bitrate for the same quality in percent. Reads
    /// NAME,SIDE,RATE,QUALITY lines from stdin. SIDE is 0 for the reference
    /// and 1 for the candidate
    BdRate,
}

#[derive(Subcommand)]
enum Encoder {
    /// Encoders for H.264
    #[command(subcommand)]
    H264(enc::h264::Command),
    /// Our encoder for AAC-LC
    #[command(subcommand)]
    Aac(audio::enc::aac::Command),
    /// Our encoder for Opus
    #[command(subcommand)]
    Opus(audio::enc::opus::Command),
}

#[derive(Subcommand)]
enum Decoder {
    /// Decoders for H.264
    #[command(subcommand)]
    H264(dec::Command),
    /// Decoders for H.265
    #[command(subcommand)]
    H265(dec::Command),
    /// Our decoder for VP8
    #[command(subcommand)]
    Vp8(dec::Command),
    /// Decoders for VP9
    #[command(subcommand)]
    Vp9(dec::Command),
    /// Decoders for AV1
    #[command(subcommand)]
    Av1(dec::Command),
    /// Our decoder for AAC
    #[command(subcommand)]
    Aac(audio::dec::aac::Command),
    /// Our decoder for Opus
    #[command(subcommand)]
    Opus(audio::dec::opus::Command),
}

fn main() -> Result<()> {
    match Cli::parse().direction {
        Direction::BuildInfo => {
            println!(
                "{} rayon={} residual_stats={}",
                env!("WMEDIA_BUILD"),
                cfg!(feature = "rayon"),
                cfg!(feature = "residual_stats")
            );
            Ok(())
        }
        Direction::Enc(Encoder::H264(command)) => enc::h264::run(command),
        Direction::Enc(Encoder::Aac(command)) => audio::enc::aac::run(&command),
        Direction::Enc(Encoder::Opus(command)) => audio::enc::opus::run(&command),
        Direction::Dec(Decoder::H264(command)) => dec::h264::run(command),
        Direction::Dec(Decoder::H265(command)) => dec::h265::run(command),
        Direction::Dec(Decoder::Vp8(command)) => dec::vp8::run(command),
        Direction::Dec(Decoder::Vp9(command)) => dec::vp9::run(command),
        Direction::Dec(Decoder::Av1(command)) => dec::av1::run(command),
        Direction::Dec(Decoder::Aac(command)) => audio::dec::aac::run(&command),
        Direction::Dec(Decoder::Opus(command)) => audio::dec::opus::run(&command),
        Direction::Mux(run) => mux::run(&run),
        Direction::Demux(run) => demux::run(&run),
        Direction::BdRate => bd_rates(),
    }
}

fn bd_rates() -> Result<()> {
    let mut curves = BTreeMap::<String, [Vec<Point>; 2]>::new();
    for line in stdin().lines() {
        let line = line?;
        let [name, side, rate, quality] = line.split(',').collect::<Vec<_>>()[..] else {
            return Err(format!("expected NAME,SIDE,RATE,QUALITY instead of {line}").into());
        };
        let point = Point {
            rate: rate.parse()?,
            quality: quality.parse()?,
        };
        curves
            .entry(name.into())
            .or_default()
            .get_mut(side.parse::<usize>()?)
            .ok_or("SIDE is 0 or 1")?
            .push(point);
    }
    for (name, [reference, candidate]) in curves {
        match bd_rate(&reference, &candidate) {
            Some(percent) => println!("{name},{percent}"),
            None => println!("{name},n/a"),
        }
    }
    Ok(())
}

#[test]
fn the_command_line_is_consistent() {
    use clap::CommandFactory;
    Cli::command().debug_assert();
}
