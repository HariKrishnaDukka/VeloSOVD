# Evidence: M1 user accounts (2026-11-26)

**Requirements:** PRJ-SEC-11 … PRJ-SEC-15. **Commit:** `bd7caa3` (merged in `025f025`, PR #27).
**Setup:** network namespaces, dev PKI, `tools/security/generate_auth_keys.sh`,
auth-service on 10.77.10.1:8020, central on 10.77.10.1:8010 with `SDV_TOKEN_PUBLIC_KEY`,
zonal virtual ECUs running. Users: hari (technician, admin), ravi (engineer),
vino (viewer). Device: velosovd-studio (engineer ceiling, require_user_token).

| Request (device velosovd-studio) | Expected | Observed |
|---|---|---|
| GET faults, no token | 401 | 401 `user-token-required` |
| vino (viewer) GET faults | 200 | 200, DTC P0128 |
| vino (viewer) DELETE faults | 403 | 403 `insufficient-access-rights` |
| hari (technician) DELETE faults | 204 | 204 |
| hari (technician) raw UDS 22F190 | 403 | 403 `insufficient-access-rights` |
| ravi (engineer) raw UDS 22F190 | 200 | 200, `62F190…` (VIN) |

Central audit records:

```
2 velosovd-studio -    engineer   GET    …/diagnostics/faults   401 deny
3 velosovd-studio vino viewer     GET    …/diagnostics/faults   200 allow
4 velosovd-studio vino viewer     DELETE …/diagnostics/faults   403 deny
5 velosovd-studio hari technician DELETE …/diagnostics/faults   204 allow
6 velosovd-studio hari technician POST   …/diagnostics/requests 403 deny
7 velosovd-studio ravi engineer   POST   …/diagnostics/requests 200 allow
```

Unit tests at this commit: sovd-auth 8, auth-service 12, sovd-server 86.
