//! Client side of the virtual ECU control channel (see `crates/virtual-ecu/src/control.rs`).
//!
//! The vehicle panel window uses this crate to read the state of the virtual vehicle and to
//! inject signal values and faults. It is the same channel `ecu-ctl` uses, outside the SOVD
//! API. Everything that builds or reads a command line lives here, so it can be tested
//! without a window.
//!
//! The control protocol is one text line per connection, split at spaces. Every word that
//! goes into a line is checked first, so input from the window cannot add a second command.

use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Serialize;

/// The zones of the virtual vehicle (platform/config/vehicle-topology.toml).
pub const ZONES: [&str; 2] = ["FRONT", "REAR"];
const DEFAULT_RUN_DIR: &str = "/tmp/velosovd-m2-live";
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REPLY: u64 = 64 * 1024;

pub type Result<T> = std::result::Result<T, String>;

/// Directory of the control sockets: `DEV_STACK_RUN` (as in `tools/dev_stack.sh`), else the
/// dev stack default.
pub fn run_dir() -> PathBuf {
    std::env::var_os("DEV_STACK_RUN")
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_RUN_DIR), PathBuf::from)
}

/// `<run dir>/<zone>.ctl`, for a known zone only.
pub fn socket_path(run_dir: &Path, zone: &str) -> Result<PathBuf> {
    if !ZONES.contains(&zone) {
        return Err(format!(
            "unknown zone '{zone}' (zones: {})",
            ZONES.join(", ")
        ));
    }
    Ok(run_dir.join(format!("{}.ctl", zone.to_ascii_lowercase())))
}

/// Send one command line and return the reply text.
pub fn send(socket: &Path, line: &str) -> Result<String> {
    if line.contains('\n') || line.contains('\r') {
        return Err("a command is one line".to_string());
    }
    let mut stream = UnixStream::connect(socket).map_err(|error| {
        format!(
            "cannot reach the control socket {}: {error}",
            socket.display()
        )
    })?;
    let io = |error: std::io::Error| format!("control socket {}: {error}", socket.display());
    stream.set_read_timeout(Some(IO_TIMEOUT)).map_err(io)?;
    stream.set_write_timeout(Some(IO_TIMEOUT)).map_err(io)?;
    stream
        .write_all(format!("{line}\n").as_bytes())
        .map_err(io)?;
    stream.shutdown(Shutdown::Write).map_err(io)?;
    let mut reply = String::new();
    stream
        .take(MAX_REPLY)
        .read_to_string(&mut reply)
        .map_err(io)?;
    Ok(reply)
}

/// Send a command and turn an `ERR ...` reply into an error. Returns the text after `OK`.
pub fn command(socket: &Path, line: &str) -> Result<String> {
    let reply = send(socket, line)?;
    parse_reply(&reply)
}

/// `OK <text>` or `OK\n<lines>` gives the text; `ERR <text>` gives an error.
pub fn parse_reply(reply: &str) -> Result<String> {
    if let Some(rest) = reply.strip_prefix("OK") {
        return Ok(rest.trim_start_matches([' ', '\n']).trim_end().to_string());
    }
    if let Some(rest) = reply.strip_prefix("ERR") {
        return Err(rest.trim().to_string());
    }
    Err(format!("unexpected reply: {}", reply.trim()))
}

// ---- words that go into a command line ----

fn word<'a>(what: &str, value: &'a str, allowed: impl Fn(char) -> bool) -> Result<&'a str> {
    if value.is_empty() || value.len() > 40 || !value.chars().all(allowed) {
        return Err(format!("'{value}' is not a valid {what}"));
    }
    Ok(value)
}

fn name_word<'a>(what: &str, value: &'a str) -> Result<&'a str> {
    word(what, value, |c| {
        c.is_ascii_alphanumeric() || c == '-' || c == '_'
    })
}

pub fn signal_set_line(ecu: &str, signal: &str, value: f64) -> Result<String> {
    if !value.is_finite() {
        return Err("value must be a finite number".to_string());
    }
    Ok(format!(
        "signal set {} {} {value}",
        name_word("ECU id", ecu)?,
        name_word("signal name", signal)?
    ))
}

