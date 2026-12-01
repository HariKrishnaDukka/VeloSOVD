//! UDS translation layer (M4 step 2b): turns SOVD-level questions (the faults of an ECU, one
//! data value, clearing faults) into UDS request bytes, and UDS answer bytes back into
//! values. Pure functions, no I/O.
//!
//! In C terms: a codec header. The caller sends the bytes through the ECU backend and hands
//! the answer back to these functions, so the same code works with a virtual ECU, a CAN node
//! or a DoIP entity. It is wired into the routes in step 2c.
//!
//! What UDS does not carry (fault descriptions, value names, scaling) comes from
//! `platform/config/diagnostic-data.toml`. The DTC byte layout is chosen per ECU there,
//! because a real ECU may not use the layout of the virtual ECU.
#![allow(dead_code)] // the clear functions are wired into the routes in M4 step 2c-2

use serde::Deserialize;
use std::{collections::HashMap, collections::HashSet, path::Path};

const SID_CLEAR_DTC: u8 = 0x14;
const SID_READ_DTC: u8 = 0x19;
const SID_READ_DID: u8 = 0x22;
const SID_NEGATIVE: u8 = 0x7F;

/// Status mask that selects every DTC with at least one status bit set.
pub(crate) const ALL_DTC_STATUS_MASK: u8 = 0xFF;

/// Shown for a fault code that has no entry in the configuration.
pub(crate) const NO_DESCRIPTION: &str = "No description configured";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TranslateError {
    /// The ECU answered with a negative response (`7F <service> <code>`).
    Negative { service: u8, code: u8 },
    /// The answer is not what the request expects.
    Malformed(&'static str),
    /// A fault code that the layout cannot encode.
    UnknownDtc,
}

/// How an ECU lays out a DTC in its three bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum DtcLayout {
    /// SAE J2012 five-character code in the ISO 15031-6 three-byte layout: high byte =
    /// system (bits 7-6: P, C, B, U), first digit (bits 5-4), second digit (bits 3-0);
    /// middle byte = third and fourth digit; low byte = failure type byte. A failure type
    /// other than 0x00 is shown as a suffix: `P0128-1A`.
    SaeJ2012,
    /// The three bytes as six hex digits, for an ECU with another layout.
    RawHex,
}

impl DtcLayout {
    /// The code text of three DTC bytes.
    pub(crate) fn code(self, bytes: [u8; 3]) -> String {
        match self {
            Self::RawHex => format!("{:02X}{:02X}{:02X}", bytes[0], bytes[1], bytes[2]),
            Self::SaeJ2012 => {
                let system = match bytes[0] >> 6 {
                    0 => 'P',
                    1 => 'C',
                    2 => 'B',
                    _ => 'U',
                };
                let base = format!(
                    "{system}{:X}{:X}{:X}{:X}",
                    (bytes[0] >> 4) & 0x3,
                    bytes[0] & 0xF,
                    bytes[1] >> 4,
                    bytes[1] & 0xF
                );
                if bytes[2] == 0 {
                    base
                } else {
                    format!("{base}-{:02X}", bytes[2])
                }
            }
        }
    }

    /// The three DTC bytes of a code text.
    pub(crate) fn bytes(self, code: &str) -> Result<[u8; 3], TranslateError> {
        if !code.is_ascii() {
            return Err(TranslateError::UnknownDtc);
        }
        match self {
            Self::RawHex => {
                if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(TranslateError::UnknownDtc);
                }
                let pair = |range: std::ops::Range<usize>| {
                    u8::from_str_radix(&code[range], 16).map_err(|_| TranslateError::UnknownDtc)
                };
                Ok([pair(0..2)?, pair(2..4)?, pair(4..6)?])
            }
            Self::SaeJ2012 => {
                let (base, failure_type) = match code.split_once('-') {
                    Some((base, ftb))
                        if ftb.len() == 2 && ftb.bytes().all(|b| b.is_ascii_hexdigit()) =>
                    {
                        let ftb =
                            u8::from_str_radix(ftb, 16).map_err(|_| TranslateError::UnknownDtc)?;
                        (base, ftb)
                    }
                    Some(_) => return Err(TranslateError::UnknownDtc),
                    None => (code, 0),
                };
                let b = base.as_bytes();
                if b.len() != 5 {
                    return Err(TranslateError::UnknownDtc);
                }
                let system: u8 = match b[0] {
                    b'P' => 0,
                    b'C' => 1,
                    b'B' => 2,
                    b'U' => 3,
                    _ => return Err(TranslateError::UnknownDtc),
                };
                let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
                let first = digit(b[1])
                    .filter(|d| *d <= 3)
                    .ok_or(TranslateError::UnknownDtc)?;
                let second = digit(b[2]).ok_or(TranslateError::UnknownDtc)?;
                let third = digit(b[3]).ok_or(TranslateError::UnknownDtc)?;
                let fourth = digit(b[4]).ok_or(TranslateError::UnknownDtc)?;
                Ok([
                    (system << 6) | (first << 4) | second,
                    (third << 4) | fourth,
                    failure_type,
                ])
            }
        }
    }
}

