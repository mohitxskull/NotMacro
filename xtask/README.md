# xtask

Workspace helper tasks. Run through the Cargo alias in `.cargo/config.toml`:

```sh
cargo xtask bench-save    # record target/criterion as the baseline
cargo xtask bench-check   # fail on a >15% regression
cargo xtask bench-check --threshold 20
```

## Benchmark baseline

`cargo bench` runs the criterion benchmarks in `crates/engine/benches/` and
`crates/game/benches/`. Criterion writes one `estimates.json` per benchmark
under `target/criterion/`; `bench-save` stores their medians (nanoseconds) in
`xtask/bench-baseline.json`, and `bench-check` fails if any benchmark gets more
than `--threshold` percent slower (default 15, also settable with
`BENCH_MAX_REGRESSION_PERCENT`).

The baseline is committed so regressions are visible in review, but it is
**machine-specific**: the numbers in `xtask/bench-baseline.json` come from one
serial run on `windows-x86_64` and depend on the machine and its load (it was
last refreshed after the 30k-rung/perf wave). **CI must capture its own baseline
on its runner**: comparing an `ubuntu-latest` run against a developer machine's
numbers is meaningless. When the runner image or hardware changes:

```sh
cargo bench
cargo xtask bench-save
```

Run-to-run noise on a shared machine is large (two consecutive local runs moved
`engine.render/build_100k` from 4.48 ms to 3.20 ms and `engine.sim/tick` from
15 ns to 12 ns), so a single >15% delta is a signal to re-run the benchmark, not
proof of a regression. A fresh, serial run against the committed baseline is
what distinguishes noise from a real regression.

Criterion is a dev-dependency only; it never reaches the engine, the game
binary or any consumer of the engine.
