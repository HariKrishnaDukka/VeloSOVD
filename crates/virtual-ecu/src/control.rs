//! Scriptable control channel of the virtual ECU (project rule: SIL).
//!
//! A local Unix socket, outside the SOVD API: a test script or the `ecu-ctl` tool can set
//! or clear a fault and change the vehicle speed while the ECU runs. Think of it as the
//! debug UART of a real ECU. `sovd-server` has no such code in any build.
//!
//! The channel only exists when `SDV_CONTROL_SOCKET` names a path. The socket file is
//! mode 0600, so only its owner can use it; there is no other authentication.
//!
//! Protocol: one text line per connection, one reply. The reply starts with `OK` or `ERR`.
//!
//! ```text
//! ping
//! list                                  speed and faults of every ECU in this zone
//! signal list <ECU>                     the signals of the ECU with value, raw bytes, range
//! signal set <ECU> <name> <value>       physical value, e.g. signal set ECM coolant-temp 105.5
//! signal raw <ECU> <DID> <hex-bytes>    raw bytes, e.g. signal raw ECM 0xF405 0x91
//! speed <ECU> <km/h>                    short for: signal set <ECU> vehicle-speed <km/h>
//! fault set <ECU> <CODE> [status-hex]   e.g. fault set ECM P0171 0x2F   (default status 0x09)
//! fault clear <ECU> [CODE]              one fault, or all faults of the ECU
//! ```
//!
//! The signals (names, DIDs, scaling, ranges) come from `ecu-signals.toml`; see `signals.rs`.

use std::{
    collections::HashMap,
    io,
    os::unix::fs::{FileTypeExt, PermissionsExt},
    path::Path,
    sync::{Arc, PoisonError},
    time::Duration,
};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
};
use uds_protocol::{DidStore, DtcEntry, set_did_data};

use crate::{EcuRegistry, VEHICLE_SPEED_SIGNAL, dtc_code_to_u24, signals::SignalDef};

/// ECU id -> the DID table of that ECU's UDS server.
pub type DidStores = Arc<HashMap<String, DidStore>>;
/// ECU id -> the signals of that ECU.
pub type SignalTables = Arc<HashMap<String, Vec<SignalDef>>>;

/// Everything the control channel works on. Cloning shares the same state.
#[derive(Clone)]
pub struct ControlState {
    pub registry: EcuRegistry,
    pub dids: DidStores,
    pub signals: SignalTables,
}

/// A command line longer than this is refused.
const MAX_LINE: u64 = 256;
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);
const DRAIN_LIMIT: u64 = 64 * 1024;
const DEFAULT_FAULT_STATUS: u8 = 0x09;

/// Bind the control socket. A stale socket file from an earlier run is replaced; any other
/// kind of file at that path is left alone and reported as an error.
pub fn bind(path: &Path) -> io::Result<UnixListener> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_socket() {
            std::fs::remove_file(path)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "path exists and is not a socket",
            ));
        }
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Accept connections until the task is aborted.
pub async fn serve(listener: UnixListener, state: ControlState) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let state = state.clone();
                tokio::spawn(async move {
                    if let Err(error) = handle_connection(stream, state).await {
                        eprintln!("[CONTROL] connection error: {error}");
                    }
                });
            }
            Err(error) => {
                eprintln!("[CONTROL] accept failed: {error}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

async fn handle_connection(stream: UnixStream, state: ControlState) -> io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half.take(MAX_LINE + 1));
    let mut line = String::new();
    let mut too_long = false;

    let reply = match tokio::time::timeout(READ_TIMEOUT, reader.read_line(&mut line)).await {
        Err(_) => "ERR timeout waiting for a command line\n".to_string(),
        Ok(Err(error)) => format!("ERR cannot read the command: {error}\n"),
        Ok(Ok(_)) if line.len() as u64 > MAX_LINE => {
            too_long = true;
            "ERR command line too long\n".to_string()
        }
        Ok(Ok(_)) => execute(&line, &state).await,
    };

    write_half.write_all(reply.as_bytes()).await?;

    if too_long {
        // Read and drop what is left of the oversized input. Closing with unread data would
        // reset the connection and the sender could lose the reply.
        let rest = reader.into_inner().into_inner();
        let _ = tokio::time::timeout(
            DRAIN_TIMEOUT,
            tokio::io::copy(&mut rest.take(DRAIN_LIMIT), &mut tokio::io::sink()),
        )
        .await;
    }
    write_half.shutdown().await
}