pub fn fault_set_line(ecu: &str, code: &str, status: Option<u8>) -> Result<String> {
    let code = word("DTC code", code, |c| c.is_ascii_alphanumeric())?;
    let ecu = name_word("ECU id", ecu)?;
    Ok(match status {
        Some(status) => format!("fault set {ecu} {code} 0x{status:02X}"),
        None => format!("fault set {ecu} {code}"),
    })
}

pub fn fault_clear_line(ecu: &str, code: Option<&str>) -> Result<String> {
    let ecu = name_word("ECU id", ecu)?;
    Ok(match code {
        Some(code) => format!(
            "fault clear {ecu} {}",
            word("DTC code", code, |c| c.is_ascii_alphanumeric())?
        ),
        None => format!("fault clear {ecu}"),
    })
}

// ---- reading the state of the vehicle ----

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fault {
    pub code: String,
    /// ISO 14229 status byte.
    pub status: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Signal {
    pub name: String,
    pub did: u16,
    pub value: f64,
    pub unit: String,
    /// Raw bytes as hex digits, for example `82`.
    pub raw: String,
    pub min: f64,
    pub max: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EcuView {
    pub id: String,
    pub faults: Vec<Fault>,
    pub signals: Vec<Signal>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ZoneView {
    pub zone: String,
    pub socket: String,
    pub ecus: Vec<EcuView>,
}

/// Parse the body of a `list` reply: `ECM speed=65 faults=P0128:09,P0171:2F`.
pub fn parse_list(body: &str) -> Result<Vec<(String, Vec<Fault>)>> {
    let mut ecus = Vec::new();
    for line in body.lines().filter(|l| !l.trim().is_empty()) {
        let mut words = line.split_whitespace();
        let id = words.next().ok_or("empty line in list reply")?.to_string();
        let faults_text = words
            .find_map(|w| w.strip_prefix("faults="))
            .ok_or_else(|| format!("no faults= in list line '{line}'"))?;
        let mut faults = Vec::new();
        if faults_text != "-" {
            for item in faults_text.split(',') {
                let (code, status) = item
                    .split_once(':')
                    .ok_or_else(|| format!("bad fault '{item}'"))?;
                faults.push(Fault {
                    code: code.to_string(),
                    status: u8::from_str_radix(status, 16)
                        .map_err(|_| format!("bad fault status '{status}'"))?,
                });
            }
        }
        ecus.push((id, faults));
    }
    Ok(ecus)
}

/// Parse the body of a `signal list` reply:
/// `coolant-temp did=0xF405 value=90 degC raw=0x82 range=-40..215`.
pub fn parse_signal_list(body: &str) -> Result<Vec<Signal>> {
    let mut signals = Vec::new();
    for line in body.lines().filter(|l| !l.trim().is_empty()) {
        if line.trim() == "(no signals)" {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let bad = || format!("bad signal line '{line}'");
        let name = words.first().ok_or_else(bad)?.to_string();
        let did = words
            .iter()
            .find_map(|w| w.strip_prefix("did=0x"))
            .and_then(|d| u16::from_str_radix(d, 16).ok())
            .ok_or_else(bad)?;
        let value_at = words
            .iter()
            .position(|w| w.starts_with("value="))
            .ok_or_else(bad)?;
        let raw_at = words
            .iter()
            .position(|w| w.starts_with("raw="))
            .ok_or_else(bad)?;
        if raw_at <= value_at {
            return Err(bad());
        }
        let value: f64 = words[value_at]["value=".len()..]
            .parse()
            .map_err(|_| bad())?;
        let unit = words[value_at + 1..raw_at].join(" ");
        let raw = words[raw_at]["raw=".len()..]
            .trim_start_matches("0x")
            .to_string();
        let (min, max) = words
            .iter()
            .find_map(|w| w.strip_prefix("range="))
            .and_then(|r| r.split_once(".."))
            .and_then(|(a, b)| Some((a.parse::<f64>().ok()?, b.parse::<f64>().ok()?)))
            .ok_or_else(bad)?;
        signals.push(Signal {
            name,
            did,
            value,
            unit,
            raw,
            min,
            max,
        });
    }
    Ok(signals)
}

/// Read the whole zone: every ECU with its faults and signals.
pub fn zone_view(run_dir: &Path, zone: &str) -> Result<ZoneView> {
    let socket = socket_path(run_dir, zone)?;
    let listed = parse_list(&command(&socket, "list")?)?;
    let mut ecus = Vec::new();
    for (id, faults) in listed {
        let line = format!("signal list {}", name_word("ECU id", &id)?);
        let signals = parse_signal_list(&command(&socket, &line)?)?;
        ecus.push(EcuView {
            id,
            faults,
            signals,
        });
    }
    Ok(ZoneView {
        zone: zone.to_string(),
        socket: socket.display().to_string(),
        ecus,
    })
}

#[cfg(test)]
mod tests {
    use std::{os::unix::net::UnixListener, thread};

    use super::*;

    #[test]
    fn zone_names_a_socket_in_the_run_dir() {
        let dir = Path::new("/run/x");
        assert_eq!(
            socket_path(dir, "FRONT").unwrap(),
            Path::new("/run/x/front.ctl")
        );
        assert_eq!(
            socket_path(dir, "REAR").unwrap(),
            Path::new("/run/x/rear.ctl")
        );
        assert!(
            socket_path(dir, "front").is_err(),
            "zone names are the topology ids"
        );
        assert!(socket_path(dir, "../etc").is_err());
    }

    #[test]
    fn builds_command_lines() {
        assert_eq!(
            signal_set_line("ECM", "coolant-temp", 105.5).unwrap(),
            "signal set ECM coolant-temp 105.5"
        );
        assert_eq!(
            signal_set_line("ECM", "vehicle-speed", 80.0).unwrap(),
            "signal set ECM vehicle-speed 80"
        );
        assert_eq!(
            fault_set_line("ECM", "P0171", Some(0x2F)).unwrap(),
            "fault set ECM P0171 0x2F"
        );
        assert_eq!(
            fault_set_line("ECM", "P0171", None).unwrap(),
            "fault set ECM P0171"
        );
        assert_eq!(
            fault_clear_line("ECM", Some("P0171")).unwrap(),
            "fault clear ECM P0171"
        );
        assert_eq!(fault_clear_line("ECM", None).unwrap(), "fault clear ECM");
    }

    #[test]
    fn refuses_words_that_could_add_a_second_command() {
        for bad in ["", "ECM 1", "ECM\nping", "EC M", "ECM;x", &"A".repeat(41)] {
            assert!(signal_set_line(bad, "a", 1.0).is_err(), "ecu '{bad}'");
            assert!(signal_set_line("ECM", bad, 1.0).is_err(), "signal '{bad}'");
            assert!(fault_clear_line(bad, None).is_err(), "ecu '{bad}'");
        }
        for bad in ["", "P01 28", "P0128\nping", "P0128-1A", "P0 1"] {
            assert!(fault_set_line("ECM", bad, None).is_err(), "code '{bad}'");
            assert!(fault_clear_line("ECM", Some(bad)).is_err(), "code '{bad}'");
        }
        assert!(signal_set_line("ECM", "a", f64::NAN).is_err());
        assert!(signal_set_line("ECM", "a", f64::INFINITY).is_err());
    }

    #[test]
    fn parses_replies() {
        assert_eq!(parse_reply("OK pong\n").unwrap(), "pong");
        assert_eq!(parse_reply("OK\nA\nB\n").unwrap(), "A\nB");
        assert_eq!(parse_reply("ERR no such ECU\n").unwrap_err(), "no such ECU");
        assert!(parse_reply("garbage").is_err());
        assert!(parse_reply("").is_err());
    }

    #[test]
    fn parses_the_list_reply() {
        let body = "DOOR speed=0 faults=-\nECM speed=65 faults=P0128:09,P0171:2F\n";
        let ecus = parse_list(body).unwrap();
        assert_eq!(ecus.len(), 2);
        assert_eq!(ecus[0], ("DOOR".to_string(), vec![]));
        assert_eq!(
            ecus[1].1,
            vec![
                Fault {
                    code: "P0128".into(),
                    status: 0x09
                },
                Fault {
                    code: "P0171".into(),
                    status: 0x2F
                }
            ]
        );
        assert!(parse_list("ECM speed=1").is_err());
        assert!(parse_list("ECM speed=1 faults=P0128").is_err());
        assert!(parse_list("ECM speed=1 faults=P0128:ZZ").is_err());
        assert_eq!(parse_list("").unwrap(), vec![]);
    }

    #[test]
    fn parses_the_signal_list_reply() {
        let body = "vehicle-speed did=0xF40D value=65 km/h raw=0x41 range=0..255\n\
coolant-temp did=0xF405 value=105.5 degC raw=0x92 range=-40..215\n\
engine-rpm did=0xF40C value=800 rpm raw=0x0C80 range=0..16383.75\n\
plain did=0xF500 value=3  raw=0x03 range=0..255\n";
        let signals = parse_signal_list(body).unwrap();
        assert_eq!(signals.len(), 4);
        assert_eq!(
            signals[1],
            Signal {
                name: "coolant-temp".into(),
                did: 0xF405,
                value: 105.5,
                unit: "degC".into(),
                raw: "92".into(),
                min: -40.0,
                max: 215.0
            }
        );
        assert_eq!(signals[2].max, 16383.75);
        assert_eq!(signals[3].unit, "", "a signal may have no unit");
        assert_eq!(parse_signal_list("(no signals)").unwrap(), vec![]);
        assert!(parse_signal_list("x did=0xF4 value=oops raw=0x1 range=0..1").is_err());
        assert!(parse_signal_list("x value=1 raw=0x1 range=0..1").is_err());
    }

    /// A stand-in ECU: answers each connection from a table of (request, reply).
    fn fake_ecu(
        name: &str,
        script: Vec<(&'static str, &'static str)>,
    ) -> (PathBuf, thread::JoinHandle<()>) {
        let dir = std::env::temp_dir().join(format!("vpc-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("front.ctl");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let handle = thread::spawn(move || {
            for (want, reply) in script {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                stream.read_to_string(&mut line).unwrap();
                assert_eq!(line, format!("{want}\n"));
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        (dir, handle)
    }

    #[test]
    fn reads_a_whole_zone_from_the_sockets() {
        let (dir, ecu) = fake_ecu(
            "zone",
            vec![
                (
                    "list",
                    "OK\nDOOR speed=0 faults=-\nECM speed=65 faults=P0128:09\n",
                ),
                (
                    "signal list DOOR",
                    "OK\nvehicle-speed did=0xF40D value=0 km/h raw=0x00 range=0..255\n",
                ),
                (
                    "signal list ECM",
                    "OK\nvehicle-speed did=0xF40D value=65 km/h raw=0x41 range=0..255\n",
                ),
            ],
        );
        let view = zone_view(&dir, "FRONT").unwrap();
        ecu.join().unwrap();
        assert_eq!(view.ecus.len(), 2);
        assert_eq!(view.ecus[1].id, "ECM");
        assert_eq!(view.ecus[1].faults[0].code, "P0128");
        assert_eq!(view.ecus[1].signals[0].value, 65.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_err_reply_becomes_an_error() {
        let (dir, ecu) = fake_ecu(
            "err",
            vec![("fault clear ECM P1", "ERR ECM has no fault P1\n")],
        );
        let socket = socket_path(&dir, "FRONT").unwrap();
        let error = command(&socket, "fault clear ECM P1").unwrap_err();
        ecu.join().unwrap();
        assert_eq!(error, "ECM has no fault P1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_socket_says_where_it_looked() {
        let error = command(Path::new("/nonexistent/front.ctl"), "ping").unwrap_err();
        assert!(error.contains("/nonexistent/front.ctl"), "{error}");
        assert!(send(Path::new("/nonexistent/x"), "a\nb").is_err());
    }
}
