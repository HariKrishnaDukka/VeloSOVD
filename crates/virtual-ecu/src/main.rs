mod control;
mod doip;
mod isotp;
mod signals;
mod tls_config;
mod uds_dispatcher;

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{delete, get, post},
};
use diagnostic_common::{DiagnosticFault, DiagnosticValue, EcuInfo};
use doip_gateway::{DiagnosticRouter, RouterError, UdsDispatchFailure, UdsRequestHandler};
use serde::{Deserialize, Serialize};
use tokio::sync::{RwLock, watch};
use uds_dispatcher::{
    DEFAULT_UDS_QUEUE_CAPACITY, UdsDispatchError, UdsDispatcherHandle, spawn_uds_dispatcher,
};
use uds_protocol::{DidEntry, DtcEntry, DtcStore, UdsServer, UdsSession, new_dtc_store};
use vehicle_topology::{Ecu, VehicleTopology};

#[derive(Clone)]
struct EcuState {
    info: EcuInfo,
    /// Value of the `vehicle-speed` signal (0.0 if the ECU has none); the HTTP data route
    /// of the virtual ECU reads it.
    speed: f64,
    dtcs: DtcStore,
    /// Current physical value of every configured signal, by name (`ecu-signals.toml`).
    values: HashMap<String, f64>,
}

type EcuRegistry = Arc<RwLock<HashMap<String, EcuState>>>;

/// DoIP ECU logical address -> shared UDS dispatcher.
type DoipEcuRegistry = Arc<HashMap<u16, UdsDispatcherHandle>>;
type DiagnosticDispatcherRegistry = Arc<HashMap<String, UdsDispatcherHandle>>;

#[derive(Debug, Deserialize)]
struct UdsDiagnosticRequest {
    payload_hex: String,
}

#[derive(Debug, Serialize)]
struct UdsDiagnosticResponse {
    ecu_id: String,
    request_hex: String,
    response_hex: Option<String>,
}

#[derive(Debug, Serialize)]
struct GenericErrorBody {
    error_code: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    vendor_code: Option<String>,
}

#[derive(Debug)]
struct UdsApiError {
    status: StatusCode,
    body: GenericErrorBody,
}

impl UdsApiError {
    fn new(
        status: StatusCode,
        error_code: &str,
        message: impl Into<String>,
        vendor_code: Option<&str>,
    ) -> Self {
        Self {
            status,
            body: GenericErrorBody {
                error_code: error_code.to_string(),
                message: message.into(),
                vendor_code: vendor_code.map(str::to_string),
            },
        }
    }

    fn from_dispatch(error: UdsDispatchError) -> Self {
        match error {
            UdsDispatchError::QueueFull => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "queue-full",
                "The ECU diagnostic request queue is full",
                Some("UDS_QUEUE_FULL"),
            ),
            UdsDispatchError::ActorUnavailable => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "dispatcher-unavailable",
                "The ECU UDS dispatcher is unavailable",
                Some("UDS_ACTOR_UNAVAILABLE"),
            ),
            UdsDispatchError::ResponseUnavailable => Self::new(
                StatusCode::BAD_GATEWAY,
                "response-unavailable",
                "The ECU UDS response channel closed before a response was received",
                Some("UDS_RESPONSE_UNAVAILABLE"),
            ),
            UdsDispatchError::ResponseTimeout => Self::new(
                StatusCode::GATEWAY_TIMEOUT,
                "timeout",
                "The ECU UDS response deadline expired",
                Some("UDS_RESPONSE_TIMEOUT"),
            ),
        }
    }
}

impl IntoResponse for UdsApiError {
    fn into_response(self) -> axum::response::Response {
        (self.status, Json(self.body)).into_response()
    }
}

fn decode_hex_payload(input: &str) -> Result<Vec<u8>, StatusCode> {
    if input.len() > 8192 {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }

    let compact: String = input
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect();

    if compact.is_empty() || !compact.len().is_multiple_of(2) {
        return Err(StatusCode::BAD_REQUEST);
    }

    if compact.len() > 8192 {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }

    let mut payload = Vec::with_capacity(compact.len() / 2);
    for pair in compact.as_bytes().as_chunks::<2>().0 {
        let pair = std::str::from_utf8(pair).map_err(|_| StatusCode::BAD_REQUEST)?;
        let byte = u8::from_str_radix(pair, 16).map_err(|_| StatusCode::BAD_REQUEST)?;
        payload.push(byte);
    }

    Ok(payload)
}

fn encode_hex_payload(payload: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut output = String::with_capacity(payload.len() * 2);

    for byte in payload {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0F) as usize] as char);
    }

    output
}

/// Register a dispatcher without silently overwriting an existing address.
fn register_doip_dispatcher(
    registry: &mut HashMap<u16, UdsDispatcherHandle>,
    logical_address: u16,
    dispatcher: UdsDispatcherHandle,
) -> Result<(), String> {
    match registry.entry(logical_address) {
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(dispatcher);
            Ok(())
        }
        std::collections::hash_map::Entry::Occupied(_) => Err(format!(
            "Duplicate ECU DoIP logical address: 0x{logical_address:04X}"
        )),
    }
}

/// Adapter connecting the DoIP router to the ECU's shared UDS dispatcher.
struct DispatcherUdsHandler {
    dispatcher: UdsDispatcherHandle,
}

impl UdsRequestHandler for DispatcherUdsHandler {
    fn process_uds(&self, payload: &[u8]) -> Result<Option<Vec<u8>>, UdsDispatchFailure> {
        self.dispatcher
            .process_blocking(payload.to_vec())
            .map_err(|error| match error {
                UdsDispatchError::QueueFull => UdsDispatchFailure::QueueFull,
                UdsDispatchError::ActorUnavailable => UdsDispatchFailure::ActorUnavailable,
                UdsDispatchError::ResponseUnavailable => UdsDispatchFailure::ResponseUnavailable,
                UdsDispatchError::ResponseTimeout => UdsDispatchFailure::ResponseTimeout,
            })
    }
}

/// Build the DoIP router from the already validated ECU dispatcher registry.
fn build_doip_router(registry: &DoipEcuRegistry) -> Result<DiagnosticRouter, RouterError> {
    let mut router = DiagnosticRouter::new();

    for (&logical_address, dispatcher) in registry.iter() {
        router.register(
            logical_address,
            Arc::new(DispatcherUdsHandler {
                dispatcher: dispatcher.clone(),
            }),
        )?;
    }

    Ok(router)
}

