use clap::Parser;
use rustpm::cli::Cli;
use rustpm::commands;
use std::process::ExitCode;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("rustpm: failed to start async runtime: {err}");
            return ExitCode::from(1);
        }
    };

    match runtime.block_on(commands::run(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let code = commands::exit_code(&err);
            eprintln!("rustpm: {err:#}");
            ExitCode::from(code)
        }
    }
}
