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
//! list
//! speed <ECU> <km/h>                    0 to 255
//! fault set <ECU> <CODE> [status-hex]   e.g. fault set ECM P0171 0x2F   (default status 0x09)
//! fault clear <ECU> [CODE]              one fault, or all faults of the ECU
//! ```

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

use crate::{DID_VEHICLE_SPEED, EcuRegistry, dtc_code_to_u24, speed_did_value};

/// ECU id -> the DID table of that ECU's UDS server.
pub type DidStores = Arc<HashMap<String, DidStore>>;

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
pub async fn serve(listener: UnixListener, registry: EcuRegistry, dids: DidStores) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let registry = registry.clone();
                let dids = Arc::clone(&dids);
                tokio::spawn(async move {
                    if let Err(error) = handle_connection(stream, registry, dids).await {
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

async fn handle_connection(
    stream: UnixStream,
    registry: EcuRegistry,
    dids: DidStores,
) -> io::Result<()> {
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
        Ok(Ok(_)) => execute(&line, &registry, &dids).await,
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
pub async fn execute(line: &str, registry: &EcuRegistry, dids: &DidStores) -> String {
    let words: Vec<&str> = line.split_whitespace().collect();
    let result = match words.as_slice() {
        ["ping"] => Ok("pong".to_string()),
        ["list"] => return format!("OK\n{}\n", list(registry).await),
        ["speed", ecu, value] => set_speed(registry, dids, ecu, value).await,
        ["fault", "set", ecu, code] => fault_set(registry, ecu, code, None).await,
        ["fault", "set", ecu, code, status] => fault_set(registry, ecu, code, Some(status)).await,
        ["fault", "clear", ecu] => fault_clear(registry, ecu, None).await,
        ["fault", "clear", ecu, code] => fault_clear(registry, ecu, Some(code)).await,
        [] => Err("empty command".to_string()),
        _ => Err("unknown command or wrong arguments; commands: ping, list, \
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

async fn set_speed(
    registry: &EcuRegistry,
    dids: &DidStores,
    ecu: &str,
    value: &str,
) -> Result<String, String> {
    let speed: f64 = value
        .parse()
        .map_err(|_| format!("'{value}' is not a number"))?;
    if !speed.is_finite() || !(0.0..=255.0).contains(&speed) {
        return Err("speed must be between 0 and 255 km/h".to_string());
    }
    let store = dids
        .get(ecu)
        .ok_or_else(|| format!("unknown ECU '{ecu}'"))?;

    let mut ecus = registry.write().await;
    let state = ecus
        .get_mut(ecu)
        .ok_or_else(|| format!("unknown ECU '{ecu}'"))?;
    if !set_did_data(store, DID_VEHICLE_SPEED, vec![speed_did_value(speed)]) {
        return Err("speed DID is not registered on this ECU".to_string());
    }
    state.speed = speed;
    Ok(format!(
        "{ecu} speed={speed} (UDS DID 0xF40D shows {})",
        speed_did_value(speed)
    ))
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
    use crate::{EcuState, make_ecu, make_uds_server};

    /// ECM (speed 65, fault P0128) with a real UDS server whose DID table is shared.
    fn setup() -> (EcuRegistry, DidStores, uds_protocol::UdsServer) {
        let ecm: EcuState = make_ecu(
            "ECM",
            "Engine",
            "powertrain",
            65.0,
            Some(("P0128", "Coolant thermostat temperature below threshold")),
        );
        let server = make_uds_server("ECM", Arc::clone(&ecm.dtcs), ecm.speed);
        let mut stores = HashMap::new();
        stores.insert("ECM".to_string(), server.did_store());
        let mut ecus = HashMap::new();
        ecus.insert("ECM".to_string(), ecm);
        (Arc::new(RwLock::new(ecus)), Arc::new(stores), server)
    }

    fn temp_socket(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("velosovd-{name}-{}.ctl", std::process::id()))
    }

    #[tokio::test]
    async fn speed_change_shows_in_uds_and_in_the_http_state() {
        let (registry, dids, mut server) = setup();
        assert_eq!(
            server.process_request(&[0x22, 0xF4, 0x0D]),
            Some(vec![0x62, 0xF4, 0x0D, 65])
        );

        let reply = execute("speed ECM 80.4\n", &registry, &dids).await;
        assert!(reply.starts_with("OK "), "{reply}");

        assert_eq!(
            server.process_request(&[0x22, 0xF4, 0x0D]),
            Some(vec![0x62, 0xF4, 0x0D, 80])
        );
        assert_eq!(registry.read().await["ECM"].speed, 80.4);
    }

    #[tokio::test]
    async fn fault_set_and_clear_show_in_uds() {
        let (registry, dids, mut server) = setup();

        let reply = execute("fault set ECM p0171 0x2F", &registry, &dids).await;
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
        execute("fault set ECM P0171 08", &registry, &dids).await;
        assert_eq!(registry.read().await["ECM"].dtcs.lock().unwrap().len(), 2);

        let reply = execute("fault clear ECM P0171", &registry, &dids).await;
        assert!(reply.starts_with("OK "), "{reply}");
        let reply = execute("fault clear ECM P0171", &registry, &dids).await;
        assert!(reply.starts_with("ERR "), "{reply}");

        let reply = execute("fault clear ECM", &registry, &dids).await;
        assert_eq!(reply, "OK ECM cleared 1 fault(s)\n");
        assert_eq!(
            server.process_request(&[0x19, 0x02, 0xFF]).unwrap().len(),
            3,
            "no DTC records left"
        );
    }

    #[tokio::test]
    async fn list_shows_speed_and_faults() {
        let (registry, dids, _server) = setup();
        let reply = execute("list", &registry, &dids).await;
        assert_eq!(reply, "OK\nECM speed=65 faults=P0128:09\n");
    }

    #[tokio::test]
    async fn refuses_bad_input() {
        let (registry, dids, _server) = setup();
        for line in [
            "",
            "nonsense",
            "speed ECM",
            "speed ECM fast",
            "speed ECM 300",
            "speed ECM -1",
            "speed ECM nan",
            "speed XXX 10",
            "fault set ECM P12",
            "fault set ECM Z0128",
            "fault set ECM P0171 GG",
            "fault set XXX P0171",
            "fault clear XXX",
        ] {
            let reply = execute(line, &registry, &dids).await;
            assert!(reply.starts_with("ERR "), "'{line}' gave {reply}");
        }
        // nothing changed
        assert_eq!(registry.read().await["ECM"].speed, 65.0);
        assert_eq!(registry.read().await["ECM"].dtcs.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn socket_round_trip_with_private_permissions() {
        let (registry, dids, _server) = setup();
        let path = temp_socket("roundtrip");

        // A stale socket file from an earlier run is replaced.
        drop(UnixListener::bind(&path).unwrap());
        let listener = bind(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let task = tokio::spawn(serve(listener, registry, dids));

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
