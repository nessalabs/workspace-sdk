# Does our own sync engine carry a move?

[nessalabs/sync-engine](https://github.com/nessalabs/sync-engine), read at `9ee5d0a3d17e51e53590702b357f12812f6fb619` on 2026-12-23. It is our own code; none was copied. The question was whether its queue and its verified transfer of files (`src/replication/artifacts`) can carry a checkpoint, and where they would have to be widened.

**Not as it is.** Moving a project is one fixed set of many small files that goes one way once, and the engine keeps changing sets the same on several machines.

| The engine | What a move needs |
| --- | --- |
| One part of one file in each request, at most 64 KiB, with calls of its own to open and close each file | Thousands of small files in one request. A project with 25,000 files would take tens of thousands of trips over the network |
| Its ports block a thread | The connections here are asynchronous |
| Revisions, scopes and fences around deletions | Nothing changes after the checkpoint was taken, so there is nothing to order |
| Saved state in an SQLite store of its own | The state has to be in the project's folder, because the hold is read there by every program |

Its rules are followed, though: the receiver says how far it got and goes on from there, a part that comes twice changes nothing, and bytes are used only after all of a file was compared with its SHA-256.

**What it would take to use it:** a request that holds parts of many files, and ports that can be asynchronous. Both would help other users of the engine too. Then `Mover::send` and `Folder`'s `received` and `write` could be replaced by it, with nothing else in a move changing.
