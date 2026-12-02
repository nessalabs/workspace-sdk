# Review: reading where a machine stands (`rest`)

Change: `Rest` (`src/domain/machines.rs`), `BoatMachines::rest`, `Agent37Machines::rest`, two tests.

## Code-quality review (separate agent)
- P2 Boat doc said "Running otherwise" while `error`/`cancelled` mapped to Gone. Fixed: both are Running (not at rest) and the doc lists every mapping.
- P2 Boat mapped a 404 to `Provider` while Agent37 mapped it to Gone. Fixed: Boat 404 is Gone too.
- P2 `_` arms hid `Unknown`. Fixed: every state is named in both matches, so a new cloud state is a compile error, not a silent choice.
- P3 tests missed `cancelled`, `deleting`, `deleted`, unknown statuses and an invalid id. Fixed (both tables grown, invalid-id case added).
- P3 imports split; billing claims in the shared enum doc. Fixed.
- P3 naming (`Rest`) and the two mappings having no shared port: kept. `Rest` is the provider-neutral answer; the first consumer is Nessa's box sleep, which uses each cloud through its own adapter, as the rest of these types are.

## Adversarial review (separate agent)
- P1 `Error | Cancelled => Gone` guessed "failed for good"; a caller could treat a still-billed VM as gone. Fixed: Running.
- P1 Running conflated with "operable". Fixed in the doc: Running means "not at rest", and only `Resting` says a stop took effect.
- P2 Agent37 `deleting` as Gone, `sleeping` as Resting that wakes on a request. Documented on the enum.
- P2 Boat test defeats the fake's archive-on-read. Kept, with the reason in a comment: the read under test is one read, and the Stopping-to-Resting change over time is the caller's loop, tested in Nessa against its model.

Remaining limitation: a Boat 404 path is not exercised by the fake (it always answers the receipt).