async fn dispatch_uds_payload(
    dispatchers: &DiagnosticDispatcherRegistry,
    ecu_id: String,
    payload: Vec<u8>,
) -> Result<UdsDiagnosticResponse, UdsApiError> {
    let dispatcher = dispatchers.get(&ecu_id).cloned().ok_or_else(|| {
        UdsApiError::new(
            StatusCode::NOT_FOUND,
            "not-found",
            format!("ECU '{ecu_id}' is not configured in this zone"),
            None,
        )
    })?;
    let request_hex = encode_hex_payload(&payload);

    // The dispatcher uses a blocking standard channel. Keep that wait off
    // the Tokio executor so other ECU HTTP requests remain schedulable.
    let result = tokio::task::spawn_blocking(move || dispatcher.process_blocking(payload))
        .await
        .map_err(|error| {
            UdsApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal-error",
                format!("UDS dispatcher task failed: {error}"),
                None,
            )
        })?;

    let response = result.map_err(UdsApiError::from_dispatch)?;

    Ok(UdsDiagnosticResponse {
        ecu_id,
        request_hex,
        response_hex: response.as_deref().map(encode_hex_payload),
    })
}

async fn diagnostic_request(
    State(dispatchers): State<DiagnosticDispatcherRegistry>,
    Path(id): Path<String>,
    Json(request): Json<UdsDiagnosticRequest>,
) -> Result<Json<UdsDiagnosticResponse>, UdsApiError> {
    let payload = decode_hex_payload(&request.payload_hex).map_err(|status| {
        UdsApiError::new(
            status,
            "invalid-request",
            "The UDS payload must be non-empty, even-length hexadecimal data",
            None,
        )
    })?;
    if payload.len() > 4096 {
        return Err(UdsApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload-too-large",
            "The UDS payload exceeds the configured 4096-byte limit",
            None,
        ));
    }

    dispatch_uds_payload(&dispatchers, id, payload)
        .await
        .map(Json)
}

async fn list_ecus(State(registry): State<EcuRegistry>) -> Json<Vec<EcuInfo>> {
    let ecus = registry.read().await;
    let mut result: Vec<EcuInfo> = ecus.values().map(|ecu| ecu.info.clone()).collect();

    // Keep API output deterministic regardless of HashMap iteration order.
    result.sort_by(|a, b| a.id.cmp(&b.id));

    Json(result)
}

async fn ecu_info(
    State(registry): State<EcuRegistry>,
    Path(id): Path<String>,
) -> Result<Json<EcuInfo>, StatusCode> {
    let ecus = registry.read().await;
    let ecu = ecus.get(&id).ok_or(StatusCode::NOT_FOUND)?;

    Ok(Json(ecu.info.clone()))
}

async fn vehicle_speed(
    State(registry): State<EcuRegistry>,
    Path(id): Path<String>,
) -> Result<Json<DiagnosticValue>, StatusCode> {
    let ecus = registry.read().await;
    let ecu = ecus.get(&id).ok_or(StatusCode::NOT_FOUND)?;

    Ok(Json(DiagnosticValue {
        name: "vehicle_speed".to_string(),
        value: ecu.speed,
        unit: "km/h".to_string(),
    }))
}

async fn read_faults(
    State(registry): State<EcuRegistry>,
    Path(id): Path<String>,
) -> Result<Json<Vec<DiagnosticFault>>, StatusCode> {
    let ecus = registry.read().await;
    let ecu = ecus.get(&id).ok_or(StatusCode::NOT_FOUND)?;

    let dtcs = ecu
        .dtcs
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let faults = dtcs
        .iter()
        .map(|dtc| DiagnosticFault {
            code: dtc.code.clone(),
            description: dtc.description.clone(),
            active: dtc.status & 0x01 != 0,
            status: dtc.status,
        })
        .collect();
    Ok(Json(faults))
}

async fn read_fault(
    State(registry): State<EcuRegistry>,
    Path((id, fault_code)): Path<(String, String)>,
) -> Result<Json<DiagnosticFault>, StatusCode> {
    let ecus = registry.read().await;
    let ecu = ecus.get(&id).ok_or(StatusCode::NOT_FOUND)?;

    let dtcs = ecu
        .dtcs
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let fault = dtcs
        .iter()
        .find(|dtc| dtc.code == fault_code)
        .map(|dtc| DiagnosticFault {
            code: dtc.code.clone(),
            description: dtc.description.clone(),
            active: dtc.status & 0x01 != 0,
            status: dtc.status,
        })
        .ok_or(StatusCode::NOT_FOUND)?;

    Ok(Json(fault))
}

async fn delete_faults(
    State(dispatchers): State<DiagnosticDispatcherRegistry>,
    Path(id): Path<String>,
) -> Result<StatusCode, UdsApiError> {
    let response = dispatch_uds_payload(&dispatchers, id, vec![0x14, 0xFF, 0xFF, 0xFF]).await?;

    // Collection deletion is successful only for the exact UDS positive
    // response. A negative, suppressed, or malformed response is a failure.
    match response.response_hex.as_deref() {
        Some("54") => Ok(StatusCode::NO_CONTENT),
        None => Err(UdsApiError::new(
            StatusCode::BAD_GATEWAY,
            "empty-response",
            "The ECU suppressed the UDS clear response",
            None,
        )),
        Some(_) => Err(UdsApiError::new(
            StatusCode::BAD_GATEWAY,
            "unexpected-response",
            "The ECU did not return exactly the UDS positive response 54",
            None,
        )),
    }
}

async fn delete_fault(
    State(registry): State<EcuRegistry>,
    Path((id, fault_code)): Path<(String, String)>,
) -> Result<StatusCode, StatusCode> {
    let ecus = registry.read().await;
    let ecu = ecus.get(&id).ok_or(StatusCode::NOT_FOUND)?;

    let mut dtcs = ecu
        .dtcs
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let index = dtcs
        .iter()
        .position(|dtc| dtc.code == fault_code)
        .ok_or(StatusCode::NOT_FOUND)?;

    dtcs.remove(index);

    Ok(StatusCode::NO_CONTENT)
}

async fn clear_faults(
    State(dispatchers): State<DiagnosticDispatcherRegistry>,
    Path(id): Path<String>,
) -> Result<Json<UdsDiagnosticResponse>, UdsApiError> {
    // Return the raw UDS response in hexadecimal form. The central SOVD
    // service is responsible for accepting exactly one byte: 0x54.
    dispatch_uds_payload(&dispatchers, id, vec![0x14, 0xFF, 0xFF, 0xFF])
        .await
        .map(Json)
}

fn make_ecu(
    id: &str,
    name: &str,
    domain: &str,
    speed: f64,
    fault: Option<(&str, &str)>,
) -> EcuState {
    let dtcs = fault
        .map(|(code, description)| {
            vec![DtcEntry {
                dtc: dtc_code_to_u24(code).unwrap_or(0),
                code: code.to_string(),
                description: description.to_string(),
                // testFailed + confirmedDTC for this simulated active fault.
                status: 0x09,
            }]
        })
        .unwrap_or_default();

    EcuState {
        info: EcuInfo {
            id: id.to_string(),
            name: name.to_string(),
            domain: domain.to_string(),
            status: "online".to_string(),
        },
        speed,
        dtcs: new_dtc_store(dtcs),
        values: HashMap::new(),
    }
}

