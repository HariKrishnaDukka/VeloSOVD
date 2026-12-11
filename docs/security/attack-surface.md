# Attack surface (S0)

Phase P1: everything runs on one Linux PC. Source reviewed: `main` at `b201ceb`. This list is the result of reading code, configuration and scripts. **It is analysis; nothing in it was tested for S0.** The "Evidence" column names checks that already exist; it does not say that they pass.

## Assets

| ID | Asset |
|---|---|
| A-01 | Private keys and CA material of the development PKI |
| A-02 | User names, password hashes and the user store |
| A-03 | The token signing key and issued user tokens |
| A-04 | Diagnostic data and operations of the five virtual ECUs (faults, values, clear-faults) |
| A-05 | The central audit log and the login event log |
| A-06 | Availability of central, auth-service and the zonal services |
| A-07 | The Studio session (token) inside the Rust process |
| A-08 | The dependency and build chain |
| A-09 | Traffic on the zone buses (ISO-TP on vcan, DoIP) |
| A-10 | Configuration: access policy, topology, Studio configuration, environment variables |

## Trust boundaries

| ID | Boundary |
|---|---|
| TB-01 | Studio web view and Studio Rust core (IPC allow-list) |
| TB-02 | Studio host and central: mTLS (TLS 1.3) plus a user token, through the host tunnels |
| TB-03 | Central and the zonal services: mTLS between namespaces |
| TB-04 | Zonal service and the ECU buses (ISO-TP, DoIP) |
| TB-05 | The namespaces and the rest of the host (files, sudo, tunnels) |
| TB-06 | Repository, CI and dependencies |

## Interfaces

