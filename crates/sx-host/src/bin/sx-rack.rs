//! The home of one chain of plug-ins, for an engine that started it. On Linux
//! its Windows program runs under Wine and has the plug-ins made for Windows.

use std::process::ExitCode;

fn main() -> ExitCode {
    sx_host::run_if_helper().unwrap_or_else(sx_host::run_rack)
}
