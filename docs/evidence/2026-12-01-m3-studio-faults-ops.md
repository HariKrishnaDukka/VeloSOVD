# Evidence: M3 Studio Explorer, Faults and Operations, live observations (2026-11-27 to 2026-12-01)

**Scope:** the Faults, Operations and Explorer windows of VeloSOVD Studio against the central SOVD server, plus the role rules behind them.
**Environment:** Linux developer laptop, development PKI. The stack was started with a manual start block (2026-11-27) and with `tools/dev_stack.sh` (2026-12-01). Device `velosovd-studio` (device role engineer, user token required). Users `hari` (technician), `ravi` (engineer), `vino` (viewer).
**Commits under test:** `a7b0d36` (Faults window with its layout fix, Operations window, capabilities in central) and `e460615` (Explorer tree, merged as `a9052f9`).
**Requirements:** `PRJ-EXP-01` … `PRJ-EXP-07`, `PRJ-SIL-01` in `docs/requirements/requirements.csv`.

This record keeps the observations of manual live runs. It does not establish ISO 17978, ISO 14229 or other conformance. Passwords and tokens are not recorded.
Build, lint and workspace test outputs were produced by the owner before each push and were not reviewed in this record.

## Expected vs observed

| # | Check | Expected | Observed | Source | Requirement |
|---|---|---|---|---|---|
| 1 | Faults window lists the faults of ECM | code, description, state, status byte, decoded bits | `ECM · 1 fault`; P0128 "Coolant thermostat temperature below threshold"; Active; `0x09`; chips testFailed and confirmedDTC | screenshot 2026-12-01 10:01 | PRJ-EXP-01 |
| 2 | Detail panel decodes the byte | 8 bits listed as set or clear | `0x09 · 0000 1001`: bit 0 testFailed and bit 3 confirmedDTC set; bits 1, 2, 4, 5, 6, 7 clear | same | PRJ-EXP-01 |
| 3 | Technician controls shown | badge, Clear all faults, row Clear, Clear this fault | all four visible; status bar `hari`, `technician` | same | PRJ-EXP-02 |
| 4 | Detail panel layout | every row readable | first build (screenshot 2026-11-27 18:06): `bit 4` and `bit 6` labels wrapped, squares squashed, `clear` cut off; after the fix (screenshot 2026-12-01 10:01): rows fit, but the name of bit 6 still broke inside the word (wrap at capital letters was added in the Explorer step and not yet re-observed) | screenshots | none |
| 5 | Clear all faults as technician | DELETE 204 allow; list empty | audit seq 1251: `hari`, technician, `DELETE /api/ecus/ECM/diagnostics/faults`, 204, allow; screenshot 2026-12-01 10:09: `ECM · 0 faults`, "No faults match this filter.", "Read from central at 10:08:58 AM", Clear all disabled | audit; screenshot | PRJ-EXP-03 |
| 6 | Start an operation through `/sovd/v1` | POST 202 allow, then status polls | audit seq 696 `POST /sovd/v1/components/ECM/operations/clear-faults/executions` 202 allow and seq 705 the same for HVAC (`hari`, technician); status reads of `.../executions/exec-0000000000000001` and `.../executions/exec-0000000000000002` (seq cut off in the capture); history reads of `/api/ecus/ECM/operations/clear-faults/executions` (seq 845, 907, 915) | audit capture 2026-11-27, time not recorded | PRJ-EXP-04 |
| 7 | Operation list per ECU | GET 200 | `GET /api/ecus/ECM/operations` seq 844, 898, 901; `GET /api/ecus/HVAC/operations` seq 703 | audit capture | PRJ-EXP-04 |
| 8 | Overview polling stops while hidden | no `vehicle-speed` requests while other tabs are visible | two 30 s audit windows contained no `/api/ecus/ECM/data/vehicle-speed`; they held only one load per window after a login (19 requests after each of two logins; newest seq 1601 and 1620) | script output 2026-12-01 | PRJ-EXP-06 |
| 9 | Explorer tree requests | one load of resources, faults and operations per clicked ECU | 30 s window while clicking: ECM resources, operations, faults 5 each; DOOR 2 each; LIGHTING, BCM, HVAC 1 each; `/api/topology` 2 | script output 2026-12-01 | PRJ-EXP-07 |

Checks 8 and 9 are partial: the clean idle window (Faults tab only, no clicks) was not captured.

## Role rules compared with `access-policy.toml` (code reading, not a live run)

`platform/config/access-policy.toml` maps device certificates to roles only. The minimum role per request comes from `required_role` in `crates/sovd-server/src/authz.rs`. The effective role is the lower of the device role and the user role.

| Action | Request | Minimum role in code | Studio offers it to |
|---|---|---|---|
| Read | any GET | viewer | all roles |
| Clear faults | DELETE `.../faults`, `.../faults/{code}`; POST `.../clear-faults` | technician | technician and above |
| Start an operation | POST `.../executions` (`/sovd/v1` and `/api`) | technician | technician and above |
| Stop an execution | DELETE or PUT `.../executions/{id}` | technician | technician and above, and only if the operation declares stop |
| Raw UDS | POST `.../diagnostics/requests` | engineer | placeholder, engineer only |

The existing role test `sovd-server::authz::tests::required_roles_match_policy_table` was extended with the stop and legacy-start cases. Freeze, reset and execute through PUT answer 501 in central (DEV-EXP-02).

## Not observed

- the typed-confirmation dialog and the Start dialog (no screenshot)
- the capability chips and a `Running` to `Completed` row in the Operations window
- the Viewer views of Faults, Operations and Explorer (read-only notes, hidden controls)
- the Explorer window itself (tree, data card, buttons that open the other windows) and the raw UDS node for Engineer
- a clean idle polling measurement and the 5 s Overview rate
- the wrap of long status-bit names after the fix

## Corrections made during the run

- The first Operations mockup showed capability chips and "started by" and duration columns that central did not publish. The chips returned once central published capabilities (`clear-faults`: execute and status only); the other columns were removed.
- Several early live attempts failed because the stack or the tunnels were down, and one terminal garbled its output through background `sudo` in a script; `tools/dev_stack.sh` was changed to run as root once. These attempts are not counted as tests.
