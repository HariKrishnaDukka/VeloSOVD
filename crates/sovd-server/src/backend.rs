//! ECU backend interface: the one place that knows HOW central reaches an ECU.
//!
//! In C terms this is a small function-pointer table (a HAL): the routes call
//! `list_ecus`, `ecu_info` and `request` and never learn whether the ECU is a virtual
//! ECU behind a zonal HTTP service, a CAN node (ISO-TP) or a DoIP entity. Only the
//! implementation changes between project phases; the routes, Studio and the tests of
//! the REST behaviour do not.
//!
//! Rules for this interface:
//! - It has no method that creates or injects faults (SIL rule). Fault injection into
//!   virtual-ecu lives outside the SOVD API.
//! - `ZonalHttpBackend` is the only implementation today: the HTTPS/mTLS REST path to the
//!   zonal service of virtual-ecu, moved here unchanged from the routes.
//! - Faults, data values and the clear-faults operation still use that HTTP path directly
//!   in the routes; they move behind this interface in the next step.

use crate::models::{UdsDiagnosticRequest, UdsDiagnosticResponse};
use axum::http::StatusCode;
use diagnostic_common::EcuInfo;
use reqwest::Client;
use std::{future::Future, pin::Pin};
use vehicle_topology::VehicleTopology;

/// Why a backend call failed. `status` gives the HTTP status central has always answered.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BackendError {
    /// The ECU id is not in the topology.
    UnknownEcu,
    /// The topology names a zone that does not exist.
    Misconfigured,
    /// The ECU or its zonal service could not be reached, or answered an error status.
    Unreachable,
    /// The ECU side answered this HTTP status; it is passed on as it is.
    Upstream(u16),
    /// The answer could not be read.
    Malformed,
}

impl BackendError {
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::UnknownEcu => StatusCode::NOT_FOUND,
            Self::Misconfigured => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Unreachable | Self::Malformed => StatusCode::BAD_GATEWAY,
            Self::Upstream(code) => StatusCode::from_u16(*code).unwrap_or(StatusCode::BAD_GATEWAY),
        }
    }
}

/// A boxed future so the interface can be used as `&dyn EcuBackend`.
pub(crate) type BackendFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, BackendError>> + Send + 'a>>;

pub(crate) trait EcuBackend: Send + Sync {
    /// Every ECU the backend can see, in no particular order.
    fn list_ecus(&self) -> BackendFuture<'_, Vec<EcuInfo>>;

    /// One ECU. Also the "is it reachable" probe.
    fn ecu_info<'a>(&'a self, ecu: &'a str) -> BackendFuture<'a, EcuInfo>;

    /// Send one UDS request (already validated and normalised by the caller).
    fn request<'a>(
        &'a self,
        ecu: &'a str,
        request: &'a UdsDiagnosticRequest,
    ) -> BackendFuture<'a, UdsDiagnosticResponse>;
}

/// The existing path: HTTP(S) to the zonal service of each zone (virtual-ecu).
pub(crate) struct ZonalHttpBackend<'a> {
    client: &'a Client,
    topology: &'a VehicleTopology,
    scheme: &'static str,
    port: u16,
}

impl<'a> ZonalHttpBackend<'a> {
    pub(crate) fn new(
        client: &'a Client,
        topology: &'a VehicleTopology,
        scheme: &'static str,
        port: u16,
    ) -> Self {
        Self {
            client,
            topology,
            scheme,
            port,
        }
    }

    /// `scheme://zonal-ip:port/ecus/<id>` for one ECU.
    pub(crate) fn ecu_url(&self, ecu_id: &str) -> Result<String, BackendError> {
        let ecu = self
            .topology
            .ecus
            .iter()
            .find(|ecu| ecu.id == ecu_id)
            .ok_or(BackendError::UnknownEcu)?;
        let zone = self
            .topology
            .zones
            .iter()
            .find(|zone| zone.id == ecu.zone)
            .ok_or(BackendError::Misconfigured)?;
        Ok(format!(
            "{}://{}:{}/ecus/{}",
            self.scheme, zone.zonal_ip, self.port, ecu.id
        ))
    }
}

