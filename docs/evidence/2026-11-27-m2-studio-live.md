# Evidence: M2 Studio desktop shell, live observations (2026-11-26 to 2026-11-27)

**Scope:** the Studio desktop shell: device certificate plus user login, allow-listed requests through the Rust core, trace, session handling, docked windows.
**Environment:** Linux developer laptop, development PKI and auth keys. Device `velosovd-studio` (device role engineer, user token required). Users `hari` (technician) and `ravi` (engineer). Host-to-namespace tunnels from `tools/studio_tunnels.sh`.
**Commit under test:** `002a834` (M2 merged in PR #31, tunnel fix in PR #32).
**Requirements:** `PRJ-STU-01` … `PRJ-STU-06` in `docs/requirements/requirements.csv`.

This record keeps the observations of manual live runs. It does not establish ISO 17978 conformance. Passwords and tokens are not recorded. Audit ranges that were not shown in the captured output (seq 23 to 131, 144 to 255, 296 to 335) are covered only by the hash-chain check, not reviewed line by line.

## Expected vs observed

| # | Check | Expected | Observed | Requirement |
|---|---|---|---|---|
| 1 | `/run` mount and tunnels | tunnels up | `/run` options include `noexec`; tunnels 18010 and 18020 up | PRJ-STU-04 |
| 2 | TLS through the tunnel | handshake completes | `curl` through 127.0.0.1:18020 answered HTTP 404 | PRJ-STU-04 |
| 3 | Smoke test `hari` | login technician; GET 200; DELETE 204; raw UDS 403 | login OK role technician; GET faults 200; DELETE 204; POST raw UDS 403 insufficient-access-rights; trace entries 4; after logout NotLoggedIn | PRJ-STU-01, PRJ-STU-02, PRJ-STU-05 |
| 4 | Smoke test `ravi` | login engineer; GET 200; DELETE 204; raw UDS 200 | login OK role engineer; GET 200; DELETE 204; POST raw UDS 200 (`request_hex` 22F190); trace entries 4 | PRJ-STU-01 |
| 5 | Pinned server name | handshake fails for a wrong name | with `tls_server_name` 10.77.10.99: certificate not valid for name 10.77.10.99, only for IpAddress 10.77.10.1; `studio.toml` restored | PRJ-STU-04 |
| 6 | Native window, `hari` (screenshot 2026-11-26 19:08) | session panel and status bar | user hari, role technician, 900 s login with a running countdown, idle logout 15 min, `central ok`; ECUs 5, online 5/5, ECM faults 0, speed 65.0 km/h | PRJ-STU-01, PRJ-STU-02 |
| 7 | Native window, `ravi` (screenshots 2026-11-27 09:43 to 09:44) | same | user ravi, role engineer, expiry 9:58:37, countdown 14:57 then 14:42 then 14:30, `central ok`; ECM faults 1; ECU Explorer lists BCM and HVAC (rear zone) and DOOR, ECM, LIGHTING (front zone), all online; SOVD Explorer banner states requests go through the desktop core with the device certificate and the login | PRJ-STU-01, PRJ-STU-03 |

## Audit lines (central audit log, GUI and smoke sessions)

| seq | user | role | method | path | status | decision |
|---|---|---|---|---|---|---|
| 14 to 16 | hari | technician | GET, DELETE, POST | `/api/ecus/ECM/diagnostics/faults`, same, `/api/ecus/ECM/diagnostics/requests` | 200, 204, 403 | allow, allow, deny |
| 17 to 19 | hari | technician | GET, DELETE, POST | same | 200, 204, 403 | allow, allow, deny |
| 20 to 22 | ravi | engineer | GET, DELETE, POST | same | 200, 204, 200 | allow |
| 132 to 142 | hari | technician | GET | `/api/ecus`, `/api/ecus/ECM/data/vehicle-speed`, `/api/ecus/ECM/diagnostics/faults` | 200 | allow |
| 143 | | | server-stop (SIGTERM) | | | |
| 256 to 295 | (cut off) | technician | GET, and one POST | same paths plus HVAC; seq 261 `POST /api/ecus/HVAC/diagnostics/requests` | 200; seq 261 status cut off | allow; seq 261 deny |
| 336 to 375 | (cut off) | engineer | GET | same paths | 200 | allow |

Studio requests carry the principal `velosovd-studio`. The user field was visible for seq 14 to 22 and cut off in the later captures (output was truncated at 330 characters). Auth events: `login` with outcome `success` for hari (roles technician) and ravi (engineer); the token ids match the `token_id` of the audit lines.

Hash chain: `sovd-server --verify-audit audit/central-audit.jsonl` printed `OK: 296 entries ... hash chain intact (complete from genesis)` after the HVAC session and `OK: 375 entries ... intact` after the `ravi` session.

## Not observed

- the login screen before login and the Trace window contents in the native window
- logout and the login screen after it, in the native window
- idle logout and token expiry in the window (covered by unit tests only)
- failed-login audit events (failed attempts never reached `auth-service` in these runs)

## Corrections and open observations

- The first live attempts failed because of a tunnel defect: the forwarder script was written to `/run`, which is mounted `noexec`, so every connection was closed. Fixed in PR #32 (`002a834`). Those attempts are not counted as tests.
- The audit log of the `ravi` session ends at seq 375 with no `server-stop` record; the earlier sessions ended with `server-stop` at seq 143 and seq 296. The hash chain is intact throughout. The cause was not established; `DEV-SEC-10` records that a crash or SIGKILL leaves no stop record.
- ECM showed 0 faults after the smoke test deletes and 1 after a restart. This was not investigated further.
- The browser dev mode window (127.0.0.1:5173) answered HTTP 502 for every request; this is the known `DEV-STU-04` and `DEV-FE-01` behaviour, not a defect.
- `DEV-STU-05` (no automated GUI test) and `DEV-STU-06` (no automated negative test for the pinned name) stay open.