/// UDS bytes as the uppercase hex text the backend interface carries.
pub(crate) fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// The real configuration file, for tests that build an `AppState`.
#[cfg(test)]
pub(crate) fn test_data() -> std::sync::Arc<DiagnosticData> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../platform/config/diagnostic-data.toml");
    std::sync::Arc::new(DiagnosticData::load(&path).expect("diagnostic-data.toml must load"))
}

// ---- requests ----

/// ReadDTCInformation, sub-function reportDTCByStatusMask (0x19 0x02).
pub(crate) fn read_dtc_request(status_mask: u8) -> Vec<u8> {
    vec![SID_READ_DTC, 0x02, status_mask]
}

/// ClearDiagnosticInformation for all DTCs (0x14 FF FF FF).
pub(crate) fn clear_all_request() -> Vec<u8> {
    vec![SID_CLEAR_DTC, 0xFF, 0xFF, 0xFF]
}

/// ClearDiagnosticInformation for one DTC (0x14 and its three bytes).
pub(crate) fn clear_one_request(layout: DtcLayout, code: &str) -> Result<Vec<u8>, TranslateError> {
    let b = layout.bytes(code)?;
    Ok(vec![SID_CLEAR_DTC, b[0], b[1], b[2]])
}

/// ReadDataByIdentifier for one identifier (0x22 and two bytes).
pub(crate) fn read_did_request(did: u16) -> Vec<u8> {
    vec![SID_READ_DID, (did >> 8) as u8, did as u8]
}

// ---- answers ----

fn check_negative(response: &[u8], service: u8) -> Result<(), TranslateError> {
    if response.first() == Some(&SID_NEGATIVE) {
        if response.len() == 3 && response[1] == service {
            return Err(TranslateError::Negative {
                service,
                code: response[2],
            });
        }
        return Err(TranslateError::Malformed("unreadable negative response"));
    }
    Ok(())
}

/// One DTC of a ReadDTCInformation answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReportedDtc {
    pub(crate) code: String,
    pub(crate) status: u8,
}

/// The answer to `read_dtc_request`: `59 02 <availability mask>` and then four bytes per DTC.
pub(crate) fn parse_read_dtc_response(
    layout: DtcLayout,
    response: &[u8],
) -> Result<Vec<ReportedDtc>, TranslateError> {
    check_negative(response, SID_READ_DTC)?;
    if response.len() < 3 || response[0] != 0x59 || response[1] != 0x02 {
        return Err(TranslateError::Malformed(
            "not a reportDTCByStatusMask answer",
        ));
    }
    let records = &response[3..];
    if !records.len().is_multiple_of(4) {
        return Err(TranslateError::Malformed(
            "DTC records are not a multiple of four bytes",
        ));
    }
    Ok(records
        .as_chunks::<4>()
        .0
        .iter()
        .map(|r| ReportedDtc {
            code: layout.code([r[0], r[1], r[2]]),
            status: r[3],
        })
        .collect())
}

/// The answer to a clear request: the single byte `54`.
pub(crate) fn parse_clear_response(response: &[u8]) -> Result<(), TranslateError> {
    check_negative(response, SID_CLEAR_DTC)?;
    if response == [0x54] {
        Ok(())
    } else {
        Err(TranslateError::Malformed("not a clear answer"))
    }
}

/// The answer to `read_did_request`: `62`, the identifier, then the data bytes.
pub(crate) fn parse_did_response(response: &[u8], did: u16) -> Result<&[u8], TranslateError> {
    check_negative(response, SID_READ_DID)?;
    if response.len() < 3
        || response[0] != 0x62
        || response[1] != (did >> 8) as u8
        || response[2] != did as u8
    {
        return Err(TranslateError::Malformed(
            "answer is for another identifier",
        ));
    }
    Ok(&response[3..])
}