/// Build the HTTP-visible state: the topology is the ECU inventory, `ecu-signals.toml`
/// gives the signals and the faults the ECU starts with.
fn make_ecu_from_config(ecu: &Ecu, config: Option<&signals::EcuSignals>) -> EcuState {
    let mut state = make_ecu(&ecu.id, &ecu.name, &ecu.domain, 0.0, None);
    if let Some(config) = config {
        let faults = config
            .faults
            .iter()
            .map(|fault| DtcEntry {
                dtc: dtc_code_to_u24(&fault.code).unwrap_or(0),
                code: fault.code.clone(),
                description: fault.description.clone(),
                status: fault.status,
            })
            .collect();
        state.dtcs = new_dtc_store(faults);
        for signal in &config.signals {
            state.values.insert(signal.name.clone(), signal.initial);
        }
        state.speed = state
            .values
            .get(VEHICLE_SPEED_SIGNAL)
            .copied()
            .unwrap_or(0.0);
    }
    state
}

/// Convert a five-character SAE J2012 code (for example P0128) to the three-byte DTC value
/// used on the UDS side, in the layout of ISO 15031-6 / SAE J2012 as carried by the
/// ISO 14229-1 DTC services:
///
/// - high byte: system in bits 7-6 (P = 0, C = 1, B = 2, U = 3), first digit (0 to 3) in
///   bits 5-4, second digit in bits 3-0;
/// - middle byte: third digit in the high nibble, fourth digit in the low nibble;
/// - low byte: failure type byte, always 0x00 here (no failure-type-specific DTCs).
///
/// Example: P0128 is 0x01 0x28 0x00. This layout was written from the commonly published
/// description and has not been checked against the text of the standards.
fn dtc_code_to_u24(code: &str) -> Option<u32> {
    let bytes = code.as_bytes();
    if bytes.len() != 5 {
        return None;
    }
    let system = match bytes[0] {
        b'P' => 0_u32,
        b'C' => 1_u32,
        b'B' => 2_u32,
        b'U' => 3_u32,
        _ => return None,
    };
    let digit = |byte: u8| (byte as char).to_digit(16);
    let first = digit(bytes[1])?;
    if first > 3 {
        return None;
    }
    let (second, third, fourth) = (digit(bytes[2])?, digit(bytes[3])?, digit(bytes[4])?);
    Some((system << 22) | (first << 20) | (second << 16) | (third << 12) | (fourth << 8))
}

/// Name of the signal that feeds the HTTP data route `vehicle-speed` of the virtual ECU.
/// Vehicle speed is an OBD-II style data identifier (PID 0x0D mapped to 0xF40D) in the
/// shipped `ecu-signals.toml`: one byte, whole km/h, so UDS shows 65.0 as 65.
const VEHICLE_SPEED_SIGNAL: &str = "vehicle-speed";

/// Each ECU has an independent UDS session and a shared HTTP/UDS DTC store. The data
/// identifiers come from the signal table; 0xF190 and 0xF187 are identification data.
fn make_uds_server_with_signals(
    ecu_id: &str,
    dtcs: DtcStore,
    signals: &[signals::SignalDef],
) -> UdsServer {
    let mut server = UdsServer::with_dtc_store(dtcs);

    server.register_did(DidEntry {
        identifier: 0xF190,
        data: b"SDVDEMO0000000001".to_vec(),
        allowed_sessions: vec![UdsSession::Default, UdsSession::Extended],
    });

    let software_version = format!("{ecu_id}-SOFTWARE-001");

    server.register_did(DidEntry {
        identifier: 0xF187,
        data: software_version.into_bytes(),
        allowed_sessions: vec![UdsSession::Extended],
    });

    for signal in signals {
        server.register_did(DidEntry {
            identifier: signal.did,
            data: signal
                .encode(signal.initial)
                .expect("signal initial value was validated when the file was read"),
            allowed_sessions: signal.sessions.clone(),
        });
    }

    server
}

/// Test helper: a server with the vehicle-speed DID 0xF40D, rounded and limited to 0..=255.
#[cfg(test)]
fn make_uds_server(ecu_id: &str, dtcs: DtcStore, speed_kmh: f64) -> UdsServer {
    let mut server = make_uds_server_with_signals(ecu_id, dtcs, &[]);
    server.register_did(DidEntry {
        identifier: 0xF40D,
        data: vec![speed_kmh.round().clamp(0.0, 255.0) as u8],
        allowed_sessions: vec![UdsSession::Default, UdsSession::Extended],
    });
    server
}

