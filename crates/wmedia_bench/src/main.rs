//! Command line of the benchmark harness.
#![forbid(unsafe_code)]
use clap::{Parser, Subcommand};
use wmedia_bench::{
    Result,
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
    /// Drive an encoder
    #[command(subcommand)]
    Enc(Encoder),
    /// Drive a decoder
    #[command(subcommand)]
    Dec(Decoder),
}

#[derive(Subcommand)]
enum Encoder {
    /// Software encoder for H.264
    #[command(subcommand)]
    H264(enc::h264::Command),
}

#[derive(Subcommand)]
enum Decoder {
    /// Software decoder for H.264
    #[command(subcommand)]
    H264(dec::Command),
}

fn main() -> Result<()> {
    match Cli::parse().direction {
        Direction::Enc(Encoder::H264(command)) => enc::h264::run(command),
        Direction::Dec(Decoder::H264(command)) => dec::h264::run(command),
    }
}

#[test]
fn the_command_line_is_consistent() {
    use clap::CommandFactory;
    Cli::command().debug_assert();
}
