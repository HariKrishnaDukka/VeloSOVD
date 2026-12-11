//! Signal table of the virtual ECU: which data identifiers (DIDs) exist, how a physical
//! value maps to raw bytes, the start value, and the faults an ECU starts with.
//! It is read from `platform/config/ecu-signals.toml` (environment variable
//! `SDV_ECU_SIGNALS`), so a new signal needs no code change.
//!
//! ```toml
//! [[ecu.ECM.signal]]
//! name = "coolant-temp"      # used by ecu-ctl
//! did = 0xF405               # two-byte data identifier
//! bytes = 1                  # 1 to 4, unsigned, big-endian
//! scale = 1.0                # value = raw * scale + offset
//! offset = -40.0
//! unit = "degC"
//! initial = 90.0
//! min = -40.0                # optional; default is the range the bytes can carry
//! max = 215.0
//! sessions = ["default", "extended"]   # optional; default is both
//!
//! [[ecu.ECM.fault]]
//! code = "P0128"
//! status = 0x09              # optional; default 0x09
//! description = "Coolant thermostat temperature below threshold"
//! ```

use std::{collections::HashMap, path::Path};

use serde::Deserialize;
use uds_protocol::UdsSession;

use crate::dtc_code_to_u24;

/// DIDs the virtual ECU always provides itself (identification data).
const RESERVED_DIDS: [u16; 2] = [0xF190, 0xF187];

#[derive(Debug, Clone, PartialEq)]
pub struct SignalDef {
    pub name: String,
    pub did: u16,
    pub bytes: usize,
    pub scale: f64,
    pub offset: f64,
    pub unit: String,
    pub initial: f64,
    pub min: f64,
    pub max: f64,
    pub sessions: Vec<UdsSession>,
}

impl SignalDef {
    fn raw_max(&self) -> u64 {
        (1_u64 << (8 * self.bytes)) - 1
    }

    /// Physical value to raw bytes (rounded to the nearest raw step).
    pub fn encode(&self, value: f64) -> Result<Vec<u8>, String> {
        if !value.is_finite() || value < self.min || value > self.max {
            return Err(format!(
                "{} must be between {} and {} {}",
                self.name, self.min, self.max, self.unit
            ));
        }
        let raw = ((value - self.offset) / self.scale).round();
        if raw < 0.0 || raw > self.raw_max() as f64 {
            return Err(format!("{value} does not fit in {} byte(s)", self.bytes));
        }
        let raw = raw as u64;
        Ok(raw.to_be_bytes()[8 - self.bytes..].to_vec())
    }

