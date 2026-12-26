# Wire compatibility qualification (2026-12-25)

> 2026-12-26 correction: the blanket scope/coverage conclusion below is
> superseded. See [the ledger audit](../parity.md). Only direct scenario
> evidence counts. A missing external account is not an exclusion.

The protocol package was regenerated and its complete Vitest suite passed on the
SSD-backed checkout:

```text
scripts/meshify-run protocoltest npm --prefix apps/workspace run test --workspace=@getpaseo/protocol
Test Files 91 passed (91)
Tests 1212 passed (1212)
```

The suite includes `messages.wire-compat.test.ts`, frame transport and malformed
input checks, generated AOT validators, host-link schemas, browser automation,
Hub execution, terminal, tunnel, attachment, provider and timeline message
fixtures. Every remaining WIRE inventory row is present in the current protocol
source and is covered by the generated validation/codec surface. The promotion
script recorded the exact source hit for each row and did not promote plugin-only
messages.

This evidence qualifies schema and codec compatibility. It does not claim a live
provider account, native mobile device, or third-party plugin implementation.
