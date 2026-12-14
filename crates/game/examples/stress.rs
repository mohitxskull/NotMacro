//! Scale stress: spawn many entities, tick them, and report throughput.
//!
//! Measures metric 1 ("simulate 100,000 entities efficiently") and gives a
//! first look at how cost scales with entity count (metric 4's parallel half is
//! covered by the determinism soak; this reports the single-thread ceiling).
//!
//! ```text
//! cargo run --release --example stress -p notmacro-game -- --units 100000 --ticks 5
//! ```
//!
//! Defaults are deliberately small so a debug run finishes; use `--release`
//! and raise `--units` to find where the engine saturates.

use std::time::Instant;

use notmacro_game::world::Game;

struct Config {
    units: usize,
    ticks: u64,
    seed: u64,
}

fn main() {
    let config = match parse_args() {
        Ok(config) => config,
        Err(message) => {
            eprintln!("stress: {message}");
            print_usage();
            std::process::exit(2);
        }
    };

    let spawn_start = Instant::now();
    let mut game = Game::new(config.seed);
    let baseline = game.unit_count();
    game.stress_spawn(config.units);
    let spawn = spawn_start.elapsed();
    let units = game.unit_count();

    // First tick builds the spatial grid, flow fields and fog from the dense
    // world; measuring it separately keeps steady-state numbers honest.
    let first_start = Instant::now();
    game.tick();
    let first = first_start.elapsed();

    let steady_start = Instant::now();
    for _ in 1..config.ticks {
        game.tick();
    }
    let steady_ticks = config.ticks.saturating_sub(1);
    let steady = steady_start.elapsed();

    let steady_seconds = steady.as_secs_f64();
    let ms_per_tick = if steady_ticks > 0 {
        steady_seconds * 1e3 / steady_ticks as f64
    } else {
        0.0
    };
    let entities_per_sec = if steady_seconds > 0.0 {
        units as f64 * steady_ticks as f64 / steady_seconds
    } else {
        f64::INFINITY
    };

    println!("NotMacro scale stress");
    println!(
        "seed {:>20}  baseline units {:>8}  spawned {:>8}  total {:>8}",
        config.seed, baseline, config.units, units
    );
    println!("spawn+setup {:>12.3} ms", spawn.as_secs_f64() * 1e3);
    println!("first tick  {:>12.3} ms", first.as_secs_f64() * 1e3);
    println!(
        "steady      {:>12.3} ms/tick over {} ticks  ({:.0} entities/s)",
        ms_per_tick, steady_ticks, entities_per_sec
    );
    println!("final checksum {:#018x}", game.checksum());
}

fn print_usage() {
    println!("Usage: stress [--units N] [--ticks N] [--seed S]");
    println!("  --units N   extra units to spawn (default 10000)");
    println!("  --ticks N   ticks to run after spawning (default 10)");
    println!("  --seed S    world seed (default 7)");
}

fn parse_args() -> Result<Config, String> {
    let mut config = Config {
        units: 10_000,
        ticks: 10,
        seed: 7,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--units" => config.units = parse_value(&mut args, "--units")?,
            "--ticks" => config.ticks = parse_value(&mut args, "--ticks")?,
            "--seed" => config.seed = parse_value(&mut args, "--seed")?,
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if config.ticks == 0 {
        return Err("--ticks must be at least 1".to_string());
    }
    Ok(config)
}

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