/// Run one command line and return the reply text (ends with a newline).
pub async fn execute(line: &str, state: &ControlState) -> String {
    let registry = &state.registry;
    let words: Vec<&str> = line.split_whitespace().collect();
    let result = match words.as_slice() {
        ["ping"] => Ok("pong".to_string()),
        ["list"] => return format!("OK\n{}\n", list(registry).await),
        ["signal", "list", ecu] => return signal_list(state, ecu).await,
        ["signal", "set", ecu, name, value] => signal_set(state, ecu, name, value).await,
        ["signal", "raw", ecu, did, bytes] => signal_raw(state, ecu, did, bytes).await,
        ["speed", ecu, value] => signal_set(state, ecu, VEHICLE_SPEED_SIGNAL, value).await,
        ["fault", "set", ecu, code] => fault_set(registry, ecu, code, None).await,
        ["fault", "set", ecu, code, status] => fault_set(registry, ecu, code, Some(status)).await,
        ["fault", "clear", ecu] => fault_clear(registry, ecu, None).await,
        ["fault", "clear", ecu, code] => fault_clear(registry, ecu, Some(code)).await,
        [] => Err("empty command".to_string()),
        _ => Err("unknown command or wrong arguments; commands: ping, list, \
signal list <ECU>, signal set <ECU> <name> <value>, signal raw <ECU> <DID> <hex-bytes>, \
speed <ECU> <km/h>, fault set <ECU> <CODE> [status-hex], fault clear <ECU> [CODE]"
            .to_string()),
    };
    match result {
        Ok(text) => format!("OK {text}\n"),
        Err(text) => format!("ERR {text}\n"),
    }
}

async fn list(registry: &EcuRegistry) -> String {
    let ecus = registry.read().await;
    let mut ids: Vec<&String> = ecus.keys().collect();
    ids.sort();
    let mut out = Vec::new();
    for id in ids {
        let state = &ecus[id];
        let faults = state.dtcs.lock().unwrap_or_else(PoisonError::into_inner);
        let faults: Vec<String> = faults
            .iter()
            .map(|f| format!("{}:{:02X}", f.code, f.status))
            .collect();
        out.push(format!(
            "{id} speed={} faults={}",
            state.speed,
            if faults.is_empty() {
                "-".to_string()
            } else {
                faults.join(",")
            }
        ));
    }
    out.join("\n")
}

fn ecu_signals<'a>(state: &'a ControlState, ecu: &str) -> Result<&'a [SignalDef], String> {
    state
        .signals
        .get(ecu)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("unknown ECU '{ecu}'"))
}

fn find_signal<'a>(
    signals: &'a [SignalDef],
    ecu: &str,
    name: &str,
) -> Result<&'a SignalDef, String> {
    signals.iter().find(|s| s.name == name).ok_or_else(|| {
        let names: Vec<&str> = signals.iter().map(|s| s.name.as_str()).collect();
        format!(
            "ECU {ecu} has no signal '{name}' (signals: {})",
            if names.is_empty() {
                "none".to_string()
            } else {
                names.join(", ")
            }
        )
    })
}

