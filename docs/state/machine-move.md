---
id: "machine-move"
title: "Keep one machine working during a move"
kind: "statechart"
sourceRevision: "9ee6b6490f1d780a90743083a02a589205c8c79d"
status: "proposed"
summary: "The shape a move between machines uses: both machines are held until
  the move is decided."
parent: "workspace-sdk"
sources: [ "src/ports/i_machine_cloud.rs", "src/testing/stand_in_cloud.rs" ]
diagramLinks: {}
model: { "spec": "tla/machine-move.tla", "config": "tla/machine-move.cfg" }
modelCheck:
  sourceRevision: "9ee6b6490f1d780a90743083a02a589205c8c79d"
  checker: tlc-1.7.4
  date: 2026-12-23T09:47:13.796Z
  config: tla/machine-move.cfg
  modelDigest: 4c9f828d554306e9e92e569cbd5dc0286a6fc8bd96dfbb7859b68e645c7e2904
  states: 292
  held:
    - NeverBoth
    - NothingLeftBehind
    - SomewhereToGo
    - NewWorkIsKept
    - NeverStuck
  broke: []
  unchecked: []
---
Moving work from one machine to another must never leave both working on the same chat. The later "Moving files" work builds this. What exists today is the shape on `IMachines` (`leave`, `arrive`, `release`), the rules below that a cloud keeps, and a stand-in cloud that follows them. No real cloud offers moves yet: `limits().moves` is false on Boat and Agent37.

## Example: the network drops halfway

An application moves a chat from machine A to machine B under move `mv-9`. `leave` stops A, holds it and answers a checkpoint. `arrive` holds B and puts the checkpoint on it, but the answer is lost. The application calls `arrive` again with the same move and checkpoint. Then it saves its decision that the chat now lives on B, releases B, and removes A. If it gives up instead, it saves that decision first, and only then removes B and releases A. Removing B before the decision is saved could lose both: an application that restarts in between still sees a finished `arrive`, decides for B and removes A.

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
| MOVE-001 | A held machine answers `Held` to `ready`, whoever asks, until the same move releases it. The cloud refuses the wake itself, when it takes effect, so a late one cannot wake it either. | `NeverBoth`; contract `a_held_machine_stays_stopped`, `a_late_step_never_undoes_a_move` |
| MOVE-002 | The checkpoint is taken after the source was held and stopped, so nothing written later is lost. | `NothingLeftBehind`; `a_held_machine_stays_stopped` |
| MOVE-003 | Which side is released is decided once and saved by the application before either is released, and the destination is first made ready after that. | `NeverBoth` (controls `decide-twice`, `wake-the-destination-before-deciding`) |
| MOVE-004 | A machine is removed only after the move was decided for the other one, and the source only when the destination also has the checkpoint. | `SomewhereToGo` (controls `remove-an-unsettled-source`, `remove-an-unsettled-destination`) |
| MOVE-005 | A release ends the move on its machine for good, held or not. A `leave` or `arrive` that lands afterwards answers `MoveEnded` and changes nothing, so new work is never replaced and a machine is never held by a move that is over. | `NewWorkIsKept`, `NeverStuck`; `a_late_step_never_undoes_a_move` |

MOVE-003 and MOVE-004 are the application's to keep: `IMachines` sees one machine at a time and cannot tell that both sides were released. [Moving the files of a piece of work](folder-move.md) does see both ends, so there the SDK saves the decision itself. It holds a project's folder instead of a machine, which works today on every cloud.

MOVE-001 and MOVE-005 are the cloud adapter's to keep. A check in one request and the act in another would leave a gap for a late request, so the hold and the ended moves have to be read by the request that acts. An adapter that cannot do that must not offer moves. The ended moves are kept with the machine: one key for each move it took part in.

## Model coverage

The model has one move, one source and one destination. Every request can be repeated, lost, or take effect at any later moment, and the source can be woken at any time by anyone. It starts with a destination that rests, because `arrive` stops it: a new machine that already runs, but works on nothing yet, counts as resting here. It does not model file contents beyond "older" and "newer", the transport of a checkpoint, or two moves of one chat at once. Nine controls remove one rule each, and the checker finds the failure for every one.
