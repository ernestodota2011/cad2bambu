mod cli;
mod commands;

use std::env;
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    cad2bambu_core::lang::init();
    match cli::parse_args(env::args().skip(1)) {
        Ok(cmd) => commands::execute(cmd).await,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}
