# One contract for getting a machine: quality and adversarial review

## Scope

The change against `main` at `0ac7737`: `IMachines`, `IMachineCloud` and `IRetiredKeys` in `src/ports`, the values in `src/domain/machines`, `CloudMachines`, the Boat and Agent37 adapters, the stand-in cloud and `machines_contract!` in `src/testing`, and the two state pages with their models, [machine-key](../state/machine-key.md) and [machine-move](../state/machine-move.md).

An independent code-quality reviewer (Q) and a separate adversarial reviewer (A) read each version. They were new subagents every time, read only, and never saw each other's findings. Codex was not available for this change.

## Rounds

| Round | Version | P1 | P2 | What was behind the findings |
| --- | --- | --- | --- | --- |
| 1 | `5a368e7` | 4 | 13 | A check in one request and the act in another |
| 2 | `1b78e62` | 0 | 7 | Each request decided by itself whether anything had happened |
| 3 | `d45e02a` | 0 | 4 | `create` judged a machine without knowing that it could be in use |
| 4 | `4f7eb74` | 0 | 7, two found twice | The same advice in several places |
| 5 | `627cbe8` | 0 | 2 | "Refused" and "could not be judged" told apart in several places |
| 6 | `06046c7` | 0 | 2, both from Q; A passed it | One field and one test left over from round 5 |
| 6, confirmed | `4302ef4` | 0 | 0 | |

The commits after `4302ef4` change comments, documents and saved model results only.

## Findings that changed the design

| Finding | Disposition |
| --- | --- |
| A late wake or arrival could undo a move that was over | Fixed: a cloud refuses a held machine or an ended move in the request that would act (MOVE-001, MOVE-005); the model has every request land at any later moment |
| A wrong or stale id could reach another machine, or hide the caller's own | Fixed: an id is only a hint, the key decides (MACHINE-006) |
| An error could say that nothing had changed after something had | Fixed: `MachineError::applied()` answers `No` only for errors that mean it in every operation; the contract checks it for each step (MACHINE-012) |
| Boat VMs made before this change answered `NotFound` while they billed | Fixed: `Removal::Unkeyed`, and said in the changelog and the state page |
| Several snapshots under one key, and any one of them restored | Fixed: a request names the exact `Snapshot`; several are `Ambiguous`, for a stopped machine too (MACHINE-010) |
| A machine in use could be refused by a repeated `create`, and the guide then deleted it | Fixed: when a machine may be removed is said once, in the documentation of `IMachines`; only the application knows whether it saved an answer |
| A move given up in the documented order could lose both machines | Fixed: the decision is saved before either is removed (MOVE-004); a control removes the rule and the checker finds the loss |
| An answer that made no sense was told as a refusal of the machine | Fixed: one function in each adapter tells them apart, for `create` and `ready`; the contract checks it for every cloud (MACHINE-011) |
| The shared contract missed adapters that ignored the lifetime, admitted anything, listed one page or called every template known | Fixed: a case for each, and a flaw in the stand-in cloud that fails it |

The optional findings were fixed too, except those under Limits.

## Checks

- `scripts/quality-gate.sh`, command by command, on `4302ef4`. Everything passes except one test, `terminal_path_search_skips_a_non_executable_shadow_before_a_valid_program`. It fails only for root, who may execute what the test made non-executable; the same binary passes as an ordinary user. This change does not touch it.
- `check.mjs --models`: every rule holds on all five models. `probe-models.mjs`: all 24 controls are caught, 7 for keys and 9 for moves.
- Each rule in `CloudMachines` was removed in a copy, 24 in all, and each removal fails a test. The reviewers did the same with seven of the adapters' rules.

## Limits

- Nothing was run against a real cloud: that costs money and waits for the owner. The first live run should check whether Boat keeps `ttlSeconds` on an archived VM, whether it stops a VM in `error`, and what its receipt says for one that failed.
- Boat and Agent37 offer no snapshots, moves, secret variables or network rules yet, so only the stand-in cloud runs those cases. Boat has no sizes per request.
- Agent37's own idempotency key is not sent yet, so it counts as `Tagged`: attempts for one key are serialized by the caller.
- Boat answers a refused credential as `Provider`.
- The contract stops at the connection's address: signing in is not covered.
- An Agent37 template of more than about 500 bytes that is not the one asked for is `Provider` in `create` and a refusal in `ready`. No request can name one.
