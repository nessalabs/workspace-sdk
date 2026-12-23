---
id: "machine-move"
title: "Keep one machine working during a move"
kind: "statechart"
status: "proposed"
summary: "The shape a move between machines uses: both machines are held until the move is decided."
parent: "workspace-sdk"
sources: ["src/ports/i_machine_cloud.rs", "src/testing/stand_in_cloud.rs"]
diagramLinks: {}
model: { "spec": "tla/machine-move.tla", "config": "tla/machine-move.cfg" }
---

Moving work from one machine to another must never leave both working on the same chat. The later "Moving files" work builds this. What exists today is the shape on `IMachines` (`leave`, `arrive`, `release`), the rule that a held machine cannot be made ready, and a stand-in cloud that follows it. No real cloud offers moves yet: `limits().moves` is false on Boat and Agent37.

## Example: the network drops halfway

An application moves a chat from machine A to machine B under move `mv-9`. `leave` stops A, holds it and answers a checkpoint. `arrive` holds B and puts the checkpoint on it, but the answer is lost. The application calls `arrive` again with the same move and checkpoint. Then it saves its decision that the chat now lives on B, releases B, and removes A. If it gives up instead, it removes B, saves that decision, and releases A.

```mermaid
stateDiagram-v2
    [*] --> Working
    Working --> Held: leave / stop, hold, capture
    Held --> Arrived: arrive / destination held too
    Arrived --> Moved: decision saved / release destination
    Held --> Returned: decision saved / release source
    Arrived --> Returned: decision saved / release source
    Moved --> [*]: remove source
    Returned --> [*]: remove destination
```

## Rules

| Rule | What it promises | Checked by |
| --- | --- | --- |
| MOVE-001 | A held machine answers `Held` to `ready`, whoever asks, until the same move releases it. | `NeverBoth`; contract `a_held_machine_stays_stopped` |
| MOVE-002 | The checkpoint is taken after the source stopped, so nothing written later is lost. | `NothingLeftBehind` |
| MOVE-003 | Which side is released is decided once and saved by the application before either is released. | `NeverBoth` (control `decide-twice`) |
| MOVE-004 | The source is removed only after the destination has the checkpoint and the move was decided for it. | `SomewhereToGo` |

MOVE-003 and MOVE-004 are the application's to keep: the SDK sees one machine at a time and cannot tell that both sides were released. The piece that builds moving files decides whether the SDK records the decision too.

## Model coverage

The model has one move, one source and one destination, with every step repeatable and readiness asked of either machine at any time. It does not model file contents, the transport of a checkpoint, or two moves of one chat at once.
