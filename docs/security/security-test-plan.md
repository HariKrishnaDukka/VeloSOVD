# Security test plan (S0 outline)

Status: outline from S0. Each stage gets its detail when it starts. Nothing here has been run for this track yet.

## Scope areas and stages

Areas are the ten rows of the scope document's Table 1.

| Area | Stage | Note |
|---|---|---|
| 1 HTTPS / TLS | S1 | testssl.sh against central, auth-service and the zonal service |
| 2 mTLS / X.509 | S1 | missing, untrusted, expired and revoked certificates; certificate lifecycle |
| 3 Authentication | S1 | brute force, token validation, session expiry, bypass attempts |
| 4 Authorization / RBAC | S2 | role matrix against `required_role`, privilege escalation |
| 5 REST API / SOVD | S2 | malformed input, access control, information leakage, API abuse |
| 6 UDS / DoIP | S3 | restricted services, SecurityAccess, malformed requests |
| 7 CAN / ISO-TP | S3 and S4 | fuzzing in S3; replay and flooding in S4 |
| 8 Network | S4 | zonal and namespace isolation; exposed ports |
| 9 Linux / backend | S1 and S4 | dependencies and secrets in S1; permissions and helpers in S4; Redis and Nginx not present in P1 |
| 10 Availability / DoS | S2 and S5 | request flooding first; full DoS and recovery in S5 |

The scope document's independent third-party validation (its Table 7, stage 6) is not part of S0 to S5.

## Baseline gap list (from S0)

| Gap | Slot | Deviation |
|---|---|---|
| No certificate revocation (CRL or OCSP) | S1 | DEV-SECT-01 |
| Certificate rejection checks exist only in the manual harness `tools/run_local_checks.sh` | S1 | DEV-SECT-02 |
| No request rate limit on auth-service; lockout is per account and in memory | S1 | DEV-SECT-03 |
| No per-client rate limit on sovd-server | S2 | DEV-SECT-04 |
| No unit tests or fuzz target for `isotp.rs` | S3 | DEV-SECT-05 |
| No test proving FRONT cannot reach REAR; no firewall rules | S4 | DEV-SECT-06 |
| No `npm audit` step in CI (added in S1; first CI run pending) | S1 | DEV-SECT-07 |
| `sovd-studio/src-tauri/Cargo.lock` not audited in CI; two vulnerabilities found by a manual audit (F-001, F-002) | S1 | DEV-SECT-08 |
| Advisory warnings in the Tauri GTK3 stack (glib, proc-macro-error, chrono) | tracked | DEV-SECT-09 |

## Note for S3

`crates/virtual-ecu/src/isotp.rs` is 266 lines of socket glue: the Linux kernel performs ISO-TP segmentation, reassembly and flow control. A fuzz target on that file mainly covers payload handling and its `unsafe` blocks. The more valuable fuzz targets are expected to be `uds_dispatcher.rs` (request bytes to response) and the frame parsers of `doip-gateway`. The choice is made when S3 starts.

## Tools named in the scope document

ZAP, Burp Suite, Nmap, testssl.sh, OpenSSL, Wireshark, Scapy, cargo-audit, cargo-fuzz, Trivy. In use today: OpenSSL (certificate generation), cargo-audit and cargo-deny (CI). Trivy applies only if container images are introduced.

## Deliverables of the scope document

| Deliverable | Where |
|---|---|
| Security test plan | this file |
| Attack surface assessment | `attack-surface.md` |
| Vulnerability assessment report, penetration testing report, remediation report, retest report | S5 (findings register until then) |
| Residual risk register | `residual-risk-register.csv` |
| Cybersecurity assessment report | S5 |