async fn signal_list(state: &ControlState, ecu: &str) -> String {
    let signals = match ecu_signals(state, ecu) {
        Ok(signals) => signals,
        Err(error) => return format!("ERR {error}\n"),
    };
    let ecus = state.registry.read().await;
    let values = ecus.get(ecu).map(|e| &e.values);
    let store = state.dids.get(ecu);
    let mut out = Vec::new();
    for signal in signals {
        let raw = store
            .and_then(|s| {
                s.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(&signal.did)
                    .map(|entry| entry.data.clone())
            })
            .map(|data| data.iter().map(|b| format!("{b:02X}")).collect::<String>())
            .unwrap_or_else(|| "?".to_string());
        let value = values
            .and_then(|v| v.get(&signal.name))
            .map_or("?".to_string(), |v| v.to_string());
        out.push(format!(
            "{} did=0x{:04X} value={value} {} raw=0x{raw} range={}..{}",
            signal.name, signal.did, signal.unit, signal.min, signal.max
        ));
    }
    if out.is_empty() {
        out.push("(no signals)".to_string());
    }
    format!("OK\n{}\n", out.join("\n"))
}

/// Write the raw bytes into the ECU's DID table and remember the physical value.
async fn apply_signal(
    state: &ControlState,
    ecu: &str,
    signal: &SignalDef,
    raw: Vec<u8>,
    value: f64,
) -> Result<String, String> {
    let store = state
        .dids
        .get(ecu)
        .ok_or_else(|| format!("unknown ECU '{ecu}'"))?;
    let mut ecus = state.registry.write().await;
    let ecu_state = ecus
        .get_mut(ecu)
        .ok_or_else(|| format!("unknown ECU '{ecu}'"))?;
    let hex: String = raw.iter().map(|b| format!("{b:02X}")).collect();
    if !set_did_data(store, signal.did, raw) {
        return Err(format!(
            "DID 0x{:04X} is not registered on this ECU",
            signal.did
        ));
    }
    ecu_state.values.insert(signal.name.clone(), value);
    if signal.name == VEHICLE_SPEED_SIGNAL {
        ecu_state.speed = value;
    }
    Ok(format!(
        "{ecu} {}={value} {} (DID 0x{:04X} raw 0x{hex})",
        signal.name, signal.unit, signal.did
    ))
}

async fn signal_set(
    state: &ControlState,
    ecu: &str,
    name: &str,
    value: &str,
) -> Result<String, String> {
    let signal = find_signal(ecu_signals(state, ecu)?, ecu, name)?;
    let value: f64 = value
        .parse()
        .map_err(|_| format!("'{value}' is not a number"))?;
    let raw = signal.encode(value)?;
    apply_signal(state, ecu, signal, raw, value).await
}

async fn signal_raw(
    state: &ControlState,
    ecu: &str,
    did: &str,
    bytes: &str,
) -> Result<String, String> {
    let signals = ecu_signals(state, ecu)?;
    let did_digits = did
        .strip_prefix("0x")
        .or_else(|| did.strip_prefix("0X"))
        .unwrap_or(did);
    let did_value = u16::from_str_radix(did_digits, 16)
        .map_err(|_| format!("'{did}' is not a hex DID like 0xF405"))?;
    let signal = signals
        .iter()
        .find(|s| s.did == did_value)
        .ok_or_else(|| format!("DID 0x{did_value:04X} is not a signal of ECU {ecu}"))?;
    let digits = bytes
        .strip_prefix("0x")
        .or_else(|| bytes.strip_prefix("0X"))
        .unwrap_or(bytes);
    if digits.len() != signal.bytes * 2 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "signal '{}' needs {} byte(s) as {} hex digits",
            signal.name,
            signal.bytes,
            signal.bytes * 2
        ));
    }
    let raw: Vec<u8> = (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).expect("checked hex digits"))
        .collect();
    let value = signal.decode(&raw);
    apply_signal(state, ecu, signal, raw, value).await
}

