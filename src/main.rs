mod auth;
mod backend;
mod clock;
mod timedated;

use std::{env, error::Error, process::ExitCode};

use backend::{InitSystem, NtpController};
use timedated::Timedated;
use zbus::connection;

const BUS_NAME: &str = "org.freedesktop.timedate1";
const OBJECT_PATH: &str = "/org/freedesktop/timedate1";

#[derive(Debug, Default)]
struct Options {
    check: bool,
    init: Option<InitSystem>,
    service: Option<String>,
}

fn usage() -> &'static str {
    "timedated-shim [--check] [--init auto|dinit|openrc|runit|s6] [--service NAME]\n\
     \n\
     Implements org.freedesktop.timedate1 for non-systemd Linux systems.\n\
     --check only prints the detected backend and does not change the system."
}

fn parse_options() -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--check" => options.check = true,
            "--help" | "-h" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            "--version" | "-V" => {
                println!("timedated-shim {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--init" => {
                let value = args.next().ok_or("--init requires a value")?;
                options.init = if value == "auto" {
                    None
                } else {
                    Some(value.parse()?)
                };
            }
            "--service" => {
                options.service = Some(args.next().ok_or("--service requires a value")?);
            }
            _ => return Err(format!("unknown argument: {arg}\n\n{}", usage())),
        }
    }

    Ok(options)
}

fn print_check(controller: Option<&NtpController>) {
    println!("timedated-shim {}", env!("CARGO_PKG_VERSION"));
    println!("timezone: {}", clock::timezone());
    println!("local RTC: {}", clock::local_rtc());
    println!("RTC time (usec): {}", clock::rtc_time_usec());
    println!("kernel synchronized: {}", clock::ntp_synchronized());

    match controller {
        Some(controller) => {
            println!("init: {}", controller.init());
            println!("NTP service: {}", controller.service());
            match controller.is_enabled() {
                Ok(value) => println!("enabled at boot: {value}"),
                Err(error) => println!("enabled at boot: unknown ({error})"),
            }
            match controller.is_active() {
                Ok(value) => println!("active: {value}"),
                Err(error) => println!("active: unknown ({error})"),
            }
        }
        None => println!("NTP service: not found"),
    }
}

async fn run(options: Options) -> Result<(), Box<dyn Error>> {
    let controller = NtpController::detect(options.init, options.service.as_deref())?;

    if options.check {
        print_check(controller.as_ref());
        return Ok(());
    }

    if unsafe { libc::geteuid() } != 0 {
        return Err("the D-Bus service must run as root (use --check for diagnostics)".into());
    }

    if let Some(controller) = controller.as_ref() {
        eprintln!(
            "timedated-shim: using {} service '{}'",
            controller.init(),
            controller.service()
        );
    } else {
        eprintln!("timedated-shim: no supported NTP service found");
    }

    let _connection = connection::Builder::system()?
        .name(BUS_NAME)?
        .serve_at(OBJECT_PATH, Timedated::new(controller))?
        .build()
        .await?;

    tokio::signal::ctrl_c().await?;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let options = match parse_options() {
        Ok(options) => options,
        Err(error) => {
            eprintln!("timedated-shim: {error}");
            return ExitCode::from(2);
        }
    };

    match run(options).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("timedated-shim: {error}");
            ExitCode::FAILURE
        }
    }
}
