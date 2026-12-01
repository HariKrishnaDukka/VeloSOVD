# Evidence: S0 lightweight threat analysis and attack-surface list (2026-12-01)

**Scope:** the first stage of the security track: assets, trust boundaries, interfaces, a lightweight threat analysis and the baseline gap list. Documents only.
**Method:** document review. The repository at `main` `b201ceb` was read: source of `sovd-server`, `virtual-ecu`, `doip-gateway`, `auth-service`, `sovd-auth`, `studio-core` and the Studio shell; `platform/config/*.toml`; `tools/*.sh`; `tools/security/*.sh`; `deny.toml`; `.github/workflows/ci.yml`; `docs/sovd_deviations.md`; `docs/requirements/requirements.csv`.
**Commit reviewed:** `b201ceb`.
**Output:** `docs/security/` (README, attack-surface, tara-lite, threat-register, findings-register, residual-risk-register, security-test-plan); deviations `DEV-SECT-01` to `DEV-SECT-07` in `docs/sovd_deviations.md` section 14.

**Nothing was tested, run or measured for S0.** No tool from the scope document was used. The threat ratings are analysis ("analysis, not tested") and are not findings. No requirement row was added, because no row can name a test yet.

This record does not establish ISO/SAE 21434, UNECE R155 or R156 compliance, SOVD (ISO 17978) conformance or any certification.

## What the review found (facts read from the repository)

| # | Question | Answer | Where |
|---|---|---|---|
| 1 | Nginx, Redis, a Wi-Fi or workshop network, container images | None present (only a `.dockerignore`; `workshop-viewer` is a certificate identity, not a network) | repository search |
| 2 | Zonal network namespaces and an isolation test | Namespaces present; no isolation test (the harness only pings central to each zone); no firewall rules | `tools/setup_sovd_network.sh`, `tools/run_local_checks.sh` |
| 3 | Revocation and a test for expired or untrusted client certificates | No revocation; harness checks exist for no certificate, untrusted CA, expired certificate, wrong server identity and TLS 1.2 refusal (results not reviewed here); unit tests `unknown_certificate_is_denied` and `missing_tls_info_is_denied` | `tools/run_local_checks.sh`, `crates/sovd-server/src/authz.rs` |
| 4 | Login lockout or rate limit | Lockout after 5 failures for 15 minutes per account (in memory); global concurrency cap 64, 10 s, 16 KiB on central; no per-client or per-IP limit and none on auth-service | `crates/auth-service/src/login.rs`, `crates/sovd-server/src/limits.rs` |
| 5 | A fuzz target for `isotp.rs` | None, and no unit tests in the file; the kernel performs ISO-TP segmentation | `crates/virtual-ecu/src/isotp.rs` |

Also read: CI runs `cargo audit` and `cargo deny` but has no `npm audit` step; the Studio release configuration has a strict content security policy; raw UDS is limited to services 0x10, 0x19, 0x22 and 0x3E; DoIP is plain TCP bound to the zone address with routing activation type 0x00 only.

## Not covered

File permissions of keys and logs; the host operating system and kernel modules; the open GitHub dependency alert (not triaged); anything outside the development setup.
