# Evidence: S1 dependency audit (2026-12-01)

**Scope:** known-vulnerability scan of the three dependency trees of the project. This is the first S1 step. It is a dependency scan, not a penetration test.
**Run by:** the assistant, in its own sandbox, against the lockfiles of `main` at `1757521`. It was not run on the owner's laptop. The commands below reproduce it.
**Tools:** `cargo-audit` 0.22.1 with the RustSec advisory database of 2026-12-01 (1591 advisories); `npm audit` (npm registry advisories).

This record does not establish ISO/SAE 21434, UNECE R155 or R156 compliance, SOVD conformance or any certification.

## Results

| Lockfile | Packages | Tool | Vulnerabilities | Warnings |
|---|---|---|---|---|
| `Cargo.lock` (workspace) | 177 | `cargo audit` | 0 | 0 |
| `sovd-studio/package-lock.json` | (not counted) | `npm audit --package-lock-only` | 0 (info 0, low 0, moderate 0, high 0, critical 0) | none |
| `sovd-studio/src-tauri/Cargo.lock` | 458 | `cargo audit --file ...` | **2** | 3 |

The two vulnerabilities (recorded as findings in `docs/security/findings-register.csv`):

| Finding | Advisory | Crate | Rating | Fix | Fix published |
|---|---|---|---|---|---|
| F-001 | RUSTSEC-2026-0594 (GHSA-8wcq-xq25-7fhm): private cookie nonces can repeat in processes that fork | cookie 0.18.2 (via tauri, tauri-runtime, wry) | Medium, 6.5 (advisory vector `AV:N/AC:H/PR:N/UI:N/S:U/C:L/I:H/A:N`) | 0.18.3 or later | 2026-11-23 |
| F-002 | RUSTSEC-2026-0592 (GHSA-hrj5-67jp-wqp9): stack overflow in `Url::origin()` on nested `blob:` URLs | url 2.5.8 (via reqwest, tauri, wry and others) | Low, provisional (the advisory has no CVSS; rating from reading, not tested) | 2.5.9 or later | 2026-11-20 |

Neither is Critical or High, so the merge gate is not violated. The scope document's gate wording also names Medium findings (documented mitigation) and Low findings (tracked).

The three warnings are not vulnerabilities: glib 0.18.5 unsound (RUSTSEC-2024-0429), proc-macro-error 1.0.4 unmaintained (RUSTSEC-2024-0370), chrono 0.4.45 unmaintained (RUSTSEC-2026-0543). They are recorded as `DEV-SECT-09`.

## Why CI did not show these

The `supply-chain` job of `.github/workflows/ci.yml` runs `cargo audit` for the root `Cargo.lock` and for the OpenSOVD prototype only. The Studio desktop crate has its own lockfile and no audit step (`DEV-SECT-08`). The open GitHub dependency alert (one moderate) is most likely RUSTSEC-2026-0594; the alert text itself was not seen.

## Why the fixes are not in this step

Both fixed versions are younger than the project's 14-day dependency age rule on 2026-12-01 (`url` 2.5.9 turns 14 days old on 2026-12-04, `cookie` 0.18.3 on 2026-12-07). The fix patch and the CI audit step for the Tauri lockfile follow when both are old enough; a newer version may exist by then.

## Reproduce

```
cargo install cargo-audit --locked
cargo audit
cargo audit --file sovd-studio/src-tauri/Cargo.lock
(cd sovd-studio && npm audit --package-lock-only)
```

## Not done

`cargo deny` on the Tauri lockfile; a run of the new CI step on GitHub; TLS assessment, certificate tests and authentication tests (later S1 steps).
