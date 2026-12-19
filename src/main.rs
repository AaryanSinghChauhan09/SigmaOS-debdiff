// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(sigmaos_debdiff::run(&args) as u8)
}
