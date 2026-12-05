//! UsageTime client: watches the focused window and idle state and reports
//! compact activity spans to a UsageTime server.

mod config;
mod configure;
mod net;
mod privacy;
mod tracker;
mod tray;

#[cfg(target_os = "linux")]
mod linux;

use std::path::PathBuf;

pub struct Args {
    pub config: PathBuf,
    pub tray: bool,
}

fn main() {
    let mut args = Args { config: config::default_config_path(), tray: true };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" | "-c" => match it.next() {
                Some(p) => args.config = PathBuf::from(p),
                None => die("--config needs a path"),
            },
            "--no-tray" => args.tray = false,
            "--version" | "-V" => {
                println!("usagetime-client {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!(
                    "usagetime-client {}\n\nTracks the focused window and AFK time and reports it to a UsageTime server.\n\n\
                     USAGE: usagetime-client [--config <path>] [--no-tray]\n\n\
                     Settings live in {} (created on first run).",
                    env!("CARGO_PKG_VERSION"),
                    args.config.display()
                );
                return;
            }
            other => die(&format!("unknown argument: {other} (try --help)")),
        }
    }

    #[cfg(target_os = "linux")]
    if let Err(e) = linux::run(args) {
        die(&e);
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = args;
        die("this platform does not have a window watcher yet; see README for the client protocol");
    }
}

fn die(msg: &str) -> ! {
    eprintln!("usagetime-client: {msg}");
    std::process::exit(1)
}
