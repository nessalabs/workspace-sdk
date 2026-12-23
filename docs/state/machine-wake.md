---
id: "machine-wake"
title: "Wake a cloud machine and know it is ready"
kind: "statechart"
sourceRevision: "8b2345efc39acd7e439fbb485b77becc208fe6a1"
status: "implemented"
summary: "A machine is called ready only from one read that shows it running
  what was proven, and a wake that fails is put back."
parent: "workspace-sdk"
sources:
  [
    "src/providers/waking.rs",
    "src/providers/sandbox/machines/team.rs",
    "src/providers/fly/cloud.rs",
    "src/providers/ec2/cloud.rs"
  ]
diagramLinks: {}
model: { "spec": "tla/machine-wake.tla", "config": "tla/machine-wake.cfg" }
modelCheck:
  sourceRevision: "8b2345efc39acd7e439fbb485b77becc208fe6a1"
  checker: tlc-1.7.4
  date: 2026-12-23T11:30:58.811Z
  config: tla/machine-wake.cfg
  modelDigest: aa84795bd904fee87ece71554e67618e6eaa47b9862ed8cee59dc6e51944278c
  states: 482
  held:
    - ReadyWasRead
    - OnlyItsOwnWakeIsPutBack
    - AFailedWakeIsPutBack
    - WakesOnlyTheStopped
    - OneWake
  broke: []
  unchecked: []
---
Boat's team side, Fly and EC2 only take a request to start a machine. The machine starts later, can fail or be deleted meanwhile, and someone else can stop it. `waking::ready` is the one place that turns this into the answer `IMachineCloud::ready` promises. A person's Boat box and Agent37 have their own longer checks and do not use it.

## Example: a sandbox that does not come up

A team chat gets a message and its sandbox rests on EC2. The application calls `ready` with the proof it saved. The adapter reads the instance once: it is stopped, and its image is the proven one. It asks EC2 to start it and reads again every few seconds. After five minutes the instance is still `pending`, so the adapter asks for a stop and answers `Timeout`. Had the instance already been running when the call began, it would have been left alone, because someone may be using it.

```mermaid
stateDiagram-v2
    [*] --> Looking
    Looking --> Judging: one read
    Judging --> Ready: runs what was proven
    Judging --> Looking: starting or stopping / pause
    Judging --> Looking: stopped, not woken yet / wake
    Judging --> Failing: gone, failed or something else
    Looking --> Failing: no answer, or out of time
    Failing --> PutBack: this call woke it / ask for a stop
    Failing --> LeftAsItWas: this call did not
```

| Fact | Owner |
| --- | --- |
| Where the machine stands and what it runs | The cloud, both read in one answer |
| What it was proven to run | The application, which saved the `Proven` of its creation |
| Whether this call woke it | The call itself; it is kept nowhere |
| Which machine is meant, and whether it may still be used | `CloudMachines`, before this begins ([machine key](machine-key.md)) |

## Rules

| Rule | What it promises | Checked by |
| --- | --- | --- |
| WAKE-001 | Ready is answered only from one read that shows the machine running what was proven. A check made before the wake is not enough, nor is the cloud's word that it took the wake. | `ReadyWasRead`; `ready_is_read_and_not_assumed`, `one_that_cannot_become_ready_is_not_waited_for` |
| WAKE-002 | A machine this call woke is asked to stop again when the call fails. | `AFailedWakeIsPutBack`; `a_wake_that_fails_is_put_back` |
| WAKE-003 | A machine this call did not ask to wake is never stopped by it. Of two calls that both read it as stopped, both asked. | `OnlyItsOwnWakeIsPutBack`; `one_found_running_is_left_alone` |
| WAKE-004 | A wake is asked at most once in a call, and only of a machine read as stopped. One still stopping is waited for. | `WakesOnlyTheStopped`, `OneWake`; `one_still_stopping_is_woken_once_it_stopped` |

## Failure and retry

Every failure can be answered by calling `ready` again. The stop that puts a machine back is asked once and may be lost or refused, as EC2 refuses one while an instance is `pending`. The machine then runs until the application stops it, so an application stops a machine whose `ready` failed and that it will not ask for again. The same holds when the caller drops the call or its process ends in the middle, also when `CloudMachines` was given a shorter time than the five minutes and gives up first.

Two calls may both wake a machine at once. When one of them fails, it asks for a stop although the other may have succeeded, so an application makes one call for a machine at a time.

## Cost

One read, then one read each pause of two seconds for at most five minutes, and at most one wake and one stop. On EC2 a read that finds nothing is asked up to three times.

## Model coverage

The model has one call and one machine that the cloud, or anyone else, can stop, delete or change between any two steps. A wake can be lost or land at any later moment. It does not model time, several calls at once, or a caller that dies. Six controls remove one rule each, and the checker finds the failure for every one.