#[tokio::main]
async fn main() {
    // Load the topology file. SDV_TOPOLOGY can override the default path.
    let topology_path = std::env::var("SDV_TOPOLOGY")
        .unwrap_or_else(|_| "platform/config/vehicle-topology.toml".to_string());

    let topology = VehicleTopology::load(&topology_path).unwrap_or_else(|error| {
        panic!("Failed to load topology '{}': {}", topology_path, error);
    });

    println!(
        "[TOPOLOGY] Loaded vehicle '{}' ({})",
        topology.vehicle.name, topology.vehicle.id
    );
    println!(
        "[TOPOLOGY] Configured zones: {}, ECUs: {}",
        topology.zones.len(),
        topology.ecus.len()
    );

    // Each runtime instance is restricted to one Linux network namespace/zone.
    let selected_zone = std::env::var("SDV_ZONE").unwrap_or_else(|_| {
        panic!("SDV_ZONE must be set to FRONT or REAR");
    });

    let selected_zone_config = topology
        .zones
        .iter()
        .find(|zone| zone.id.eq_ignore_ascii_case(&selected_zone))
        .cloned()
        .unwrap_or_else(|| panic!("Unknown SDV_ZONE '{}'", selected_zone));

    let selected_ecus: Vec<Ecu> = topology
        .ecus
        .iter()
        .filter(|ecu| ecu.zone.eq_ignore_ascii_case(&selected_zone))
        .cloned()
        .collect();

    if selected_ecus.is_empty() {
        panic!(
            "No ECUs configured for zone '{}'. Check SDV_ZONE and vehicle topology.",
            selected_zone
        );
    }

    println!(
        "[ZONE] Runtime zone: {} | ECU count: {}",
        selected_zone,
        selected_ecus.len()
    );

    // Build the HTTP ECU registry using only this zone's ECUs.
    let mut initial_ecus = HashMap::new();

    // Signals and start faults come from a file, not from code.
    let signals_path = std::env::var("SDV_ECU_SIGNALS")
        .unwrap_or_else(|_| "platform/config/ecu-signals.toml".to_string());
    let signal_config = signals::load(std::path::Path::new(&signals_path))
        .unwrap_or_else(|error| panic!("Cannot load the ECU signal table: {error}"));
    let mut signal_tables: HashMap<String, Vec<signals::SignalDef>> = HashMap::new();

    for ecu in &selected_ecus {
        println!(
            "[TOPOLOGY] ECU={} ZONE={} CAN={} RX=0x{:03X} TX=0x{:03X}",
            ecu.id, ecu.zone, ecu.can_interface, ecu.can_request_id, ecu.can_response_id
        );

        let ecu_signals = signal_config.ecus.get(&ecu.id);
        println!(
            "[SIGNALS] ECU={} {} signal(s), {} start fault(s) from {}",
            ecu.id,
            ecu_signals.map_or(0, |e| e.signals.len()),
            ecu_signals.map_or(0, |e| e.faults.len()),
            signals_path
        );
        signal_tables.insert(
            ecu.id.clone(),
            ecu_signals.map(|e| e.signals.clone()).unwrap_or_default(),
        );
        initial_ecus.insert(ecu.id.clone(), make_ecu_from_config(ecu, ecu_signals));
    }

    let registry: EcuRegistry = Arc::new(RwLock::new(initial_ecus));

    // Load mandatory zonal mTLS configuration before starting transports.
    let zone_slug = selected_zone_config.id.to_ascii_lowercase();

    // Zonal servers authenticate Central using the dedicated Client CA.
    let ca_path = std::env::var("SDV_TLS_CLIENT_CA_CERT")
        .unwrap_or_else(|_| "pki/dev/client-ca/ca.crt".to_string());

    let default_cert = format!("pki/dev/zones/{zone_slug}/{zone_slug}-server.crt");
    let default_key = format!("pki/dev/zones/{zone_slug}/{zone_slug}-server.key");

    let cert_path = std::env::var("SDV_TLS_CERT").unwrap_or(default_cert);
    let key_path = std::env::var("SDV_TLS_KEY").unwrap_or(default_key);

    let tls_config = tls_config::load_server_config(&ca_path, &cert_path, &key_path)
        .unwrap_or_else(|error| {
            panic!("Failed to initialize mandatory zonal mTLS: {error}");
        });

    println!("[TLS] Mutual TLS configuration loaded for {selected_zone}");

    // Bind before starting transport threads. A bind failure must not
    // leave detached ISO-TP threads running.
    let bind_address = std::env::var("SDV_HTTP_BIND")
        .unwrap_or_else(|_| format!("0.0.0.0:{}", selected_zone_config.zonal_http_port));

    let listener = tokio::net::TcpListener::bind(&bind_address)
        .await
        .unwrap_or_else(|error| {
            panic!("Cannot bind virtual ECU HTTP API at {bind_address}: {error}");
        });

    // Bind DoIP only to this zone's configured zonal address.
    let doip_bind_address = std::env::var("SDV_DOIP_BIND").unwrap_or_else(|_| {
        format!(
            "{}:{}",
            selected_zone_config.zonal_ip, selected_zone_config.doip_port
        )
    });

    let doip_listener = tokio::net::TcpListener::bind(&doip_bind_address)
        .await
        .unwrap_or_else(|error| {
            panic!("Cannot bind DoIP TCP listener at {doip_bind_address}: {error}");
        });

    // Each ECU has one UDS actor shared by its diagnostic transports.
    // The bounded queue prevents unbounded request accumulation.
    let running = Arc::new(AtomicBool::new(true));
    let mut isotp_threads = Vec::with_capacity(selected_ecus.len());
    let mut uds_actor_threads = Vec::with_capacity(selected_ecus.len());
    let mut doip_dispatchers = HashMap::with_capacity(selected_ecus.len());
    let mut diagnostic_dispatchers = HashMap::with_capacity(selected_ecus.len());
    let mut did_stores = HashMap::with_capacity(selected_ecus.len());

    for ecu in selected_ecus.iter().cloned() {
        let logical_address = ecu.doip_logical_address;
        let ecu_id = ecu.id;
        let interface = ecu.can_interface;
        let rx_id = u32::from(ecu.can_request_id);
        let tx_id = u32::from(ecu.can_response_id);

        let ecu_dtcs = {
            let ecus = registry.read().await;
            let state = ecus.get(&ecu_id).expect("selected ECU must exist");
            Arc::clone(&state.dtcs)
        };
        let uds_server = make_uds_server_with_signals(
            &ecu_id,
            ecu_dtcs,
            signal_tables.get(&ecu_id).map_or(&[][..], Vec::as_slice),
        );
        did_stores.insert(ecu_id.clone(), uds_server.did_store());
        let (dispatcher, actor_thread) =
            spawn_uds_dispatcher(ecu_id.clone(), uds_server, DEFAULT_UDS_QUEUE_CAPACITY);
        uds_actor_threads.push((ecu_id.clone(), actor_thread));
        diagnostic_dispatchers.insert(ecu_id.clone(), dispatcher.clone());

        // Register the same UDS dispatcher for future DoIP routing.
        register_doip_dispatcher(&mut doip_dispatchers, logical_address, dispatcher.clone())
            .expect("validated topology must have unique ECU DoIP logical addresses");

        let thread_running = Arc::clone(&running);
        let thread_ecu_id = ecu_id.clone();
        let thread_dispatcher: UdsDispatcherHandle = dispatcher.clone();
        drop(dispatcher);

        let handle = std::thread::spawn(move || {
            if let Err(error) = isotp::run_isotp_endpoint(
                &thread_ecu_id,
                &interface,
                rx_id,
                tx_id,
                thread_dispatcher,
                thread_running,
            ) {
                eprintln!("[{thread_ecu_id}][ISO-TP] Transport stopped: {error}");
            }
        });

        isotp_threads.push((ecu_id, handle));
    }

    let doip_ecu_registry: DoipEcuRegistry = Arc::new(doip_dispatchers);
    let diagnostic_dispatcher_registry: DiagnosticDispatcherRegistry =
        Arc::new(diagnostic_dispatchers);

    let doip_router = build_doip_router(&doip_ecu_registry)
        .expect("validated ECU registry must produce a valid DoIP router");

    println!(
        "[DoIP] Prepared diagnostic router for {} ECU(s)",
        doip_router.target_count()
    );

    // Start the zone-specific DoIP listener using the same UDS dispatchers.
    let (doip_shutdown_tx, doip_shutdown_rx) = watch::channel(false);
    let doip_router = Arc::new(doip_router);
    let doip_entity_address = selected_zone_config.doip_logical_address;

    let doip_task = tokio::spawn(doip::run_listener(
        doip_listener,
        doip_entity_address,
        doip_router,
        doip_shutdown_rx,
    ));

    println!(
        "[DoIP] TCP listener active at {} | entity logical address 0x{:04X}",
        doip_bind_address, doip_entity_address
    );

    // Optional control channel (SIL): only when SDV_CONTROL_SOCKET names a path.
    let control_socket = std::env::var("SDV_CONTROL_SOCKET")
        .ok()
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from);
    let control_task = match &control_socket {
        Some(path) => {
            let listener = control::bind(path).unwrap_or_else(|error| {
                panic!("Cannot bind control socket {}: {error}", path.display());
            });
            println!("[CONTROL] Control socket {} (mode 0600)", path.display());
            let state = control::ControlState {
                registry: registry.clone(),
                dids: Arc::new(did_stores),
                signals: Arc::new(signal_tables),
            };
            Some(tokio::spawn(control::serve(listener, state)))
        }
        None => {
            println!("[CONTROL] Disabled (SDV_CONTROL_SOCKET not set)");
            None
        }
    };

    let diagnostic_router = Router::new()
        .route("/ecus/{id}/diagnostics/requests", post(diagnostic_request))
        .route("/ecus/{id}/diagnostics/faults", delete(delete_faults))
        .route(
            "/ecus/{id}/diagnostics/operations/clear-faults",
            post(clear_faults),
        )
        .with_state(diagnostic_dispatcher_registry);

    let app = Router::new()
        .route("/ecus", get(list_ecus))
        .route("/ecus/{id}", get(ecu_info))
        .route("/ecus/{id}/data/vehicle-speed", get(vehicle_speed))
        .route("/ecus/{id}/diagnostics/faults", get(read_faults))
        .route(
            "/ecus/{id}/diagnostics/faults/{fault_code}",
            get(read_fault).delete(delete_fault),
        )
        .merge(diagnostic_router)
        .with_state(registry);

    println!("[HTTPS] Virtual ECU API listening at https://{bind_address} (mTLS required)");
    println!(
        "[ISO-TP] Started {} configured ECU endpoint(s)",
        isotp_threads.len()
    );

    let tls_handle = axum_server::Handle::new();

    let shutdown_tls_handle = tls_handle.clone();
    let shutdown_running = Arc::clone(&running);
    let doip_shutdown_signal = doip_shutdown_tx.clone();

    // Preserve coordinated shutdown of ISO-TP, DoIP and UDS actors.
    let shutdown_task = tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;

        println!("[SYSTEM] Shutdown requested");

        shutdown_running.store(false, Ordering::Release);
        let _ = doip_shutdown_signal.send(true);

        shutdown_tls_handle.graceful_shutdown(Some(Duration::from_secs(10)));
    });

    // Reuse the already-bound TCP listener so bind errors are detected
    // before the ECU transport workers start.
    let std_listener = listener
        .into_std()
        .expect("Failed to convert zonal TCP listener");

    let tls_server = axum_server::from_tcp_rustls(std_listener, tls_config)
        .expect("Failed to initialize zonal HTTPS listener");

    let server_result = tls_server
        .handle(tls_handle)
        .serve(app.into_make_service())
        .await;

    shutdown_task.abort();

    if let Some(task) = control_task {
        task.abort();
    }
    if let Some(path) = &control_socket {
        let _ = std::fs::remove_file(path);
    }

    running.store(false, Ordering::Release);
    let _ = doip_shutdown_tx.send(true);

    // Stop DoIP connections before releasing dispatcher handles or joining actors.
    match doip_task.await {
        Ok(Ok(())) => println!("[DoIP] Listener and connection tasks stopped"),
        Ok(Err(error)) => eprintln!("[DoIP] Listener I/O error: {error}"),
        Err(error) => eprintln!("[DoIP] Listener task failed: {error}"),
    }

    drop(doip_ecu_registry);

    if let Err(error) = server_result {
        eprintln!("[HTTP] Server failed: {error}");
    }

    // ISO-TP workers drop their dispatcher handles when they exit. That
    // closes each actor queue; only then is it safe to join the actor threads.
    for (ecu_id, handle) in isotp_threads {
        match handle.join() {
            Ok(()) => println!("[{ecu_id}][ISO-TP] Thread stopped"),
            Err(_) => eprintln!("[{ecu_id}][ISO-TP] Thread panicked"),
        }
    }

    for (ecu_id, handle) in uds_actor_threads {
        match handle.join() {
            Ok(()) => println!("[{ecu_id}][UDS] Actor thread stopped"),
            Err(_) => eprintln!("[{ecu_id}][UDS] Actor thread panicked"),
        }
    }

    println!("[SYSTEM] Virtual ECU runtime stopped");
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_UDS_QUEUE_CAPACITY, HashMap, UdsServer, dtc_code_to_u24, register_doip_dispatcher,
        spawn_uds_dispatcher,
    };

    #[test]
    fn converts_sae_powertrain_dtc() {
        assert_eq!(dtc_code_to_u24("P0128"), Some(0x012800));
    }

    #[test]
    fn rejects_malformed_dtc() {
        assert_eq!(dtc_code_to_u24("P01"), None);
        assert_eq!(dtc_code_to_u24("X0128"), None);
    }

    #[test]
    fn registry_resolves_configured_logical_address() {
        let (dispatcher, actor) = spawn_uds_dispatcher(
            "REGISTRY_TEST".to_owned(),
            UdsServer::new(),
            DEFAULT_UDS_QUEUE_CAPACITY,
        );

        let mut registry = HashMap::new();

        assert!(register_doip_dispatcher(&mut registry, 0x1110, dispatcher.clone()).is_ok());

        let registered = registry.get(&0x1110).expect("registered ECU must exist");
        let response = registered.process_blocking(vec![0x99]).unwrap();

        assert_eq!(response, Some(vec![0x7F, 0x99, 0x11]));

        drop(registry);
        drop(dispatcher);
        actor.join().unwrap();
    }

    #[test]
    fn registry_rejects_unknown_logical_address() {
        let (dispatcher, actor) = spawn_uds_dispatcher(
            "REGISTRY_TEST".to_owned(),
            UdsServer::new(),
            DEFAULT_UDS_QUEUE_CAPACITY,
        );

        let mut registry = HashMap::new();

        register_doip_dispatcher(&mut registry, 0x1110, dispatcher.clone()).unwrap();

        assert!(!registry.contains_key(&0x9999));

        drop(registry);
        drop(dispatcher);
        actor.join().unwrap();
    }

    #[test]
    fn registry_rejects_duplicate_logical_address() {
        let (dispatcher, actor) = spawn_uds_dispatcher(
            "REGISTRY_TEST".to_owned(),
            UdsServer::new(),
            DEFAULT_UDS_QUEUE_CAPACITY,
        );

        let mut registry = HashMap::new();

        register_doip_dispatcher(&mut registry, 0x1110, dispatcher.clone()).unwrap();

        let duplicate_result = register_doip_dispatcher(&mut registry, 0x1110, dispatcher.clone());

        assert_eq!(
            duplicate_result,
            Err("Duplicate ECU DoIP logical address: 0x1110".to_owned())
        );
        assert_eq!(registry.len(), 1);

        drop(registry);
        drop(dispatcher);
        actor.join().unwrap();
    }
}