async fn fault_set(
    registry: &EcuRegistry,
    ecu: &str,
    code: &str,
    status: Option<&str>,
) -> Result<String, String> {
    let code = code.to_ascii_uppercase();
    let dtc = dtc_code_to_u24(&code).ok_or_else(|| {
        format!("'{code}' is not a DTC code like P0128 (P, C, B or U, then 4 digits)")
    })?;
    let status = match status {
        None => DEFAULT_FAULT_STATUS,
        Some(text) => {
            let digits = text
                .strip_prefix("0x")
                .or_else(|| text.strip_prefix("0X"))
                .unwrap_or(text);
            u8::from_str_radix(digits, 16)
                .map_err(|_| format!("'{text}' is not a hex status byte (00 to FF)"))?
        }
    };

    let ecus = registry.read().await;
    let state = ecus
        .get(ecu)
        .ok_or_else(|| format!("unknown ECU '{ecu}'"))?;
    let mut faults = state.dtcs.lock().unwrap_or_else(PoisonError::into_inner);
    match faults.iter_mut().find(|f| f.dtc == dtc) {
        Some(existing) => existing.status = status,
        None => faults.push(DtcEntry {
            dtc,
            code: code.clone(),
            description: "Set through the ECU control channel".to_string(),
            status,
        }),
    }
    Ok(format!("{ecu} fault {code} status=0x{status:02X}"))
}