// ---- configuration ----

fn default_scale() -> f64 {
    1.0
}

/// One data value: which UDS identifier it is and how to scale it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct DataConfig {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) did: u16,
    pub(crate) bytes: usize,
    #[serde(default = "default_scale")]
    pub(crate) scale: f64,
    #[serde(default)]
    pub(crate) offset: f64,
    pub(crate) unit: String,
}

impl DataConfig {
    /// The value of the raw data bytes: big endian, unsigned, `raw * scale + offset`.
    pub(crate) fn decode(&self, data: &[u8]) -> Result<f64, TranslateError> {
        if data.len() != self.bytes || !(1..=4).contains(&self.bytes) {
            return Err(TranslateError::Malformed(
                "data length differs from the configuration",
            ));
        }
        let raw = data.iter().fold(0_u32, |acc, b| (acc << 8) | u32::from(*b));
        Ok(f64::from(raw) * self.scale + self.offset)
    }
}

#[derive(Debug, Deserialize)]
struct EcuEntry {
    dtc_layout: DtcLayout,
}

#[derive(Debug, Deserialize)]
struct DtcText {
    code: String,
    description: String,
}

#[derive(Debug, Deserialize)]
struct RawFile {
    #[serde(default)]
    ecu: HashMap<String, EcuEntry>,
    #[serde(default)]
    dtc: Vec<DtcText>,
    #[serde(default)]
    data: Vec<DataConfig>,
}

/// What the server needs besides the UDS bytes: layouts, descriptions and data definitions.
#[derive(Debug)]
pub(crate) struct DiagnosticData {
    layouts: HashMap<String, DtcLayout>,
    descriptions: HashMap<String, String>,
    data: Vec<DataConfig>,
}

fn validate_data(entries: &[DataConfig]) -> Result<(), String> {
    let mut ids = HashSet::new();
    let mut dids = HashSet::new();
    for entry in entries {
        if !(1..=4).contains(&entry.bytes) {
            return Err(format!("data {}: bytes must be 1 to 4", entry.id));
        }
        if !ids.insert(entry.id.as_str()) {
            return Err(format!("data id {} is listed twice", entry.id));
        }
        if !dids.insert(entry.did) {
            return Err(format!(
                "data identifier {:#06X} is listed twice",
                entry.did
            ));
        }
    }
    Ok(())
}

impl DiagnosticData {
    pub(crate) fn from_toml_str(text: &str) -> Result<Self, String> {
        let raw: RawFile = toml::from_str(text).map_err(|error| error.to_string())?;
        validate_data(&raw.data)?;
        Ok(Self {
            layouts: raw
                .ecu
                .into_iter()
                .map(|(id, entry)| (id, entry.dtc_layout))
                .collect(),
            descriptions: raw
                .dtc
                .into_iter()
                .map(|text| (text.code, text.description))
                .collect(),
            data: raw.data,
        })
    }

