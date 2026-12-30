mod cli;
mod commands;
mod interrupt;

use std::env;
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    cad2bambu_core::lang::init();
    cad2bambu_core::cad_guard::enable();
    match cli::parse_args(env::args().skip(1)) {
        Ok(cmd) => commands::execute(cmd).await,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}