async fn fault_clear(
    registry: &EcuRegistry,
    ecu: &str,
    code: Option<&str>,
) -> Result<String, String> {
    let ecus = registry.read().await;
    let state = ecus
        .get(ecu)
        .ok_or_else(|| format!("unknown ECU '{ecu}'"))?;
    let mut faults = state.dtcs.lock().unwrap_or_else(PoisonError::into_inner);
    match code {
        None => {
            let count = faults.len();
            faults.clear();
            Ok(format!("{ecu} cleared {count} fault(s)"))
        }
        Some(code) => {
            let code = code.to_ascii_uppercase();
            let before = faults.len();
            faults.retain(|f| f.code != code);
            if faults.len() == before {
                Err(format!("{ecu} has no fault {code}"))
            } else {
                Ok(format!("{ecu} cleared fault {code}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tokio::sync::RwLock;

    use super::*;
    use crate::{EcuState, make_ecu, make_uds_server_with_signals, signals};

    const TABLE: &str = r#"
[[ecu.ECM.signal]]
name = "vehicle-speed"
did = 0xF40D
bytes = 1
unit = "km/h"
initial = 65.0

[[ecu.ECM.signal]]
name = "coolant-temp"
did = 0xF405
bytes = 1
offset = -40.0
unit = "degC"
initial = 90.0

[[ecu.ECM.signal]]
name = "engine-rpm"
did = 0xF40C
bytes = 2
scale = 0.25
unit = "rpm"
initial = 800.0
sessions = ["extended"]
"#;

    /// ECM (fault P0128, three signals) with a real UDS server whose DID table is shared.
    fn setup() -> (ControlState, uds_protocol::UdsServer) {
        let table = signals::parse(TABLE).unwrap().ecus.remove("ECM").unwrap();
        let mut ecm: EcuState = make_ecu(
            "ECM",
            "Engine",
            "powertrain",
            65.0,
            Some(("P0128", "Coolant thermostat temperature below threshold")),
        );
        for signal in &table.signals {
            ecm.values.insert(signal.name.clone(), signal.initial);
        }
        let server = make_uds_server_with_signals("ECM", Arc::clone(&ecm.dtcs), &table.signals);
        let mut stores = HashMap::new();
        stores.insert("ECM".to_string(), server.did_store());
        let mut tables = HashMap::new();
        tables.insert("ECM".to_string(), table.signals);
        let mut ecus = HashMap::new();
        ecus.insert("ECM".to_string(), ecm);
        let state = ControlState {
            registry: Arc::new(RwLock::new(ecus)),
            dids: Arc::new(stores),
            signals: Arc::new(tables),
        };
        (state, server)
    }

    fn temp_socket(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("velosovd-{name}-{}.ctl", std::process::id()))
    }

    #[tokio::test]
    async fn speed_change_shows_in_uds_and_in_the_http_state() {
        let (state, mut server) = setup();
        assert_eq!(
            server.process_request(&[0x22, 0xF4, 0x0D]),
            Some(vec![0x62, 0xF4, 0x0D, 65])
        );

        let reply = execute("speed ECM 80.4\n", &state).await;
        assert!(reply.starts_with("OK "), "{reply}");

        assert_eq!(
            server.process_request(&[0x22, 0xF4, 0x0D]),
            Some(vec![0x62, 0xF4, 0x0D, 80])
        );
        let ecus = state.registry.read().await;
        assert_eq!(ecus["ECM"].speed, 80.4);
        assert_eq!(ecus["ECM"].values["vehicle-speed"], 80.4);
    }

    #[tokio::test]
    async fn any_configured_signal_can_be_set_by_name() {
        let (state, mut server) = setup();

        let reply = execute("signal set ECM coolant-temp 105.5", &state).await;
        assert!(reply.starts_with("OK "), "{reply}");
        // (105.5 + 40) / 1.0 = 145.5, rounded to 146
        assert_eq!(
            server.process_request(&[0x22, 0xF4, 0x05]),
            Some(vec![0x62, 0xF4, 0x05, 146])
        );
        assert_eq!(
            state.registry.read().await["ECM"].values["coolant-temp"],
            105.5
        );
        // speed is not touched
        assert_eq!(state.registry.read().await["ECM"].speed, 65.0);
    }

    #[tokio::test]
    async fn two_byte_signal_uses_scale_and_its_own_sessions() {
        let (state, mut server) = setup();

        // engine-rpm is extended-session only
        assert_eq!(
            server.process_request(&[0x22, 0xF4, 0x0C]),
            Some(vec![0x7F, 0x22, 0x31])
        );
        let reply = execute("signal set ECM engine-rpm 3000", &state).await;
        assert!(reply.starts_with("OK "), "{reply}");
        server.process_request(&[0x10, 0x03]);
        // 3000 / 0.25 = 12000 = 0x2EE0
        assert_eq!(
            server.process_request(&[0x22, 0xF4, 0x0C]),
            Some(vec![0x62, 0xF4, 0x0C, 0x2E, 0xE0])
        );
    }

    #[tokio::test]
    async fn raw_bytes_set_the_value_too() {
        let (state, mut server) = setup();

        let reply = execute("signal raw ECM 0xF405 0x91", &state).await;
        assert!(reply.starts_with("OK "), "{reply}");
        assert_eq!(
            server.process_request(&[0x22, 0xF4, 0x05]),
            Some(vec![0x62, 0xF4, 0x05, 0x91])
        );
        // 0x91 = 145; 145 - 40 = 105 degC
        assert_eq!(
            state.registry.read().await["ECM"].values["coolant-temp"],
            105.0
        );

        let reply = execute("signal raw ECM F40C 2EE0", &state).await;
        assert!(reply.starts_with("OK "), "{reply}");
        assert_eq!(
            state.registry.read().await["ECM"].values["engine-rpm"],
            3000.0
        );
    }

    #[tokio::test]
    async fn signal_list_shows_value_raw_and_range() {
        let (state, _server) = setup();
        let reply = execute("signal list ECM", &state).await;
        assert_eq!(
            reply,
            "OK\n\
vehicle-speed did=0xF40D value=65 km/h raw=0x41 range=0..255\n\
coolant-temp did=0xF405 value=90 degC raw=0x82 range=-40..215\n\
engine-rpm did=0xF40C value=800 rpm raw=0x0C80 range=0..16383.75\n"
        );
    }

    #[tokio::test]
    async fn fault_set_and_clear_show_in_uds() {
        let (state, mut server) = setup();

        let reply = execute("fault set ECM p0171 0x2F", &state).await;
        assert!(reply.starts_with("OK "), "{reply}");
        let answer = server.process_request(&[0x19, 0x02, 0xFF]).unwrap();
        assert!(
            answer.windows(4).any(|w| w == [0x01, 0x71, 0x00, 0x2F]),
            "{answer:02X?}"
        );
        assert!(
            answer.windows(4).any(|w| w == [0x01, 0x28, 0x00, 0x09]),
            "the original fault must still be there: {answer:02X?}"
        );

        // Same code again changes the status; it does not add a second entry.
        execute("fault set ECM P0171 08", &state).await;
        assert_eq!(
            state.registry.read().await["ECM"]
                .dtcs
                .lock()
                .unwrap()
                .len(),
            2
        );

        let reply = execute("fault clear ECM P0171", &state).await;
        assert!(reply.starts_with("OK "), "{reply}");
        let reply = execute("fault clear ECM P0171", &state).await;
        assert!(reply.starts_with("ERR "), "{reply}");

        let reply = execute("fault clear ECM", &state).await;
        assert_eq!(reply, "OK ECM cleared 1 fault(s)\n");
        assert_eq!(
            server.process_request(&[0x19, 0x02, 0xFF]).unwrap().len(),
            3,
            "no DTC records left"
        );
    }

    #[tokio::test]
    async fn list_shows_speed_and_faults() {
        let (state, _server) = setup();
        let reply = execute("list", &state).await;
        assert_eq!(reply, "OK\nECM speed=65 faults=P0128:09\n");
    }

    #[tokio::test]
    async fn refuses_bad_input() {
        let (state, _server) = setup();
        for line in [
            "",
            "nonsense",
            "speed ECM",
            "speed ECM fast",
            "speed ECM 300",
            "speed ECM -1",
            "speed ECM nan",
            "speed XXX 10",
            "signal set ECM no-such-signal 1",
            "signal set ECM coolant-temp 216",
            "signal set ECM coolant-temp -41",
            "signal set ECM coolant-temp hot",
            "signal set XXX coolant-temp 1",
            "signal list XXX",
            "signal raw ECM 0xF405 0x9",
            "signal raw ECM 0xF405 0x9100",
            "signal raw ECM 0xF405 0xZZ",
            "signal raw ECM 0xF190 0x91",
            "signal raw ECM XYZ 0x91",
            "fault set ECM P12",
            "fault set ECM Z0128",
            "fault set ECM P0171 GG",
            "fault set XXX P0171",
            "fault clear XXX",
        ] {
            let reply = execute(line, &state).await;
            assert!(reply.starts_with("ERR "), "'{line}' gave {reply}");
        }
        // nothing changed
        let ecus = state.registry.read().await;
        assert_eq!(ecus["ECM"].speed, 65.0);
        assert_eq!(ecus["ECM"].values["coolant-temp"], 90.0);
        assert_eq!(ecus["ECM"].dtcs.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn socket_round_trip_with_private_permissions() {
        let (state, _server) = setup();
        let path = temp_socket("roundtrip");

        // A stale socket file from an earlier run is replaced.
        drop(UnixListener::bind(&path).unwrap());
        let listener = bind(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let task = tokio::spawn(serve(listener, state));

        let mut stream = UnixStream::connect(&path).await.unwrap();
        stream.write_all(b"ping\n").await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        assert_eq!(reply, "OK pong\n");

        let mut stream = UnixStream::connect(&path).await.unwrap();
        stream.write_all(&[b'x'; 400]).await.unwrap();
        stream.write_all(b"\n").await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("ERR command line too long"), "{reply}");

        task.abort();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bind_refuses_a_path_that_is_not_a_socket() {
        let path = temp_socket("regular-file");
        std::fs::write(&path, b"data").unwrap();
        assert!(bind(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"data");
        let _ = std::fs::remove_file(&path);
    }
}
