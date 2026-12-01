//! Shared application state and ECU address resolution.

use crate::backend::ZonalHttpBackend;
use crate::execution::manager::ExecutionManager;
use crate::uds_translate::DiagnosticData;
use axum::http::StatusCode;
use reqwest::Client;
use std::sync::Arc;
use tokio::sync::OnceCell;
use vehicle_topology::VehicleTopology;

pub(crate) const EXECUTION_HISTORY_CAPACITY: usize = 128;

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) client: Client,
    pub(crate) topology: VehicleTopology,
    pub(crate) zonal_http_port: u16,
    pub(crate) zonal_scheme: &'static str,
    pub(crate) execution_manager: Arc<OnceCell<ExecutionManager>>,
    /// UDS interpretation: DTC layout per ECU, fault descriptions, data definitions.
    pub(crate) diagnostic_data: Arc<DiagnosticData>,
}

impl AppState {
    /// The ECU backend in use. Today the only one is the zonal HTTP path; the routes use it
    /// through the `EcuBackend` trait and do not depend on that.
    pub(crate) fn backend(&self) -> ZonalHttpBackend<'_> {
        ZonalHttpBackend::new(
            &self.client,
            &self.topology,
            self.zonal_scheme,
            self.zonal_http_port,
        )
    }
}

pub(crate) fn resolve_ecu_url(state: &AppState, ecu_id: &str) -> Result<String, StatusCode> {
    state
        .backend()
        .ecu_url(ecu_id)
        .map_err(|error| error.status())
}
