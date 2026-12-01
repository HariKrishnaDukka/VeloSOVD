//! Raw UDS diagnostic passthrough handler.

use super::*;
use crate::uds_policy::*;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};

pub(crate) async fn diagnostic_request(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<UdsDiagnosticRequest>,
) -> Result<Json<UdsDiagnosticResponse>, StatusCode> {
    let normalized_payload = validate_payload_hex(&request.payload_hex)?;
    check_raw_uds_policy(&normalized_payload)?;

    let normalized_request = UdsDiagnosticRequest {
        payload_hex: normalized_payload,
    };

    let concrete = state.backend();
    let backend: &dyn EcuBackend = &concrete;
    let result = backend
        .request(&id, &normalized_request)
        .await
        .map_err(|error| error.status())?;

    Ok(Json(result))
}
