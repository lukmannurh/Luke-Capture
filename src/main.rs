#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("Luke Capture: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    #[cfg(windows)]
    {
        luke_capture::app::windows::run(args)
    }
    #[cfg(not(windows))]
    {
        let _ = args;
        Err("Luke Capture adalah aplikasi Windows. Di Linux hanya library dan unit test yang dijalankan.".to_string())
    }
}