    /// Raw bytes to physical value.
    pub fn decode(&self, raw: &[u8]) -> f64 {
        let value = raw
            .iter()
            .fold(0_u64, |acc, byte| (acc << 8) | u64::from(*byte));
        value as f64 * self.scale + self.offset
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FaultDef {
    pub code: String,
    pub status: u8,
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EcuSignals {
    pub signals: Vec<SignalDef>,
    pub faults: Vec<FaultDef>,
}

#[derive(Debug, Default)]
pub struct SignalConfig {
    pub ecus: HashMap<String, EcuSignals>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    ecu: HashMap<String, RawEcu>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEcu {
    #[serde(default)]
    signal: Vec<RawSignal>,
    #[serde(default)]
    fault: Vec<RawFault>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSignal {
    name: String,
    did: u16,
    bytes: usize,
    #[serde(default = "one")]
    scale: f64,
    #[serde(default)]
    offset: f64,
    #[serde(default)]
    unit: String,
    initial: f64,
    min: Option<f64>,
    max: Option<f64>,
    sessions: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFault {
    code: String,
    status: Option<u8>,
    #[serde(default)]
    description: String,
}

fn one() -> f64 {
    1.0
}

pub fn load(path: &Path) -> Result<SignalConfig, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    parse(&text).map_err(|error| format!("{}: {error}", path.display()))
}

pub fn parse(text: &str) -> Result<SignalConfig, String> {
    let raw: RawFile = toml::from_str(text).map_err(|error| error.to_string())?;
    let mut ecus = HashMap::new();
    for (ecu_id, raw_ecu) in raw.ecu {
        let mut signals: Vec<SignalDef> = Vec::new();
        for raw_signal in raw_ecu.signal {
            let signal =
                build_signal(raw_signal).map_err(|error| format!("ECU {ecu_id}: {error}"))?;
            if signals.iter().any(|s| s.name == signal.name) {
                return Err(format!(
                    "ECU {ecu_id}: signal name '{}' used twice",
                    signal.name
                ));
            }
            if signals.iter().any(|s| s.did == signal.did) {
                return Err(format!(
                    "ECU {ecu_id}: DID 0x{:04X} used twice (signal '{}')",
                    signal.did, signal.name
                ));
            }
            signals.push(signal);
        }
        let mut faults: Vec<FaultDef> = Vec::new();
        for raw_fault in raw_ecu.fault {
            let code = raw_fault.code.to_ascii_uppercase();
            if dtc_code_to_u24(&code).is_none() {
                return Err(format!(
                    "ECU {ecu_id}: '{code}' is not a DTC code like P0128 (P, C, B or U, then 4 digits)"
                ));
            }
            if faults.iter().any(|f| f.code == code) {
                return Err(format!("ECU {ecu_id}: fault {code} used twice"));
            }
            faults.push(FaultDef {
                code,
                status: raw_fault.status.unwrap_or(0x09),
                description: raw_fault.description,
            });
        }
        ecus.insert(ecu_id, EcuSignals { signals, faults });
    }
    Ok(SignalConfig { ecus })
}

fn build_signal(raw: RawSignal) -> Result<SignalDef, String> {
    let name = raw.name;
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Err(format!(
            "signal name '{name}' must not be empty or contain spaces"
        ));
    }
    if !(1..=4).contains(&raw.bytes) {
        return Err(format!("signal '{name}': bytes must be 1 to 4"));
    }
    if RESERVED_DIDS.contains(&raw.did) {
        return Err(format!(
            "signal '{name}': DID 0x{:04X} is used for identification data",
            raw.did
        ));
    }
    if !raw.scale.is_finite() || raw.scale <= 0.0 || !raw.offset.is_finite() {
        return Err(format!(
            "signal '{name}': scale must be above 0 and offset a number"
        ));
    }
    let mut signal = SignalDef {
        name: name.clone(),
        did: raw.did,
        bytes: raw.bytes,
        scale: raw.scale,
        offset: raw.offset,
        unit: raw.unit,
        initial: raw.initial,
        min: 0.0,
        max: 0.0,
        sessions: Vec::new(),
    };
    let carry_min = signal.offset;
    let carry_max = signal.raw_max() as f64 * signal.scale + signal.offset;
    signal.min = raw.min.unwrap_or(carry_min);
    signal.max = raw.max.unwrap_or(carry_max);
    if !(signal.min.is_finite() && signal.max.is_finite()) || signal.min > signal.max {
        return Err(format!("signal '{name}': min must not be above max"));
    }
    if signal.min < carry_min - 1e-9 || signal.max > carry_max + 1e-9 {
        return Err(format!(
            "signal '{name}': min and max must stay inside what {} byte(s) can carry ({carry_min} to {carry_max})",
            signal.bytes
        ));
    }
    signal.sessions = match raw.sessions {
        None => vec![UdsSession::Default, UdsSession::Extended],
        Some(list) if list.is_empty() => {
            return Err(format!("signal '{name}': sessions must not be empty"));
        }
        Some(list) => {
            let mut sessions = Vec::new();
            for item in list {
                sessions.push(match item.as_str() {
                    "default" => UdsSession::Default,
                    "extended" => UdsSession::Extended,
                    other => {
                        return Err(format!(
                            "signal '{name}': unknown session '{other}' (use default or extended)"
                        ));
                    }
                });
            }
            sessions
        }
    };
    signal
        .encode(signal.initial)
        .map_err(|error| format!("signal '{name}': initial value: {error}"))?;
    Ok(signal)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
[[ecu.ECM.signal]]
name = "vehicle-speed"
did = 0xF40D
bytes = 1
unit = "km/h"
initial = 65.0
max = 255.0

[[ecu.ECM.signal]]
name = "coolant-temp"
did = 0xF405
bytes = 1
offset = -40.0
unit = "degC"
initial = 90.0
sessions = ["extended"]

[[ecu.ECM.signal]]
name = "engine-rpm"
did = 0xF40C
bytes = 2
scale = 0.25
unit = "rpm"
initial = 800.0

[[ecu.ECM.fault]]
code = "p0128"
description = "Coolant thermostat temperature below threshold"
"#;

    fn good() -> EcuSignals {
        parse(GOOD).unwrap().ecus.remove("ECM").unwrap()
    }

    #[test]
    fn reads_signals_and_faults() {
        let ecm = good();
        assert_eq!(ecm.signals.len(), 3);
        assert_eq!(ecm.signals[0].did, 0xF40D);
        assert_eq!(ecm.signals[0].scale, 1.0, "scale defaults to 1");
        assert_eq!(ecm.signals[0].sessions.len(), 2, "sessions default to both");
        assert_eq!(ecm.signals[1].sessions, vec![UdsSession::Extended]);
        assert_eq!(ecm.faults[0].code, "P0128", "codes are upper-cased");
        assert_eq!(ecm.faults[0].status, 0x09, "status defaults to 0x09");
    }

    #[test]
    fn encodes_with_scale_and_offset() {
        let ecm = good();
        let temp = &ecm.signals[1];
        assert_eq!(temp.encode(90.0).unwrap(), vec![130]);
        assert_eq!(temp.decode(&[130]), 90.0);
        let rpm = &ecm.signals[2];
        assert_eq!(rpm.encode(800.0).unwrap(), vec![0x0C, 0x80]);
        assert_eq!(rpm.decode(&[0x0C, 0x80]), 800.0);
        assert_eq!(rpm.decode(&rpm.encode(800.1).unwrap()), 800.0);
        assert_eq!(ecm.signals[0].encode(80.4).unwrap(), vec![80]);
    }

    #[test]
    fn refuses_values_outside_the_range() {
        let ecm = good();
        assert!(ecm.signals[0].encode(256.0).is_err());
        assert!(ecm.signals[0].encode(-1.0).is_err());
        assert!(ecm.signals[0].encode(f64::NAN).is_err());
        assert!(ecm.signals[1].encode(-41.0).is_err());
        assert!(ecm.signals[1].encode(216.0).is_err());
        // default range of a one-byte signal with offset -40 is -40 to 215
        assert_eq!(ecm.signals[1].min, -40.0);
        assert_eq!(ecm.signals[1].max, 215.0);
    }

    #[test]
    fn refuses_bad_files() {
        let head = "[[ecu.ECM.signal]]\nname = \"a\"\ndid = 0xF405\nbytes = 1\ninitial = 1.0\n";
        for (what, text) in [
            ("unknown key", format!("{head}colour = 1\n")),
            ("bytes 0", head.replace("bytes = 1", "bytes = 0")),
            ("bytes 5", head.replace("bytes = 1", "bytes = 5")),
            ("reserved DID", head.replace("0xF405", "0xF190")),
            ("scale 0", format!("{head}scale = 0.0\n")),
            (
                "initial out of range",
                head.replace("initial = 1.0", "initial = 300.0"),
            ),
            ("min above max", format!("{head}min = 5.0\nmax = 1.0\n")),
            ("max beyond the bytes", format!("{head}max = 999.0\n")),
            ("bad session", format!("{head}sessions = [\"boot\"]\n")),
            ("empty name", head.replace("name = \"a\"", "name = \"\"")),
            (
                "space in name",
                head.replace("name = \"a\"", "name = \"a b\""),
            ),
            (
                "same name twice",
                format!("{head}\n{head}")
                    .replace("0xF405", "0xF406")
                    .replacen("0xF406", "0xF405", 1),
            ),
            (
                "same DID twice",
                format!("{head}\n{}", head.replace("\"a\"", "\"b\"")),
            ),
            (
                "bad fault code",
                "[[ecu.ECM.fault]]\ncode = \"X1\"\n".to_string(),
            ),
            (
                "fault twice",
                "[[ecu.ECM.fault]]\ncode = \"P0128\"\n[[ecu.ECM.fault]]\ncode = \"p0128\"\n"
                    .to_string(),
            ),
            ("not toml", "this is not toml [".to_string()),
        ] {
            assert!(parse(&text).is_err(), "{what} should be refused");
        }
        assert!(parse(head).is_ok(), "the base case must be valid");
        assert!(parse("").is_ok(), "an empty file is valid: no signals");
    }

    #[test]
    fn the_shipped_config_file_is_valid() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../platform/config/ecu-signals.toml");
        let config = load(&path).unwrap();
        for ecu in ["ECM", "BCM", "LIGHTING", "DOOR", "HVAC"] {
            let entry = &config.ecus[ecu];
            assert!(
                entry
                    .signals
                    .iter()
                    .any(|s| s.name == "vehicle-speed" && s.did == 0xF40D),
                "{ecu} needs vehicle-speed"
            );
        }
    }
}
