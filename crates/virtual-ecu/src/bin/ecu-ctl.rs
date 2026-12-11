//! ecu-ctl: send one command to a running virtual ECU's control socket.
//!
//!   ecu-ctl [--zone FRONT|REAR | --socket PATH] <command...>
//!
//! Commands (see crates/virtual-ecu/src/control.rs):
//!   ping | list | speed <ECU> <km/h> | fault set <ECU> <CODE> [status-hex] | fault clear <ECU> [CODE]
//!
//! The socket comes from --socket, from --zone (dev stack: $DEV_STACK_RUN/<zone>.ctl, default
//! /tmp/velosovd-m2-live), or from the environment variable SDV_CONTROL_SOCKET.
//! Exit code: 0 for an OK reply, 1 for an ERR reply, 2 for a usage or connection error.

use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    process::ExitCode,
    time::Duration,
};

const USAGE: &str = "usage: ecu-ctl [--zone FRONT|REAR | --socket PATH] <command...>\n\
commands: ping | list | speed <ECU> <km/h> | fault set <ECU> <CODE> [status-hex] | fault clear <ECU> [CODE]";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut socket: Option<String> = None;

    while let Some(first) = args.first() {
        match first.as_str() {
            "--socket" if args.len() >= 2 => {
                socket = Some(args[1].clone());
                args.drain(..2);
            }
            "--zone" if args.len() >= 2 => {
                let run = std::env::var("DEV_STACK_RUN")
                    .unwrap_or_else(|_| "/tmp/velosovd-m2-live".to_string());
                socket = Some(format!("{run}/{}.ctl", args[1].to_ascii_lowercase()));
                args.drain(..2);
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            _ => break,
        }
    }

    let socket = socket
        .or_else(|| std::env::var("SDV_CONTROL_SOCKET").ok())
        .filter(|path| !path.is_empty());
    let (Some(socket), false) = (socket, args.is_empty()) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };

    let result = (|| -> std::io::Result<String> {
        let mut stream = UnixStream::connect(&socket)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        stream.write_all(format!("{}\n", args.join(" ")).as_bytes())?;
        stream.shutdown(Shutdown::Write)?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply)?;
        Ok(reply)
    })();

    match result {
        Ok(reply) => {
            print!("{reply}");
            if reply.starts_with("OK") {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(error) => {
            eprintln!("ecu-ctl: cannot talk to {socket}: {error}");
            ExitCode::from(2)
        }
    }
}
