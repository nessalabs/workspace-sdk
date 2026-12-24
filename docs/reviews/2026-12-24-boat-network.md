# Review: Boat tells a VM's network policy

Change: `network` in Boat's sandbox answer (`src/providers/sandbox/machines/admission.rs`), its fixture and tests. Boat added the field, and admission refused every VM for having a field it did not know. After the first two reviews the cause went too: a detail Boat adds to a VM, an answer or an environment's version refuses nothing any more. An environment's setting that admission doesn't know still refuses, unless it is off, because it may pass something into the VM.

## Code-quality review (separate agent)
- P2 the `mode` check had no test of its own. Fixed: each refusal changes one thing in the default.
- P2 a missing `inbound` or `source` was admitted without a reason given. Boat documents both as optional; the comment says so now.
- P3 an unknown field in the policy read like a real restriction. Gone: it refuses nothing now.
- P3 comments and the fixture's README said less than was known. Fixed.

## Adversarial review (separate agent)
- P2 the refusal tests also passed before the change. Fixed: they assert the diagnostic's field and problem.
- P2 `apiBound: false` was admitted for the wrong reason. Decided: admitted, because the environment passes the VM no Boat credentials. The comment says so.
- P3 a VM with a pending wipe was woken before its network was judged. Fixed: the network is judged first.
- P3 the accepting test never woke a VM. Fixed.
- P2 kept: an answer admission can't read is reported as a passing failure, so a caller may ask again while the VM runs. It says nothing about the VM, as `refused` in `cloud.rs` explains. The diagnostic names the field.
- P3 kept: an organization's VMs (`team.rs`) are never judged by their network. That was so before.

## Third review (separate agent, both views)
- P2 an added detail inside an environment's `access` or `effective` still refused every VM. Fixed: added parts refuse only when they are on.
- P2 the module said that no new field can be dropped. Fixed; what passes unseen is named where the answer is read.
- P3 no test held the network judged before the wipe. Fixed.
- P3 kept: a new setting of an environment's version is left alone, and an environment refused for a setting that is on gives no diagnostic that names it.

## Evidence
The descriptions of two real stopped VMs, read on 2026-12-24 and put into the fake server: 4750690 refuses both as `unknown_field`, and accepts both once `network` is taken out. 5507b72 accepts both with `network` in place. The test gives each VM the state `ready` and the fake account's identity and environment, so what a running VM answers is not shown by it.

Remaining limitation: no running VM's answer was seen, only two stopped ones and Boat's documentation.
