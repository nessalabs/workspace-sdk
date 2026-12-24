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

Remaining limitation: no running VM's answer was seen, only two stopped ones and Boat's documentation.
