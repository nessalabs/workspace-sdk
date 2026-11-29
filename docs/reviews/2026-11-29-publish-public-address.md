# Publishing a box port at Boat's public address: quality and adversarial review

Scope: `BoatMachines::publish` and `PublicAddress` in
`src/providers/sandbox/machines/account.rs`, their tests in
`machines_tests.rs`, and the consumer in nessa-agent (`WorkspaceCloudBoxProvider`
settling a box's address, issue nessalabs/nessa-agent#1427). Two separate
reviewers read the change: one for quality (structure, naming, ownership), one
adversarially (what a wrong, hostile or surprising Boat answer does).

## Decision

PASS after the fixes below. No open finding.

## Quality review

| Finding | Disposition |
| --- | --- |
| `publish` is Boat-only, yet nothing said why it is not on `IMachines`. | Fixed: the doc comment says it is a Boat operation, kept off the shared trait until a second cloud has one. |
| What a caller does on failure was not written down. | Fixed: both failure kinds (a refused or malformed request, an answer that is not a plain public address) mean "use another route"; the doc says so. |
| Tests mixed accepted and refused answers in one case. | Fixed: one test for the accepted shape, one for each refused shape, one proving a malformed request sends nothing. |

## Adversarial review

| Finding | Disposition |
| --- | --- |
| An answer without an `access` field was refused, though Boat omits it for a plain public port. | Fixed: only an `access` other than `public` is refused; a missing one is taken. Covered by a test. |
| A URL carrying userinfo, a query (Boat's `_token`), a fragment or a path could be stored and handed to clients. | Fixed: `PublicAddress` takes only `https://host[:port]`; each refused shape has a test. |
| `success: false`, `is_protected: true`, or a different port in an `ok` answer. | Refused, each with a test. |
| A port that is published but does not reach the gateway (another service, a dead process). | Owned by the consumer: nessa-agent uses the address only after a WebSocket upgrade there returns the gateway's own session challenge. |
| The published address is predictable and long-lived. | Accepted and documented in nessa-agent's headless-gateway guide: the gateway's pairing and credentials are the lock, as at the tunnel address. |
| A port stays published when the consumer falls back to the tunnel. | Deferred: unpublishing needs a box image change; recorded as a follow-up on #1427. |