| ID | Interface | Where | Protocol | Authentication | Controls in place | Existing checks |
|---|---|---|---|---|---|---|
| AS-01 | Central REST API (`/api`, `/sovd/v1`, health, topology) | sovd-server in `sdv-central-ns`, `0.0.0.0:8010`; from the host through the tunnel `127.0.0.1:18010` | HTTPS, TLS 1.3 only, mTLS | Device certificate (client CA); user token for devices marked `require_user_token` | Role per method and path; raw UDS allow-list (0x10, 0x19, 0x22, 0x3E); 64 concurrent requests, 10 s, 16 KiB; hash-chained audit | Cert rejection checks in `tools/run_local_checks.sh`; unit tests in `sovd-server::authz` |
| AS-02 | auth-service login (`/token`) | auth-service in `sdv-central-ns`, `0.0.0.0:8020`; host tunnel `127.0.0.1:18020` | HTTPS, TLS 1.3, mTLS required; OAuth2 password grant | Device certificate, then user name and password | argon2id hashes; lockout after 5 failures per account for 15 minutes (in memory); same error for unknown user and wrong password; tokens ES256, 15 minutes | Unit tests in `auth-service::login` and `sovd-auth`; no request rate limit |
| AS-03 | Zonal REST of the virtual ECUs | virtual-ecu in `sdv-front-ns` and `sdv-rear-ns`, `0.0.0.0:9001` (default `SDV_HTTP_BIND`) | HTTPS, TLS 1.3 only, mTLS | Client certificate (central) | Reachable only through the namespace links in P1 | Harness checks (`tools/run_local_checks.sh`) |
| AS-04 | DoIP | virtual-ecu, zonal address only, TCP 13400 | Plain TCP (no TLS) | Routing activation type 0x00 only; no tester authentication | Bound to the zone address; namespace isolation | Unit tests in `doip-gateway`; live harness check of routing activation |
| AS-05 | CAN / ISO-TP | `vcan-front`, `vcan-rear` inside the zone namespaces; kernel `can-isotp` | ISO-TP over virtual CAN | None (CAN carries no authentication) | Interfaces exist only inside the zone namespace; `isotp.rs` is socket glue, the kernel does segmentation and flow control | Live harness check of multi-frame transfer; no unit tests in `isotp.rs` |
| AS-06 | Namespaces and links | `sdv-central-ns`, `sdv-front-ns`, `sdv-rear-ns`; point-to-point links `10.77.10.0/30` and `10.77.10.4/30` | IP over veth | None | Separation by topology; the setup script adds no firewall rules and enables no forwarding | Connectivity pings in the harness; no isolation test |
| AS-07 | Host tunnels | `tools/studio_tunnels.sh`: socat on `127.0.0.1:18010` and `18020`, started with sudo | TCP forwarders | None at the tunnel; mTLS applies end to end | Loopback only; development topology | Used in live runs (DEV-STU-02) |
| AS-08 | Studio web view to Rust core | Tauri commands inside the Studio process | In-process IPC | Logged-in session in the Rust process | Allow-listed paths, methods and body size; token and device key stay in Rust; strict CSP in `tauri.conf.json` | Unit tests in `studio-core::session` |
| AS-09 | Studio device key and configuration | `pki/dev/studio/*.key`, `platform/config/studio.toml` | Files | File access of the OS user | Development PKI only | Not reviewed in S0 (DEV-STU-03) |
| AS-10 | Vite dev server and browser dev mode | `127.0.0.1:5173` | HTTP, development only | None | Requests to central fail without a client certificate (DEV-STU-04, DEV-FE-01) | Observed in a live run |
| AS-11 | Development PKI and token signing key | `pki/dev`, created by `tools/security/generate_dev_pki.sh` and `generate_auth_keys.sh` | Files (P-256 keys; leaf certificates valid 365 days; CAs 3650 days) | File access of the OS user | Development only; keys unencrypted | File permissions not reviewed in S0 |
| AS-12 | User store and management CLI | `auth/users.toml`, `auth-service user ...` | File, stdin | OS user | argon2id hashes, atomic write, owner-only | Unit tests in `auth-service::store`; CLI reads passwords from stdin with echo (DEV-AUTH-04) |
| AS-13 | Audit and login logs | `audit/central-audit.jsonl` (rotation at 10 MiB), `auth-events.jsonl` | Files | OS user | Central chain verified by `sovd-server --verify-audit`; login events are not chained (DEV-AUTH-01) | Chain check run in live runs |
| AS-14 | Supply chain and CI | `Cargo.lock`, `sovd-studio/package-lock.json`, `.github/workflows/ci.yml` | GitHub Actions | Repository access | `cargo audit` and `cargo deny` in CI (`deny.toml`, no advisory ignores); lockfiles; 14-day dependency age rule (`tools/check_dep_age.py`) | `npm audit` step added in S1 (first CI run pending); the Tauri lockfile is not audited in CI (DEV-SECT-08); findings F-001 and F-002 |
| AS-15 | Privileged helper scripts | `tools/dev_stack.sh`, `setup_sovd_network.sh`, `studio_tunnels.sh` (run as root) | Shell | sudo | Development only | Not reviewed in S0 |
| AS-16 | Virtual ECU control socket | virtual-ecu, only when `SDV_CONTROL_SOCKET` is set (dev stack: `$RUN/front.ctl`, `rear.ctl`) | Text lines over a Unix socket | File permissions only (mode 0600; the dev stack gives the socket to the user who ran sudo) | Off unless the variable is set; 256-byte line limit; 5 s read timeout; a path that is not a socket is refused (DEV-UDS-08) | Unit tests in `crates/virtual-ecu/src/control.rs`; not tested live |
| AS-17 | Vehicle panel window | `vehicle-panel` (Tauri app, development only) | Tauri commands from its own page; text lines to the control sockets of AS-16 | None of its own; the socket file mode 0600 decides (AS-16); the window runs as the user who owns the sockets | CSP allows only the bundled page; core window permissions only; command words are checked before they reach a socket (DEV-UDS-10) | Unit tests in `crates/vehicle-panel-core`; window not tested live |

## Not present in P1

These components are named in the scope document and do not exist in this project. They produce no findings. They are listed so that a later phase adds them to this file when they appear.

| Component | Status |
|---|---|
| Nginx reverse proxy | No configuration, container or mention in the repository. Central terminates TLS itself. |
| Redis backend | Not used. Sessions and lockout counters live in process memory. |
| Wi-Fi or workshop network | Not present. `workshop-viewer` is only a certificate identity in `platform/config/access-policy.toml`. |
| Container images (and Trivy) | No Dockerfile or compose file; only a `.dockerignore`. |
| Real CAN hardware, automotive Ethernet, software update (UNECE R156 scope) | Not part of phase P1 (all virtual); real hardware starts with P2 and P3. |

## Limits of this list

It covers what is in the repository on the date above. It does not cover the host operating system, the kernel modules, or any deployment outside the development setup. File permissions of keys and logs were not reviewed.
