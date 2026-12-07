# Code reused from boat-client-rs

Upstream: [nessalabs/boat-client-rs](https://github.com/nessalabs/boat-client-rs),
vendored at
[`db0140b39037398d49aae3678f73413d6e9de5ce`](https://github.com/nessalabs/boat-client-rs/tree/db0140b)
(branch `claude/project-thread-q77dej`, nessalabs/boat-client-rs#8 and the
follow-up nessalabs/boat-client-rs#9) on 2026-12-07. Its
[MIT license](https://github.com/nessalabs/boat-client-rs/blob/db0140b/LICENSE)
at that revision names copyright 2026 NessaLabs; the copy in
`vendor/sandbox-client/LICENSE` is the same file. Credit belongs to the
boat-client-rs authors (Saurav, and Claude sessions working for NessaLabs).

What was reused: the whole crate source. `vendor/sandbox-client/src`,
`tests`, `examples` and `LICENSE` are byte-identical to that revision; nothing
was patched here. What the revision adds over the previously vendored one is
described in [docs/reviews/boat-client-labels.md](../reviews/boat-client-labels.md):
create name, labels, files and network; labels on a read sandbox (absent or
null read as none); list filters by name, name prefix and one label; update
labels; the command user.

What was preexisting: the vendoring itself and every other client call; this
import learned no new idea from outside, it carries the client the Nessa Boat
sandbox provider needs. When nessalabs/boat-client-rs#9 merges, the same source
is on its main branch and the next re-vendor records that commit.