#[cfg(test)]
mod dtc_shared_state_integration_tests {
    use super::*;

    fn test_registry() -> EcuRegistry {
        let mut ecus = HashMap::new();
        ecus.insert(
            "ECM".to_string(),
            make_ecu(
                "ECM",
                "Engine Control Module",
                "powertrain",
                65.0,
                Some(("P0128", "Coolant thermostat temperature below threshold")),
            ),
        );

        Arc::new(RwLock::new(ecus))
    }

    fn test_dispatcher(
        dtcs: DtcStore,
    ) -> (DiagnosticDispatcherRegistry, std::thread::JoinHandle<()>) {
        let server = make_uds_server("ECM", dtcs, 65.0);
        let (dispatcher, actor) =
            spawn_uds_dispatcher("ECM".to_string(), server, DEFAULT_UDS_QUEUE_CAPACITY);
        let mut dispatchers = HashMap::new();
        dispatchers.insert("ECM".to_string(), dispatcher);
        (Arc::new(dispatchers), actor)
    }

    #[tokio::test]
    async fn http_and_uds_read_the_same_dtc_store() {
        let registry = test_registry();

        // Obtain the exact DTC store owned by the HTTP ECU state.
        let dtcs = {
            let ecus = registry.read().await;
            ecus.get("ECM").unwrap().dtcs.clone()
        };

        let mut uds = make_uds_server("ECM", dtcs, 65.0);

        // HTTP must report the initial fault.
        let http_response = read_faults(State(registry.clone()), Path("ECM".to_string()))
            .await
            .unwrap();

        assert_eq!(http_response.0.len(), 1);
        assert_eq!(http_response.0[0].code, "P0128");
        assert!(http_response.0[0].active);

        // UDS must report that same fault.
        let uds_response = uds.process_request(&[0x19, 0x02, 0x08]).unwrap();

        assert_eq!(uds_response, vec![0x59, 0x02, 0xFF, 0x01, 0x28, 0x00, 0x09]);
    }

