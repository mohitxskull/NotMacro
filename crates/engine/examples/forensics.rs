//! Desync forensics CLI.
//!
//! Compares two checksum logs, prints the first divergent tick, and (optionally)
//! delta-debugs a command list with an external checker program.
//!
//! ```sh
//! cargo run -p notmacro-engine --example forensics -- expected.log actual.log
//! cargo run -p notmacro-engine --example forensics -- \
//!     expected.log actual.log --commands commands.txt --checker ./check.sh --json
//! ```
//!
//! Log format: one `tick checksum` pair per line (`checksum` decimal or `0x`
//! hex; `#` starts a comment). The checker is run once per candidate command
//! list, with the candidate on stdin (one command per line), and must exit
//! successfully to mean "still reproduces". Exit code: 0 when the logs agree,
//! 2 when they diverge, 1 on a usage/IO error.

use std::env;
use std::fs;
use std::io::Write as _;
use std::process::{Command, Stdio};

use notmacro_engine::forensics::{parse_checksum_log, Checksum, DesyncReport};

fn main() -> std::process::ExitCode {
    match run() {
        Ok(diverged) => {
            if diverged {
                std::process::ExitCode::from(2)
            } else {
                std::process::ExitCode::SUCCESS
            }
        }
        Err(message) => {
            eprintln!("forensics: {message}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<bool, String> {
    let mut args = env::args().skip(1);
    let expected_path = args.next().ok_or("missing expected checksum log")?;
    let actual_path = args.next().ok_or("missing actual checksum log")?;

    let mut commands_path = None;
    let mut checker = None;
    let mut json = false;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--commands" => commands_path = Some(args.next().ok_or("--commands needs a file")?),
            "--checker" => checker = Some(args.next().ok_or("--checker needs a program")?),
            "--json" => json = true,
            other => return Err(format!("unknown argument {other:?}")),
        }
    }

    let expected = read_log(&expected_path)?;
    let actual = read_log(&actual_path)?;
    let mut report = DesyncReport::new(&expected, &actual);

    if let (Some(path), Some(program)) = (commands_path, checker) {
        let commands = read_commands(&path)?;
        report = report.with_minimisation(&commands, |candidate| {
            reproduces(&program, candidate).unwrap_or(false)
        });
    }

    let rendered = if json {
        report.to_json()
    } else {
        report.to_text()
    };
    println!("{}", rendered.trim_end());
    Ok(report.divergence.is_some())
}

fn read_log(path: &str) -> Result<Vec<Checksum>, String> {
    let source = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    parse_checksum_log(&source).map_err(|error| format!("{path}: {error}"))
}

fn read_commands(path: &str) -> Result<Vec<String>, String> {
    let source = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    Ok(source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect())
}

fn reproduces(program: &str, commands: &[String]) -> Result<bool, String> {
    let mut child = Command::new(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot run checker {program:?}: {error}"))?;
    {
        let stdin = child.stdin.as_mut().ok_or("checker has no stdin")?;
        for command in commands {
            writeln!(stdin, "{command}").map_err(|error| error.to_string())?;
        }
    }
    let status = child.wait().map_err(|error| error.to_string())?;
    Ok(status.success())
}
