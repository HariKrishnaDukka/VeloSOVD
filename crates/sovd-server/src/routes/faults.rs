//! Fault (DTC) read, delete and clear handlers.

use super::*;
use crate::uds_translate::{self, ALL_DTC_STATUS_MASK, TranslateError};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use diagnostic_common::{DiagnosticFault, OperationResult};

/// Send UDS bytes to one ECU through the backend and return the answer bytes.
pub(crate) async fn uds_exchange(
    state: &AppState,
    ecu: &str,
    payload: &[u8],
) -> Result<Vec<u8>, StatusCode> {
    let request = UdsDiagnosticRequest {
        payload_hex: uds_translate::to_hex(payload),
    };
    let concrete = state.backend();
    let backend: &dyn EcuBackend = &concrete;
    let response = backend
        .request(ecu, &request)
        .await
        .map_err(|error| error.status())?;
    let response_hex = response.response_hex.ok_or(StatusCode::BAD_GATEWAY)?;
    decode_uds_response_hex(&response_hex).map_err(|_| StatusCode::BAD_GATEWAY)
}

/// The fault memory of one ECU, read with UDS ReadDTCInformation (0x19 0x02).
async fn read_faults(state: &AppState, ecu: &str) -> Result<Vec<DiagnosticFault>, StatusCode> {
    let layout = state.diagnostic_data.layout_for(ecu);
    let answer = uds_exchange(
        state,
        ecu,
        &uds_translate::read_dtc_request(ALL_DTC_STATUS_MASK),
    )
    .await?;
    let reported = uds_translate::parse_read_dtc_response(layout, &answer)
        .map_err(|_| StatusCode::BAD_GATEWAY)?;

    Ok(reported
        .into_iter()
        .map(|dtc| DiagnosticFault {
            description: state.diagnostic_data.description(&dtc.code),
            active: dtc.status & 0x01 != 0,
            status: dtc.status,
            code: dtc.code,
        })
        .collect())
}

pub(crate) async fn faults(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<FaultQuery>,
) -> Result<Json<Vec<DiagnosticFault>>, StatusCode> {
    let all_faults = read_faults(&state, &id).await?;

    let filtered_faults = all_faults
        .into_iter()
        .filter(|fault| query.active.is_none_or(|active| fault.active == active))
        .collect();

    Ok(Json(filtered_faults))
}

pub(crate) async fn fault_by_code(
    State(state): State<AppState>,
    Path((id, fault_code)): Path<(String, String)>,
) -> Result<Json<DiagnosticFault>, StatusCode> {
    read_faults(&state, &id)
        .await?
        .into_iter()
        .find(|fault| fault.code == fault_code)
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

/// Clear the whole fault memory of an ECU through the backend (UDS 14 FF FF FF).
async fn clear_all(state: &AppState, ecu: &str) -> Result<(), ClearFaultError> {
    let concrete = state.backend();
    let backend: &dyn EcuBackend = &concrete;
    clear_all_faults(backend, ecu).await
}

fn ecu_not_found(status: StatusCode, id: &str) -> SovdApiError {
    SovdApiError {
        status,
        error: SovdGenericError {
            error_code: "not-found".to_string(),
            message: format!("ECU '{id}' is not configured"),
            vendor_code: None,
        },
    }
}

pub(crate) async fn delete_faults(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, SovdApiError> {
    resolve_ecu_url(&state, &id).map_err(|status| ecu_not_found(status, &id))?;

    clear_all(&state, &id).await.map_err(SovdApiError::from)?;

    Ok(StatusCode::NO_CONTENT)
}

/// Clear one fault with UDS ClearDiagnosticInformation for that DTC (14 <three bytes>).
pub(crate) async fn delete_fault(
    State(state): State<AppState>,
    Path((id, fault_code)): Path<(String, String)>,
) -> Result<StatusCode, StatusCode> {
    let layout = state.diagnostic_data.layout_for(&id);
    // A code that the layout cannot encode cannot be stored, so it is not found.
    let request =
        uds_translate::clear_one_request(layout, &fault_code).map_err(|_| StatusCode::NOT_FOUND)?;
    let answer = uds_exchange(&state, &id, &request).await?;

    match uds_translate::parse_clear_response(&answer) {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        // requestOutOfRange: the ECU does not hold that DTC
        Err(TranslateError::Negative { code: 0x31, .. }) => Err(StatusCode::NOT_FOUND),
        Err(_) => Err(StatusCode::BAD_GATEWAY),
    }
}

pub(crate) async fn clear_faults(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<OperationResult>, SovdApiError> {
    resolve_ecu_url(&state, &id).map_err(|status| ecu_not_found(status, &id))?;

    clear_all(&state, &id).await.map_err(SovdApiError::from)?;

    Ok(Json(OperationResult {
        operation: "clear_faults".to_string(),
        success: true,
        message: format!("{id} fault memory cleared"),
    }))
}