    #[tokio::test]
    async fn http_reads_individual_fault_from_shared_dtc_store() {
        let registry = test_registry();

        // Retrieve the existing fault by its exact DTC code.
        let response = read_fault(
            State(registry.clone()),
            Path(("ECM".to_string(), "P0128".to_string())),
        )
        .await
        .expect("Existing DTC must be retrievable");

        assert_eq!(response.0.code, "P0128");
        assert_eq!(
            response.0.description,
            "Coolant thermostat temperature below threshold"
        );
        assert!(response.0.active);

        // An unknown DTC must return HTTP 404.
        let unknown_fault = read_fault(
            State(registry.clone()),
            Path(("ECM".to_string(), "P9999".to_string())),
        )
        .await;

        assert!(matches!(unknown_fault, Err(StatusCode::NOT_FOUND)));

        // An unknown ECU must also return HTTP 404.
        let unknown_ecu = read_fault(
            State(registry),
            Path(("UNKNOWN".to_string(), "P0128".to_string())),
        )
        .await;

        assert!(matches!(unknown_ecu, Err(StatusCode::NOT_FOUND)));
    }

    #[tokio::test]
    async fn http_delete_individual_fault_is_visible_through_uds() {
        let registry = test_registry();

        let dtcs = {
            let ecus = registry.read().await;
            ecus.get("ECM").unwrap().dtcs.clone()
        };

        let mut uds = make_uds_server("ECM", dtcs, 65.0);

        let response = delete_fault(
            State(registry.clone()),
            Path(("ECM".to_string(), "P0128".to_string())),
        )
        .await
        .expect("Existing fault must be deleted");

        assert_eq!(response, StatusCode::NO_CONTENT);

        let http_response = read_faults(State(registry.clone()), Path("ECM".to_string()))
            .await
            .unwrap();

        assert!(http_response.0.is_empty());

        let uds_response = uds.process_request(&[0x19, 0x02, 0x08]).unwrap();

        assert_eq!(uds_response, vec![0x59, 0x02, 0xFF]);
    }

    #[tokio::test]
    async fn http_delete_individual_fault_preserves_other_faults() {
        let registry = test_registry();

        // Obtain the exact DTC store shared by HTTP and UDS.
        let dtcs = {
            let ecus = registry.read().await;
            ecus.get("ECM").expect("ECM must exist").dtcs.clone()
        };

        // Add a second DTC so that individual deletion can be verified.
        {
            let mut dtcs_guard = dtcs.lock().expect("DTC store lock must succeed");

            dtcs_guard.push(DtcEntry {
                dtc: dtc_code_to_u24("P0300").expect("P0300 must be a valid DTC code"),
                code: "P0300".to_string(),
                description: "Random/multiple cylinder misfire detected".to_string(),
                status: 0x09,
            });
        }

        // Create the UDS server using the same DTC store.
        let mut uds = make_uds_server("ECM", dtcs.clone(), 65.0);

        // Delete only P0128 through the HTTP handler.
        let response = delete_fault(
            State(registry.clone()),
            Path(("ECM".to_string(), "P0128".to_string())),
        )
        .await
        .expect("Existing fault must be deleted");

        assert_eq!(response, StatusCode::NO_CONTENT);

        // Verify that HTTP can still retrieve the remaining P0300 fault.
        let http_response = read_faults(State(registry.clone()), Path("ECM".to_string()))
            .await
            .expect("Remaining faults must be readable");

        assert_eq!(http_response.0.len(), 1);
        assert_eq!(http_response.0[0].code, "P0300");
        assert_eq!(
            http_response.0[0].description,
            "Random/multiple cylinder misfire detected"
        );
        assert!(http_response.0[0].active);

        // Verify the shared DTC store contains exactly P0300.
        {
            let dtcs_guard = dtcs.lock().expect("DTC store lock must succeed");

            assert_eq!(dtcs_guard.len(), 1);
            assert_eq!(dtcs_guard[0].code, "P0300");
            assert_eq!(dtcs_guard[0].status, 0x09);
            assert_eq!(
                dtcs_guard[0].dtc,
                dtc_code_to_u24("P0300").expect("P0300 must be a valid DTC code")
            );
        }

        // Verify UDS ReadDTCInformation (0x19, subfunction 0x02).
        let uds_response = uds
            .process_request(&[0x19, 0x02, 0x08])
            .expect("UDS request must be processed");

        println!(
            "UDS response after individual deletion: {:02X?}",
            uds_response
        );

        let expected_dtc = dtc_code_to_u24("P0300").expect("P0300 must be a valid DTC code");

        let expected_response = vec![
            0x59,
            0x02,
            0xFF,
            (expected_dtc >> 16) as u8,
            (expected_dtc >> 8) as u8,
            expected_dtc as u8,
            0x09,
        ];

        assert_eq!(uds_response, expected_response);
    }