impl EcuBackend for ZonalHttpBackend<'_> {
    fn list_ecus(&self) -> BackendFuture<'_, Vec<EcuInfo>> {
        Box::pin(async move {
            let mut result = Vec::new();
            for zone in &self.topology.zones {
                let url = format!("{}://{}:{}/ecus", self.scheme, zone.zonal_ip, self.port);
                let response = self
                    .client
                    .get(url)
                    .send()
                    .await
                    .map_err(|_| BackendError::Unreachable)?
                    .error_for_status()
                    .map_err(|_| BackendError::Unreachable)?;
                let mut zone_ecus = response
                    .json::<Vec<EcuInfo>>()
                    .await
                    .map_err(|_| BackendError::Malformed)?;
                result.append(&mut zone_ecus);
            }
            Ok(result)
        })
    }

    fn ecu_info<'a>(&'a self, ecu: &'a str) -> BackendFuture<'a, EcuInfo> {
        Box::pin(async move {
            let url = self.ecu_url(ecu)?;
            let response = self
                .client
                .get(url)
                .send()
                .await
                .map_err(|_| BackendError::Unreachable)?
                .error_for_status()
                .map_err(|_| BackendError::Unreachable)?;
            response
                .json::<EcuInfo>()
                .await
                .map_err(|_| BackendError::Malformed)
        })
    }

    fn request<'a>(
        &'a self,
        ecu: &'a str,
        request: &'a UdsDiagnosticRequest,
    ) -> BackendFuture<'a, UdsDiagnosticResponse> {
        Box::pin(async move {
            let url = self.ecu_url(ecu)?;
            let response = self
                .client
                .post(format!("{url}/diagnostics/requests"))
                .json(request)
                .send()
                .await
                .map_err(|_| BackendError::Unreachable)?;
            if !response.status().is_success() {
                return Err(BackendError::Upstream(response.status().as_u16()));
            }
            response
                .json::<UdsDiagnosticResponse>()
                .await
                .map_err(|_| BackendError::Malformed)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn topology() -> VehicleTopology {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../platform/config/vehicle-topology.toml");
        VehicleTopology::load(&path).expect("Test topology must load")
    }

    #[test]
    fn error_status_mapping_is_unchanged() {
        assert_eq!(BackendError::UnknownEcu.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            BackendError::Misconfigured.status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(BackendError::Unreachable.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(BackendError::Malformed.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(BackendError::Upstream(403).status(), StatusCode::FORBIDDEN);
        assert_eq!(BackendError::Upstream(404).status(), StatusCode::NOT_FOUND);
        // an invalid status from the ECU side never leaks through
        assert_eq!(BackendError::Upstream(99).status(), StatusCode::BAD_GATEWAY);
    }

    #[test]
    fn ecu_url_follows_the_topology() {
        let topology = topology();
        let client = Client::new();
        let backend = ZonalHttpBackend::new(&client, &topology, "https", 9001);
        let ecm = topology
            .ecus
            .iter()
            .find(|e| e.id == "ECM")
            .expect("ECM in test topology");
        let zone = topology
            .zones
            .iter()
            .find(|z| z.id == ecm.zone)
            .expect("zone of ECM");
        assert_eq!(
            backend.ecu_url("ECM").expect("known ECU"),
            format!("https://{}:9001/ecus/ECM", zone.zonal_ip)
        );
        assert_eq!(backend.ecu_url("NOPE"), Err(BackendError::UnknownEcu));
    }

    #[tokio::test]
    async fn unknown_ecu_is_refused_without_network() {
        let topology = topology();
        let client = Client::new();
        let concrete = ZonalHttpBackend::new(&client, &topology, "http", 9);
        // the routes only ever see this view of the backend
        let backend: &dyn EcuBackend = &concrete;
        let request = UdsDiagnosticRequest {
            payload_hex: "22F190".to_string(),
        };
        assert_eq!(
            backend.ecu_info("NOPE").await.unwrap_err(),
            BackendError::UnknownEcu
        );
        assert_eq!(
            backend.request("NOPE", &request).await.unwrap_err(),
            BackendError::UnknownEcu
        );
    }
}
