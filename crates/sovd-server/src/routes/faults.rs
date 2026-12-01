//! Fault (DTC) read, delete and clear handlers.

use super::*;
use crate::uds_translate::{self, ALL_DTC_STATUS_MASK};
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

pub(crate) async fn delete_faults(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, SovdApiError> {
    let url = resolve_ecu_url(&state, &id).map_err(|status| SovdApiError {
        status,
        error: SovdGenericError {
            error_code: "not-found".to_string(),
            message: format!("ECU '{id}' is not configured"),
            vendor_code: None,
        },
    })?;

    let response = state
        .client
        .delete(format!("{url}/diagnostics/faults"))
        .send()
        .await
        .map_err(|error| SovdApiError::from(ClearFaultError::Transport(error.to_string())))?;

    let status = response.status();

    if !status.is_success() {
        let status = StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let error = response
            .json::<SovdGenericError>()
            .await
            .unwrap_or_else(|_| SovdGenericError {
                error_code: "uds-transport-error".to_string(),
                message: format!(
                    "Zonal fault collection DELETE returned HTTP {}",
                    status.as_u16()
                ),
                vendor_code: None,
            });
        return Err(SovdApiError { status, error });
    }

    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn delete_fault(
    State(state): State<AppState>,
    Path((id, fault_code)): Path<(String, String)>,
) -> Result<StatusCode, StatusCode> {
    let url = resolve_ecu_url(&state, &id)?;

    let response = state
        .client
        .delete(format!("{url}/diagnostics/faults/{fault_code}"))
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;

    let status = response.status();

    if !status.is_success() {
        return Err(StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY));
    }

    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn clear_faults(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<OperationResult>, SovdApiError> {
    let url = resolve_ecu_url(&state, &id).map_err(|status| SovdApiError {
        status,
        error: SovdGenericError {
            error_code: "not-found".to_string(),
            message: format!("ECU '{id}' is not configured"),
            vendor_code: None,
        },
    })?;

    invoke_clear_faults(
        &state.client,
        format!("{url}/diagnostics/operations/clear-faults"),
    )
    .await
    .map_err(SovdApiError::from)?;

    Ok(Json(OperationResult {
        operation: "clear_faults".to_string(),
        success: true,
        message: format!("{id} fault memory cleared"),
    }))
}