    #[tokio::test]
    async fn http_delete_fault_collection_clears_shared_dtc_store_through_uds() {
        let registry = test_registry();

        let dtcs = {
            let ecus = registry.read().await;
            ecus.get("ECM").unwrap().dtcs.clone()
        };
        let (dispatchers, actor) = test_dispatcher(dtcs.clone());

        let response = delete_faults(State(dispatchers.clone()), Path("ECM".to_string()))
            .await
            .expect("Fault collection must be deleted through UDS");

        assert_eq!(response, StatusCode::NO_CONTENT);
        assert!(dtcs.lock().unwrap().is_empty());

        let http_response = read_faults(State(registry), Path("ECM".to_string()))
            .await
            .unwrap();
        assert!(http_response.0.is_empty());

        drop(dispatchers);
        actor.join().unwrap();
    }

    #[tokio::test]
    async fn http_delete_fault_returns_not_found_for_unknown_resources() {
        let registry = test_registry();

        let unknown_fault = delete_fault(
            State(registry.clone()),
            Path(("ECM".to_string(), "P9999".to_string())),
        )
        .await;

        assert!(matches!(unknown_fault, Err(StatusCode::NOT_FOUND)));

        let unknown_ecu = delete_fault(
            State(registry.clone()),
            Path(("UNKNOWN".to_string(), "P0128".to_string())),
        )
        .await;

        assert!(matches!(unknown_ecu, Err(StatusCode::NOT_FOUND)));

        let dtcs = {
            let ecus = registry.read().await;
            ecus.get("ECM").unwrap().dtcs.clone()
        };
        let (dispatchers, actor) = test_dispatcher(dtcs);
        let unknown_collection =
            delete_faults(State(dispatchers.clone()), Path("UNKNOWN".to_string())).await;

        assert!(matches!(
            unknown_collection,
            Err(UdsApiError {
                status: StatusCode::NOT_FOUND,
                ..
            })
        ));

        drop(dispatchers);
        actor.join().unwrap();
    }

    #[tokio::test]
    async fn clear_endpoint_returns_raw_uds_positive_response_and_clears_shared_store() {
        let registry = test_registry();

        let dtcs = {
            let ecus = registry.read().await;
            ecus.get("ECM").unwrap().dtcs.clone()
        };
        let (dispatchers, actor) = test_dispatcher(dtcs.clone());

        let clear_response = clear_faults(State(dispatchers.clone()), Path("ECM".to_string()))
            .await
            .expect("Clear endpoint must dispatch UDS service 0x14");

        assert_eq!(clear_response.0.ecu_id, "ECM");
        assert_eq!(clear_response.0.request_hex, "14FFFFFF");
        assert_eq!(clear_response.0.response_hex.as_deref(), Some("54"));
        assert!(dtcs.lock().unwrap().is_empty());

        let http_response = read_faults(State(registry), Path("ECM".to_string()))
            .await
            .unwrap();
        assert!(http_response.0.is_empty());

        drop(dispatchers);
        actor.join().unwrap();
    }

    #[tokio::test]
    async fn uds_clear_is_visible_through_http() {
        let registry = test_registry();

        let dtcs = {
            let ecus = registry.read().await;
            ecus.get("ECM").unwrap().dtcs.clone()
        };

        let mut uds = make_uds_server("ECM", dtcs, 65.0);

        let uds_clear_response = uds.process_request(&[0x14, 0xFF, 0xFF, 0xFF]).unwrap();

        assert_eq!(uds_clear_response, vec![0x54]);

        let http_response = read_faults(State(registry.clone()), Path("ECM".to_string()))
            .await
            .unwrap();

        assert!(http_response.0.is_empty());
    }
}

#[cfg(test)]
mod doip_real_uds_integration_tests {
    use super::*;
    use doip_gateway::{
        DiagnosticMessage, DoipTransport, ROUTING_RESPONSE_SUCCESS, RoutingActivationRequest,
        RoutingActivationResponse,
    };
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::{
        net::{TcpListener, TcpStream},
        sync::watch,
        time::{Duration as TokioDuration, timeout},
    };

    const TESTER_ADDRESS: u16 = 0x0E00;
    const ENTITY_ADDRESS: u16 = 0x1101;
    const ECU_ADDRESS: u16 = 0x1110;

