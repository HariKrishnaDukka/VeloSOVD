# Security track (S0 to S5)

Scope source: the customer's scope document "Cybersecurity Validation, Vulnerability Assessment & Penetration Testing" (nine tables: testing areas, standards, tools, scenarios, acceptance criteria, stages, deliverables, proposal scope). The track runs beside milestones M1 to M9 and does not change their order.

## What this work is not

A threat analysis, a vulnerability assessment and a penetration test are **not** ISO/SAE 21434 compliance, **not** UNECE R155 or R156 compliance, **not** SOVD (ISO 17978) conformance, and not a certification. Passing them establishes none of these. The standards and frameworks named in the scope document are reference documents for this work; nothing in the project claims compliance with any of them. Independent third-party validation is a separate, later milestone. The same wording is recorded in `docs/sovd_deviations.md`, section 14.

## Stages

| Stage | When | Content |
|---|---|---|
| S0 | now | Lightweight threat analysis and attack-surface list (documents only) |
| S1 | after the M3 design step | TLS, mTLS and certificate tests, authentication tests, dependency scanning |
| S2 | with M3 | Role-based access and REST API tests |
| S3 | with M4 | Restricted UDS, SecurityAccess, fuzzing |
| S4 | at the start of P2 | Network, namespace and CAN tests |
| S5 | at M9 | Denial of service, CI integration, full internal VAPT, final reports |

## Merge gate

Zero unresolved Critical or High findings at every merge into `main`, the same rule as `cargo audit` in CI. There are no exceptions: a finding is resolved by a fix with retest evidence, or it is withdrawn with a recorded reason. `residual-risk-register.csv` has an `accepted_by` column for a customer's own risk decisions; it does not relax this gate.

## Severity model

CVSS v3.1 base score as a recorded default (Critical 9.0 to 10.0, High 7.0 to 8.9, Medium 4.0 to 6.9, Low 0.1 to 3.9). To be revisited when a customer states a CVSS version or an automotive risk approach.

## Status words

- **analysis, not tested**: reasoned only; no test was run.
- **checked**: a test, harness check or live run exists; the evidence file states what was observed.

## Documents

| File | Content |
|---|---|
| `attack-surface.md` | Assets, trust boundaries, interfaces, components not present in P1 |
| `tara-lite.md`, `threat-register.csv` | Threats with preliminary ratings (analysis, not tested) |
| `security-test-plan.md` | Stages mapped to the scope document, baseline gap list, tools |
| `findings-register.csv` | Findings with CVSS v3.1 severity (empty until a test finds something) |
| `residual-risk-register.csv` | Risk decisions with an `accepted_by` column (empty) |
| `../evidence/2026-12-01-s0-tara-attack-surface.md` | How S0 was made |
