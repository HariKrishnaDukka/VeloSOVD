# Lightweight threat analysis and risk assessment (S0)

**Status of every row: analysis, not tested.** This document is reasoning about the interfaces in `attack-surface.md`. It is not a test result, and none of its rows is evidence that a control works.

**It is not a TARA in the sense of ISO/SAE 21434.** The ratings use a simple scale chosen to order the S1 to S5 tests. They are not the attack-feasibility or risk-determination method of that standard, and they do not establish compliance with ISO/SAE 21434 or UNECE R155 or R156.

## Method

- One pass of STRIDE (spoofing, tampering, repudiation, information disclosure, denial of service, elevation of privilege) over each interface.
- Impact and feasibility are rated Low, Medium or High (1, 2, 3). Risk is the product: 6 or more is **High**, 3 or 4 is **Medium**, 2 or less is **Low**.
- Feasibility assumes an attacker who already has local access to the development host or one valid device certificate, unless the row says otherwise.
- Ratings are preliminary and reviewed when a test confirms or contradicts them.

## Threats

Result: 20 threats, 8 rated High, 10 Medium, 2 Low. A High rating here is a reason to test first. It is not a vulnerability finding; findings are recorded in `findings-register.csv` only after a test.

| ID | Interfaces | STRIDE | Threat | Impact | Feasibility | Risk | Existing controls | Gaps | Stage |
|---|---|---|---|---|---|---|---|---|---|
| THR-01 | AS-01, AS-02, AS-03 | S | A client without a valid device certificate reaches central, auth-service or a zonal service | High | Low | **Medium** | TLS 1.3 only; client certificates verified against the client CA | A harness check exists for no certificate and for an untrusted CA but is not repeatable evidence in CI (DEV-SECT-02) | S1 |
| THR-02 | AS-01, AS-02, AS-03, AS-09, AS-11 | S | An expired, stolen or revoked device certificate is accepted | High | Medium | **High** | Leaf certificates valid 365 days; a harness check exists for expired certificates | No revocation (DEV-SECT-01); device key is an unencrypted file (DEV-STU-03) | S1 |
| THR-03 | AS-01, AS-02, AS-03 | T, I | Protocol downgrade or a weak cipher suite on an HTTPS endpoint | Medium | Low | **Low** | TLS 1.3 only on central and zonal; a harness check exists for TLS 1.2 refusal | No TLS assessment tool run yet | S1 |
| THR-04 | AS-02 | S, E | Password guessing against the login endpoint | High | Medium | **High** | argon2id; lockout after 5 failures per account for 15 minutes; same error for unknown user and wrong password; client certificate required first | Counters in memory and per account only; no rate limit on auth-service; no per-IP throttling (DEV-AUTH-03, DEV-SECT-03) | S1 |
| THR-05 | AS-02 | D | An attacker holding a client certificate locks real users out on purpose | Medium | High | **High** | Lockout is limited to 15 minutes | The per-account lockout is itself the lever; no per-client throttle (DEV-SECT-03) | S1 |
| THR-06 | AS-01, AS-02 | S, E | Forged, expired or foreign-key tokens; a token used after its user is disabled | High | Low | **Medium** | ES256, fixed header, issuer, audience and 15-minute expiry; alg none and foreign keys rejected | No revocation or refresh (DEV-AUTH-02) | S1 |
| THR-07 | AS-01 | E | A lower role performs a write or a raw UDS request that needs a higher role, or a new route escapes the path patterns | High | Medium | **High** | Required role from method and path; effective role is the lower of device and user role; unknown writes need Engineer | Path-pattern based, no per-ECU or per-operation permission (DEV-SEC-03) | S2 |
| THR-08 | AS-01 | E, I | Access to an ECU or resource outside the caller's permitted scope | High | Medium | **High** | Role checks apply to every route; one vehicle topology | No per-ECU permissions (DEV-SEC-03); cross-vehicle access does not apply to a single-vehicle setup | S2 |
| THR-09 | AS-01 | T, I | Malformed or hostile REST input: bad identifiers, oversized bodies, invalid JSON, injection through ids into zonal URLs | Medium | Medium | **Medium** | Body limit 16 KiB; raw UDS payload at most 8192 hex characters and validated; ECU ids resolved against the topology | No scanner or fuzz run yet | S2 |
| THR-10 | AS-01, AS-02 | I | Leakage through error text, logs, traces or the audit log | Medium | Medium | **Medium** | Studio trace never stores tokens or passwords; the central audit stores the token id, not the token | Central and zonal error bodies not reviewed; `/api/topology` shows internal addresses to every authenticated caller | S2 |
| THR-11 | AS-01, AS-03 | D | Request flooding or connection exhaustion on central or a zonal service | Medium | High | **High** | Global cap of 64 concurrent requests (503 beyond), 10 s timeout, 16 KiB body, bounded execution history | No per-client quota (DEV-SEC-04, DEV-SECT-04); legitimate users share the cap; no recovery test | S2, S5 |
| THR-12 | AS-01 | T, E | Restricted UDS services reached through the raw endpoint (reset, write, routine, SecurityAccess, programming) | High | Low | **Medium** | Deny by default: only 0x10 (sessions 0x01 and 0x03), 0x19, 0x22, 0x3E | Allow-list is compiled in and identical for all ECUs and roles (DEV-SEC-01); whether the virtual ECUs implement SecurityAccess was not reviewed | S3 |
| THR-13 | AS-04 | S, T | A process in a zone namespace talks DoIP to a virtual ECU without any authentication | Medium | Medium | **Medium** | Bound to the zone address; routing activation type 0x00 only | Plain TCP, no tester authentication, no TLS; relies on namespace isolation | S3, S4 |
| THR-14 | AS-05 | T, D | Malformed, replayed or flooded ISO-TP or CAN traffic crashes or stalls a virtual ECU | Medium | Medium | **Medium** | The kernel performs ISO-TP segmentation and flow control; vcan exists only inside the zone namespace | No unit tests or fuzz target for `isotp.rs` (DEV-SECT-05); CAN has no authentication | S3, S4 |
| THR-15 | AS-06 | T, E | A compromised zone reaches the other zone or the host network | High | Low | **Medium** | Separate namespaces; point-to-point links to central; the setup script enables no forwarding | No test and no firewall rules (DEV-SECT-06) | S4 |
| THR-16 | AS-08 | E | A compromised Studio web view sends requests as the logged-in user | High | Low | **Medium** | Token and device key stay in the Rust process; allow-listed paths, methods and sizes; strict CSP | The typed confirmation is supplied by the web view, so it protects against mistakes, not against a compromised web view | S2 |
| THR-17 | AS-09, AS-11, AS-12 | I | Theft of private keys or the token signing key from disk | High | Medium | **High** | Development PKI only; user store written owner-only | Keys are unencrypted files (DEV-STU-03, DEV-AUTH-04); file permissions not reviewed | S1 |
| THR-18 | AS-14 | T | A vulnerable or malicious dependency, or a CI change | High | Medium | **High** | `cargo audit` and `cargo deny` in CI; lockfiles; 14-day dependency age rule | `npm audit` step added in S1, first CI run pending (DEV-SECT-07); the Tauri lockfile is not audited in CI (DEV-SECT-08); findings F-001, F-002 | S1 |
| THR-19 | AS-13 | R, T | Audit or login records edited or deleted | Medium | Medium | **Medium** | Hash-chained central audit with user and token id | A root user can regenerate the chain (DEV-SEC-08); login events not chained (DEV-AUTH-01) | S5 |
| THR-20 | AS-07, AS-15 | E | Local users abuse the root-owned tunnels or helper scripts | Medium | Low | **Low** | Development setup only; tunnels listen on loopback; mTLS still required | Tunnels run as root (DEV-STU-02) | S4 |

The same rows are in `threat-register.csv`.