    #[tokio::test]
    async fn doip_reads_vin_through_production_uds_dispatcher() {
        // Create the same UDS server used by the virtual ECU.
        let uds_server = make_uds_server("VIN_TEST", new_dtc_store(Vec::new()), 65.0);

        // Run UDS processing on its dedicated blocking OS thread.
        let (dispatcher, actor) = spawn_uds_dispatcher(
            "VIN_TEST".to_owned(),
            uds_server,
            DEFAULT_UDS_QUEUE_CAPACITY,
        );

        // Register the real dispatcher with the production DoIP router.
        let registry = Arc::new(HashMap::from([(ECU_ADDRESS, dispatcher.clone())]));

        let router = Arc::new(build_doip_router(&registry).expect("failed to build DoIP router"));

        // Use an ephemeral loopback port to avoid port conflicts.
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind test DoIP listener");

        let server_address = listener
            .local_addr()
            .expect("failed to obtain listener address");

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let listener_router = Arc::clone(&router);

        let listener_task = tokio::spawn(async move {
            doip::run_listener(listener, ENTITY_ADDRESS, listener_router, shutdown_rx).await
        });

        // Keep the client exchange in its own scope so the TCP connection
        // is closed before the listener is shut down.
        async {
            let stream = TcpStream::connect(server_address)
                .await
                .expect("failed to connect DoIP test client");

            let mut client = DoipTransport::new(stream);

            // 1. Request DoIP routing activation.
            let activation_request = RoutingActivationRequest {
                tester_logical_address: TESTER_ADDRESS,
                activation_type: 0x00,
                reserved: [0; 4],
            };

            client
                .send_frame(0x0005, &activation_request.encode())
                .await
                .expect("failed to send routing activation");

            // 2. Verify routing activation response.
            let activation_frame = timeout(TokioDuration::from_secs(2), client.receive_frame())
                .await
                .expect("routing activation timed out")
                .expect("failed to receive routing activation response");

            assert_eq!(activation_frame.header.payload_type, 0x0006);

            let activation_response = RoutingActivationResponse::decode(&activation_frame.payload)
                .expect("invalid routing activation response");

            assert_eq!(activation_response.tester_logical_address, TESTER_ADDRESS);
            assert_eq!(activation_response.entity_logical_address, ENTITY_ADDRESS);
            assert_eq!(activation_response.response_code, ROUTING_RESPONSE_SUCCESS);

            // 3. Send UDS ReadDataByIdentifier for VIN (DID 0xF190).
            let uds_request = [0x22, 0xF1, 0x90];

            let diagnostic_request = DiagnosticMessage {
                source_address: TESTER_ADDRESS,
                target_address: ECU_ADDRESS,
                uds_payload: &uds_request,
            }
            .encode();

            client
                .send_frame(0x8001, &diagnostic_request)
                .await
                .expect("failed to send UDS diagnostic request");

            // 4. Verify the response returned by the actual UDS server.
            let diagnostic_frame = timeout(TokioDuration::from_secs(2), client.receive_frame())
                .await
                .expect("VIN diagnostic response timed out")
                .expect("failed to receive VIN diagnostic response");

            assert_eq!(diagnostic_frame.header.payload_type, 0x8001);

            let diagnostic_response = DiagnosticMessage::decode(&diagnostic_frame.payload)
                .expect("invalid diagnostic response");

            assert_eq!(diagnostic_response.source_address, ECU_ADDRESS);
            assert_eq!(diagnostic_response.target_address, TESTER_ADDRESS);

            assert_eq!(
                diagnostic_response.uds_payload,
                b"\x62\xF1\x90SDVDEMO0000000001"
            );
        }
        .await;

        // Shut down the listener and release all dispatcher handles.
        shutdown_tx
            .send(true)
            .expect("failed to send DoIP shutdown signal");

        timeout(Duration::from_secs(3), listener_task)
            .await
            .expect("DoIP listener shutdown timed out")
            .expect("DoIP listener task panicked")
            .expect("DoIP listener returned an error");

        drop(router);
        drop(registry);
        drop(dispatcher);

        actor.join().expect("UDS dispatcher thread panicked");
    }
}

#[cfg(test)]
mod standard_dtc_layout_tests {
    use super::*;

    /// Inverse of `dtc_code_to_u24`, for the tests only.
    fn code_from_u24(value: u32) -> String {
        let system = match (value >> 22) & 0x3 {
            0 => 'P',
            1 => 'C',
            2 => 'B',
            _ => 'U',
        };
        format!(
            "{system}{:X}{:X}{:X}{:X}",
            (value >> 20) & 0x3,
            (value >> 16) & 0xF,
            (value >> 12) & 0xF,
            (value >> 8) & 0xF
        )
    }

    fn entry(code: &str, status: u8) -> DtcEntry {
        DtcEntry {
            dtc: dtc_code_to_u24(code).expect("valid DTC code"),
            code: code.to_string(),
            description: "test".to_string(),
            status,
        }
    }

    #[test]
    fn dtc_value_uses_the_standard_three_byte_layout() {
        // high byte: system (bits 7-6), first digit (bits 5-4), second digit (bits 3-0);
        // middle byte: third and fourth digit; low byte: failure type byte (0x00 here).
        assert_eq!(dtc_code_to_u24("P0128"), Some(0x01_28_00));
        assert_eq!(dtc_code_to_u24("P0300"), Some(0x03_00_00));
        assert_eq!(dtc_code_to_u24("C0123"), Some(0x41_23_00));
        assert_eq!(dtc_code_to_u24("B1A2F"), Some(0x9A_2F_00));
        assert_eq!(dtc_code_to_u24("U3FFF"), Some(0xFF_FF_00));
        // the first digit is 0 to 3 only; every digit must be hexadecimal
        assert_eq!(dtc_code_to_u24("P4000"), None);
        assert_eq!(dtc_code_to_u24("P012G"), None);
        assert_eq!(dtc_code_to_u24("p0128"), None);
    }

    #[test]
    fn dtc_value_round_trips() {
        for code in [
            "P0128", "P0300", "C0123", "B1A2F", "U3FFF", "P2000", "U0000",
        ] {
            let value = dtc_code_to_u24(code).expect("valid DTC code");
            assert_eq!(value & 0xFF, 0, "failure type byte must stay 0x00");
            assert_eq!(code_from_u24(value), code);
        }
    }

    #[test]
    fn uds_reports_dtcs_in_the_standard_layout() {
        let store = new_dtc_store(vec![entry("P0128", 0x09)]);
        let mut uds = make_uds_server("ECM", store, 65.0);
        assert_eq!(
            uds.process_request(&[0x19, 0x02, 0x08]),
            Some(vec![0x59, 0x02, 0xFF, 0x01, 0x28, 0x00, 0x09])
        );
    }

    #[test]
    fn uds_clears_one_dtc_and_keeps_the_other() {
        let store = new_dtc_store(vec![entry("P0128", 0x09), entry("P0300", 0x09)]);
        let mut uds = make_uds_server("ECM", store.clone(), 65.0);

        assert_eq!(
            uds.process_request(&[0x14, 0x01, 0x28, 0x00]),
            Some(vec![0x54])
        );
        assert_eq!(
            uds.process_request(&[0x19, 0x02, 0x08]),
            Some(vec![0x59, 0x02, 0xFF, 0x03, 0x00, 0x00, 0x09])
        );
        // a DTC that is not stored is not a group this ECU knows
        assert_eq!(
            uds.process_request(&[0x14, 0x01, 0x28, 0x00]),
            Some(vec![0x7F, 0x14, 0x31])
        );
        assert_eq!(store.lock().expect("lock").len(), 1);

        assert_eq!(
            uds.process_request(&[0x14, 0xFF, 0xFF, 0xFF]),
            Some(vec![0x54])
        );
        assert!(store.lock().expect("lock").is_empty());
    }

    #[test]
    fn uds_reports_vehicle_speed_as_whole_km_per_hour() {
        for (speed, byte) in [
            (65.0, 0x41),
            (64.6, 0x41),
            (64.4, 0x40),
            (0.0, 0x00),
            (300.0, 0xFF),
            (-5.0, 0x00),
        ] {
            let mut uds = make_uds_server("ECM", new_dtc_store(Vec::new()), speed);
            assert_eq!(
                uds.process_request(&[0x22, 0xF4, 0x0D]),
                Some(vec![0x62, 0xF4, 0x0D, byte]),
                "speed {speed}"
            );
        }
    }
}
