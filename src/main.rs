use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use http_server_rust::{server, sys};

fn usage(prog: &str) {
    eprintln!(
        "Usage: {prog} [-p port] [-r root] [-t timeout_seconds]\n  \
         -p  port to listen on (default 8080)\n  \
         -r  directory to serve (default: current directory)\n  \
         -t  close idle connections after this many seconds (default 10)"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let mut port: u16 = 8080;
    let mut root = PathBuf::from(".");
    let mut timeout: u64 = 10;

    let mut i = 1;
    while i < args.len() {
        let value = args.get(i + 1);
        match (args[i].as_str(), value) {
            ("-p", Some(v)) => match v.parse() {
                Ok(p) => port = p,
                Err(_) => {
                    eprintln!("invalid port: {v}");
                    return ExitCode::FAILURE;
                }
            },
            ("-r", Some(v)) => root = PathBuf::from(v),
            ("-t", Some(v)) => match v.parse() {
                Ok(t) if (1..=3600).contains(&t) => timeout = t,
                _ => {
                    eprintln!("invalid timeout: {v}");
                    return ExitCode::FAILURE;
                }
            },
            ("-h", _) => {
                usage(&args[0]);
                return ExitCode::SUCCESS;
            }
            _ => {
                usage(&args[0]);
                return ExitCode::FAILURE;
            }
        }
        i += 2;
    }

    // Resolve the root once: every served path is checked against it.
    let root = match std::fs::canonicalize(&root) {
        Ok(r) if r.is_dir() => r,
        _ => {
            eprintln!("not a directory: {}", root.display());
            return ExitCode::FAILURE;
        }
    };

    // The Rust runtime already ignores SIGPIPE, so writing to a client that
    // has gone away returns an error instead of killing the process.
    if let Err(e) = sys::install_stop_handler() {
        eprintln!("signal: {e}");
        return ExitCode::FAILURE;
    }
    let config = server::Config {
        port,
        root,
        timeout: Duration::from_secs(timeout),
    };
    match server::run(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("server: {e}");
            ExitCode::FAILURE
        }
    }
}
