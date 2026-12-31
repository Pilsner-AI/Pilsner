use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    match (args.next(), args.next()) {
        (None, None) => run_adapter(),
        (Some(flag), None) if flag == "--version" || flag == "-V" => {
            println!("pilsner-debug-worker {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("usage: pilsner-debug-worker [--version]");
            ExitCode::FAILURE
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn run_adapter() -> ExitCode {
    pilsner_runtime::worker::native_debug_worker_main()
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn run_adapter() -> ExitCode {
    eprintln!("the native debug worker requires Linux x86-64");
    ExitCode::FAILURE
}