    pub(crate) fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        Self::from_toml_str(&text)
    }

    /// The DTC layout of one ECU: its own entry, else `default`, else the SAE J2012 layout.
    pub(crate) fn layout_for(&self, ecu_id: &str) -> DtcLayout {
        self.layouts
            .get(ecu_id)
            .or_else(|| self.layouts.get("default"))
            .copied()
            .unwrap_or(DtcLayout::SaeJ2012)
    }

    pub(crate) fn description(&self, code: &str) -> String {
        self.descriptions
            .get(code)
            .cloned()
            .unwrap_or_else(|| NO_DESCRIPTION.to_string())
    }

    pub(crate) fn data_for(&self, id: &str) -> Option<&DataConfig> {
        self.data.iter().find(|entry| entry.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn config() -> DiagnosticData {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../platform/config/diagnostic-data.toml");
        DiagnosticData::load(&path).expect("diagnostic-data.toml must load")
    }

    #[test]
    fn dtc_layout_round_trips_the_standard_layout() {
        for (code, bytes) in [
            ("P0128", [0x01, 0x28, 0x00]),
            ("P0300", [0x03, 0x00, 0x00]),
            ("C0123", [0x41, 0x23, 0x00]),
            ("B1000", [0x90, 0x00, 0x00]),
            ("B1A2F", [0x9A, 0x2F, 0x00]),
            ("U3FFF", [0xFF, 0xFF, 0x00]),
            ("P0128-1A", [0x01, 0x28, 0x1A]),
        ] {
            assert_eq!(DtcLayout::SaeJ2012.bytes(code), Ok(bytes), "{code}");
            assert_eq!(DtcLayout::SaeJ2012.code(bytes), code);
        }
    }

    #[test]
    fn dtc_layout_rejects_what_it_cannot_encode() {
        for code in [
            "",
            "P4000",
            "P012G",
            "p0128",
            "P012",
            "P01280",
            "P0128-",
            "P0128-1",
            "P0128-+1",
            "P0128-GG",
            "X0128",
            "\u{e9}0128",
        ] {
            assert_eq!(
                DtcLayout::SaeJ2012.bytes(code),
                Err(TranslateError::UnknownDtc),
                "{code:?}"
            );
        }
    }

    #[test]
    fn raw_hex_layout_shows_the_bytes() {
        assert_eq!(DtcLayout::RawHex.code([0x01, 0x28, 0x00]), "012800");
        assert_eq!(DtcLayout::RawHex.bytes("012800"), Ok([0x01, 0x28, 0x00]));
        assert_eq!(DtcLayout::RawHex.bytes("0128ab"), Ok([0x01, 0x28, 0xAB]));
        for code in ["", "01280", "01280G", "0128000"] {
            assert_eq!(
                DtcLayout::RawHex.bytes(code),
                Err(TranslateError::UnknownDtc)
            );
        }
    }

    #[test]
    fn bytes_become_uppercase_hex_text() {
        assert_eq!(to_hex(&[0x19, 0x02, 0xFF]), "1902FF");
        assert_eq!(to_hex(&[0x0A, 0x00]), "0A00");
        assert_eq!(to_hex(&[]), "");
    }

    #[test]
    fn builds_uds_requests() {
        assert_eq!(
            read_dtc_request(ALL_DTC_STATUS_MASK),
            vec![0x19, 0x02, 0xFF]
        );
        assert_eq!(clear_all_request(), vec![0x14, 0xFF, 0xFF, 0xFF]);
        assert_eq!(
            clear_one_request(DtcLayout::SaeJ2012, "P0128"),
            Ok(vec![0x14, 0x01, 0x28, 0x00])
        );
        assert_eq!(
            clear_one_request(DtcLayout::SaeJ2012, "P4000"),
            Err(TranslateError::UnknownDtc)
        );
        assert_eq!(read_did_request(0xF40D), vec![0x22, 0xF4, 0x0D]);
    }

    #[test]
    fn parses_a_read_dtc_answer() {
        let one = [0x59, 0x02, 0xFF, 0x01, 0x28, 0x00, 0x09];
        assert_eq!(
            parse_read_dtc_response(DtcLayout::SaeJ2012, &one),
            Ok(vec![ReportedDtc {
                code: "P0128".to_string(),
                status: 0x09
            }])
        );
        let two = [
            0x59, 0x02, 0xFF, 0x01, 0x28, 0x00, 0x09, 0x90, 0x00, 0x00, 0x08,
        ];
        let parsed = parse_read_dtc_response(DtcLayout::SaeJ2012, &two).expect("two DTCs");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1].code, "B1000");
        assert_eq!(parsed[1].status, 0x08);
        assert_eq!(
            parse_read_dtc_response(DtcLayout::SaeJ2012, &[0x59, 0x02, 0xFF]),
            Ok(vec![])
        );
        // another layout reads the same bytes differently
        assert_eq!(
            parse_read_dtc_response(DtcLayout::RawHex, &one).expect("raw")[0].code,
            "012800"
        );
    }

    #[test]
    fn read_dtc_answer_errors_are_reported() {
        let bad_answers: [&[u8]; 5] = [
            &[],
            &[0x59, 0x02, 0xFF, 0x01, 0x28, 0x00],
            &[0x59, 0x01, 0xFF],
            &[0x62, 0xF4, 0x0D, 0x41],
            &[0x7F, 0x22, 0x31],
        ];
        for bad in bad_answers {
            assert!(
                matches!(
                    parse_read_dtc_response(DtcLayout::SaeJ2012, bad),
                    Err(TranslateError::Malformed(_))
                ),
                "{bad:02X?}"
            );
        }
        assert_eq!(
            parse_read_dtc_response(DtcLayout::SaeJ2012, &[0x7F, 0x19, 0x12]),
            Err(TranslateError::Negative {
                service: 0x19,
                code: 0x12
            })
        );
    }

    #[test]
    fn parses_a_clear_answer() {
        assert_eq!(parse_clear_response(&[0x54]), Ok(()));
        assert_eq!(
            parse_clear_response(&[0x7F, 0x14, 0x31]),
            Err(TranslateError::Negative {
                service: 0x14,
                code: 0x31
            })
        );
        assert!(matches!(
            parse_clear_response(&[]),
            Err(TranslateError::Malformed(_))
        ));
        assert!(matches!(
            parse_clear_response(&[0x54, 0x00]),
            Err(TranslateError::Malformed(_))
        ));
    }

    #[test]
    fn reads_speed_through_the_configuration() {
        let config = config();
        let speed = config
            .data_for("vehicle-speed")
            .expect("vehicle-speed is configured");
        assert_eq!(speed.did, 0xF40D);

        let data = parse_did_response(&[0x62, 0xF4, 0x0D, 0x41], speed.did).expect("answer");
        assert_eq!(speed.decode(data), Ok(65.0));

        assert!(matches!(
            parse_did_response(&[0x62, 0xF4, 0x0E, 0x41], speed.did),
            Err(TranslateError::Malformed(_))
        ));
        assert_eq!(
            parse_did_response(&[0x7F, 0x22, 0x31], speed.did),
            Err(TranslateError::Negative {
                service: 0x22,
                code: 0x31
            })
        );
        // two bytes where the configuration says one
        assert!(matches!(
            speed.decode(&[0x00, 0x41]),
            Err(TranslateError::Malformed(_))
        ));
    }

    #[test]
    fn scaling_uses_scale_and_offset() {
        let entry = DataConfig {
            id: "x".to_string(),
            name: "x".to_string(),
            did: 0xF000,
            bytes: 2,
            scale: 0.5,
            offset: -40.0,
            unit: "C".to_string(),
        };
        assert_eq!(entry.decode(&[0x01, 0x00]), Ok(88.0));
    }

    #[test]
    fn config_file_matches_the_virtual_ecu_seed() {
        let config = config();
        assert_eq!(
            config.description("P0128"),
            "Coolant thermostat temperature below threshold"
        );
        assert_eq!(
            config.description("B1000"),
            "Body control configuration fault"
        );
        assert_eq!(config.description("P9999"), NO_DESCRIPTION);
        let speed = config.data_for("vehicle-speed").expect("vehicle-speed");
        assert_eq!(speed.name, "vehicle_speed");
        assert_eq!(speed.unit, "km/h");
        assert_eq!((speed.bytes, speed.scale, speed.offset), (1, 1.0, 0.0));
        assert_eq!(config.layout_for("ECM"), DtcLayout::SaeJ2012);
        assert_eq!(config.layout_for("BCM"), DtcLayout::SaeJ2012);
        assert!(config.data_for("unknown").is_none());
    }

    #[test]
    fn layout_is_chosen_per_ecu() {
        let config = DiagnosticData::from_toml_str(
            "[ecu.default]\ndtc_layout = \"sae-j2012\"\n[ecu.HVAC]\ndtc_layout = \"raw-hex\"\n",
        )
        .expect("valid configuration");
        assert_eq!(config.layout_for("HVAC"), DtcLayout::RawHex);
        assert_eq!(config.layout_for("ECM"), DtcLayout::SaeJ2012);

        let empty = DiagnosticData::from_toml_str("").expect("empty configuration");
        assert_eq!(empty.layout_for("ECM"), DtcLayout::SaeJ2012);
    }

    #[test]
    fn configuration_errors_are_reported() {
        let data = |extra: &str| {
            format!("[[data]]\nid = \"a\"\nname = \"a\"\ndid = 1\nunit = \"u\"\n{extra}")
        };
        assert!(
            DiagnosticData::from_toml_str("[ecu.default]\ndtc_layout = \"iso-9999\"\n").is_err()
        );
        assert!(DiagnosticData::from_toml_str(&data("bytes = 0\n")).is_err());
        assert!(DiagnosticData::from_toml_str(&data("bytes = 5\n")).is_err());
        assert!(DiagnosticData::from_toml_str(&data("bytes = 1\n")).is_ok());
        let twice = format!("{}{}", data("bytes = 1\n"), data("bytes = 1\n"));
        assert!(DiagnosticData::from_toml_str(&twice).is_err());
    }
}
