//! UDS ClearDiagnosticInformation (0x14), demonstrator subset.
//!
//! Supported: the all-DTC group (0xFFFFFF) and one stored DTC given by its three-byte value.
//! Any other group value, and a DTC that is not stored, answers NRC 0x31 (requestOutOfRange).

use crate::{DtcStore, response};

pub fn handle(payload: &[u8], store: &DtcStore) -> Option<Vec<u8>> {
    if payload.len() != 4 {
        return Some(response::negative_response(0x14, 0x13));
    }

    let group = ((payload[1] as u32) << 16) | ((payload[2] as u32) << 8) | payload[3] as u32;

    let mut entries = match store.lock() {
        Ok(entries) => entries,
        Err(_) => return Some(response::negative_response(0x14, 0x22)),
    };

    if group == 0x00FF_FFFF {
        entries.clear();
        return Some(vec![0x54]);
    }

    let before = entries.len();
    entries.retain(|entry| entry.dtc != group);
    if entries.len() == before {
        return Some(response::negative_response(0x14, 0x31));
    }

    Some(vec![0x54])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DtcEntry, new_dtc_store};

    #[test]
    fn clears_shared_dtc_store() {
        let store = new_dtc_store(vec![DtcEntry {
            dtc: 0x000128,
            code: "P0128".into(),
            description: "Coolant temperature".into(),
            status: 0x09,
        }]);
        assert_eq!(handle(&[0x14, 0xFF, 0xFF, 0xFF], &store), Some(vec![0x54]));
        assert!(store.lock().unwrap().is_empty());
    }

    #[test]
    fn clears_one_stored_dtc_and_keeps_the_others() {
        let entry = |dtc: u32, code: &str| DtcEntry {
            dtc,
            code: code.into(),
            description: "test".into(),
            status: 0x09,
        };
        let store = new_dtc_store(vec![entry(0x012800, "P0128"), entry(0x030000, "P0300")]);

        assert_eq!(handle(&[0x14, 0x01, 0x28, 0x00], &store), Some(vec![0x54]));
        let left = store.lock().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].code, "P0300");
    }

    #[test]
    fn unknown_dtc_is_refused_and_the_store_is_untouched() {
        let store = new_dtc_store(vec![DtcEntry {
            dtc: 0x012800,
            code: "P0128".into(),
            description: "test".into(),
            status: 0x09,
        }]);

        assert_eq!(
            handle(&[0x14, 0x04, 0x00, 0x00], &store),
            Some(vec![0x7F, 0x14, 0x31])
        );
        assert_eq!(store.lock().unwrap().len(), 1);
    }

    #[test]
    fn rejects_unsupported_group() {
        let store = new_dtc_store(Vec::new());
        assert_eq!(
            handle(&[0x14, 0x00, 0x00, 0x01], &store),
            Some(vec![0x7F, 0x14, 0x31])
        );
    }

    #[test]
    fn clearing_empty_store_returns_positive_response() {
        let store = new_dtc_store(Vec::new());

        assert_eq!(handle(&[0x14, 0xFF, 0xFF, 0xFF], &store), Some(vec![0x54]));
        assert!(store.lock().unwrap().is_empty());
    }

    #[test]
    fn rejects_invalid_request_length_with_nrc_13() {
        let store = new_dtc_store(Vec::new());

        assert_eq!(
            handle(&[0x14, 0xFF, 0xFF], &store),
            Some(vec![0x7F, 0x14, 0x13])
        );
    }
}
