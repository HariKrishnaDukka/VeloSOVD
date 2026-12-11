# S1 dependency audit, follow-up (2026-12-11)

Follows `2026-12-01-s1-dependency-audit.md`. Only what was observed is stated; the rest is marked "not observed".

## Observed on 2026-12-11

- `origin/main` `sovd-studio/src-tauri/Cargo.lock` had cookie 0.18.3 (Dependabot bump, commit `0d982ec`), url 2.5.8, glib 0.18.5.
- Branch `security/s1-url-2-5-9` (commit `93be8b1`, pushed): `cargo update -p url --precise 2.5.9` moved url 2.5.8 to 2.5.9 and form_urlencoded 1.2.2 to 1.2.3. Only `sovd-studio/src-tauri/Cargo.lock` changed. `cargo check --locked` finished. `python3 tools/check_traceability.py`: 85 references, 0 problems.
- `cargo audit --file Cargo.lock` on that branch (Tauri lockfile, 458 crates, 1640 advisories): 3 vulnerabilities, all serde_json 1.0.154 (RUSTSEC-2026-0650, -0649, -0659, dated 2026-12-06); 7 warnings: glib 0.18.5 unsound, proc-macro-error and chrono unmaintained, yanked serde, serde_core, serde_derive 1.0.229 and pin-project-lite 0.2.17. No cookie or url advisory was listed.
- `cargo audit` on the root `Cargo.lock`: the same 3 serde_json vulnerabilities (root lockfile also has serde_json 1.0.154); 4 warnings including the same yanked crates.
- crates.io: serde_json 1.0.155 and 1.0.156 released 2026-12-06, 1.0.157 on 2026-12-07; serde 1.0.230 on 2026-12-08; pin-project-lite 0.2.19 on 2026-12-02. serde 1.0.229, pin-project-lite 0.2.16 to 0.2.18 are yanked.
- Search in `crates`, `sovd-studio/src-tauri/src`, `prototypes` for `RawValue`, `HashMap<bool`, `BTreeMap<bool`: no match.
- GitHub reported 2 moderate Dependabot alerts on `main` before the cookie bump merged and 1 moderate after (push output on 2026-12-11). The alert list itself was not read.
- CI on `main` after merge of PR #52: "Rust dependency security and license checks" failed after 11 s; the other four jobs passed. The job log was not read. The serde_json findings are the likely cause, not confirmed.

## Correction to the 2026-12-01 note

That note says the open GitHub alert "is most likely RUSTSEC-2026-0594" (cookie). The alert count fell from 2 to 1 after the cookie bump, which fits cookie being one of the two, but which alert remains was not read. The glib advisory (RUSTSEC-2024-0429, `DEV-SECT-09`) is a candidate; not confirmed.

## Findings

| ID | State | Note |
|---|---|---|
| F-001 cookie | Fixed (0d982ec) | audit shows no cookie advisory |
| F-002 url | Fix proposed, not merged (93be8b1) | audit shows no url advisory on the branch |
| F-003 serde_json 0650 | Open, Medium 6.5 own estimate | accepted until 2026-12-21 (owner confirmation pending) |
| F-004 serde_json 0649, 0659 | Open, Low provisional | not reachable from own code by grep |
| F-005 yanked crates | Open, Low provisional | yank reasons not read |

Merge gate: no Critical or High finding is open. The CVSS scores for F-003 are our own estimate; the advisories carry none.

## Not done

Reading the CI job log; reading the Dependabot alert list; checking whether tauri, reqwest or axum use RawValue; testing the body-limit mitigation against the advisory payload; taking serde_json 1.0.157 (due 2026-12-21).

## Reproduce

```
cargo audit
cargo audit --file sovd-studio/src-tauri/Cargo.lock
```
