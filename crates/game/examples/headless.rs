//! Headless entry point: run the full RTS simulation with no window and no audio.
//!
//! This proves the simulation is independent of graphics/audio (metric 5) and
//! gives the per-system profiler a baseline for "where did the millisecond go"
//! (metric 8). It only touches the library surface, so it never constructs an
//! `Engine`, a GL context or an audio device.
//!
//! ```text
//! cargo run --release --example headless -p notmacro-game -- --ticks 600
//! cargo run --release --example headless -p notmacro-game -- --ticks 600 --seed 7 --units 5000
//! ```
//!
//! CLI: `--ticks N` (default 600), `--seed S` (default 7), `--units N` (extra
//! units, default 0; see `Game::stress_spawn`).

use std::alloc::System;
use std::time::Instant;

use notmacro_engine::mem::{report, scope, TrackingAllocator};
use notmacro_game::world::Game;

#[global_allocator]
static ALLOCATOR: TrackingAllocator<System> = TrackingAllocator::new(System);

/// Parsed command-line configuration.
struct Config {
    ticks: u64,
    seed: u64,
    units: usize,
}

fn main() {
    let config = match parse_args() {
        Ok(config) => config,
        Err(message) => {
            eprintln!("headless: {message}");
            print_usage();
            std::process::exit(2);
        }
    };

    let setup_start = Instant::now();
    let setup_scope = scope("setup");
    let mut game = Game::new(config.seed);
    if config.units > 0 {
        game.stress_spawn(config.units);
    }
    let setup = setup_start.elapsed();
    drop(setup_scope);

    let tick_start = Instant::now();
    let simulate_scope = scope("simulate");
    for _ in 0..config.ticks {
        game.tick();
    }
    let elapsed = tick_start.elapsed();
    drop(simulate_scope);

    let seconds = elapsed.as_secs_f64();
    let ticks_per_sec = if seconds > 0.0 {
        config.ticks as f64 / seconds
    } else {
        f64::INFINITY
    };

    println!("NotMacro headless run (no window, no audio)");
    println!(
        "seed {:>20}  units {:>8}  ticks {:>8}",
        config.seed,
        game.unit_count(),
        config.ticks
    );
    println!(
        "setup {:>12.3} ms  simulate {:>12.3} ms  {:>12.1} ticks/s",
        setup.as_secs_f64() * 1e3,
        seconds * 1e3,
        ticks_per_sec,
    );
    println!("final checksum {:#018x}", game.checksum());
    println!();
    println!("per-system profile (sorted by total time)");
    println!(
        "{:<20} {:>10} {:>14} {:>14}",
        "system", "calls", "total ms", "max ms"
    );
    for sample in game.profiler().report() {
        println!(
            "{:<20} {:>10} {:>14.3} {:>14.3}",
            sample.name,
            sample.calls,
            sample.total_ns as f64 / 1e6,
            sample.max_ns as f64 / 1e6,
        );
    }

    let memory = report();
    println!();
    println!("memory attribution (sorted by bytes)");
    println!("{:<20} {:>10} {:>14}", "scope", "allocs", "bytes");
    for line in &memory.scopes {
        println!(
            "{:<20} {:>10} {:>14}",
            line.name, line.allocations, line.bytes
        );
    }
    println!(
        "totals: {} allocs, {} deallocs, {} bytes allocated, {} peak live",
        memory.counters.allocations,
        memory.counters.deallocations,
        memory.counters.bytes_allocated,
        memory.counters.peak_bytes,
    );
}

fn print_usage() {
    println!("Usage: headless [--ticks N] [--seed S] [--units N]");
    println!("  --ticks N   simulation ticks to run (default 600)");
    println!("  --seed S    world seed (default 7)");
    println!("  --units N   extra units to spawn before ticking (default 0)");
}

fn parse_args() -> Result<Config, String> {
    let mut config = Config {
        ticks: 600,
        seed: 7,
        units: 0,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ticks" => config.ticks = parse_value(&mut args, "--ticks")?,
            "--seed" => config.seed = parse_value(&mut args, "--seed")?,
            "--units" => config.units = parse_value(&mut args, "--units")?,
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(config)
}

/// Parses the next argument with the generic `FromStr` implementation.
fn parse_value<T: std::str::FromStr>(
    args: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<T, String>
where
    T::Err: std::fmt::Display,
{
    let value = args
        .next()
        .ok_or_else(|| format!("{flag} requires a value"))?;
    value
        .parse()
        .map_err(|error| format!("invalid value for {flag}: {value} ({error})"))
}
