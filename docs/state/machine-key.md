---
id: "machine-key"
title: "Get a machine once and find it again"
kind: "statechart"
sourceRevision: "9ee6b6490f1d780a90743083a02a589205c8c79d"
status: "implemented"
summary: "One key names one machine from before it is asked for until after it
  is removed, on every cloud."
parent: "workspace-sdk"
sources:
  [
    "src/ports/i_machines.rs",
    "src/ports/i_machine_cloud.rs",
    "src/providers/cloud_machines.rs",
    "src/providers/creation.rs",
    "src/testing/machines_contract.rs"
  ]
diagramLinks: { Moving: machine-move }
model: { "spec": "tla/machine-key.tla", "config": "tla/machine-key.cfg" }
modelCheck:
  sourceRevision: "9ee6b6490f1d780a90743083a02a589205c8c79d"
  checker: tlc-1.7.4
  date: 2026-12-23T09:47:13.088Z
  config: tla/machine-key.cfg
  modelDigest: 1d3430c4ebe3331e7f9e212db9704fb5358d111110134187496267b0da1607ea
  states: 89
  held:
    - AlwaysFindable
    - NoSecondOverAKnownOne
    - NeverChosen
    - RemovedStaysRemoved
    - OthersUntouched
    - RetiredIsSwept
  broke: []
  unchecked: []
---
A cloud machine costs money from the moment it exists, even when the answer that named it was lost. The caller makes a key and saves it before asking. From then on the key names that machine: asking again finds it, and removing it retires the key for good.

`IMachines` is what an application uses. `CloudMachines` is its one implementation and owns every rule on this page. A cloud adapter implements `IMachineCloud`, which only reports and changes what the cloud has, so a new cloud gets the same rules without writing them again.

## Example: the answer to a creation is lost

An application saves key `box-17-a` and asks for a machine. The cloud makes it, but the connection drops first and the application sees `ProvisioningUncertain`. It asks again with the same key and request. The SDK looks for the key's label on the cloud, finds the machine, and answers it. If the application gives up instead, it calls `remove` with the key alone, and repeats that until the answer is `Removed`.

## Progress and ownership

```mermaid
stateDiagram-v2
    [*] --> Looking: caller saves the key / create
    Looking --> Asking: nothing carries the key
    Looking --> Named: one machine carries it
    Looking --> Ambiguous: a search finds several
    Asking --> Named: answered
    Asking --> Looking: answer lost, ask again
    Named --> InUse: key not retired
    Named --> Removing: key retired meanwhile
    InUse --> InUse: ready, stop, state
    InUse --> Moving: leave
    Moving --> InUse: release
    InUse --> Removing: remove / retire the key first
    Ambiguous --> Removing: remove / all of them
    Removing --> Removing: not confirmed, ask again
    Removing --> Removed: nothing carries the key
```

| Fact | Owner |
| --- | --- |
| Which keys exist and what each is for | The application, saved before the first ask |
| Which keys are given up | The application's store, through `IRetiredKeys` |
| Which machines exist, carry a key and bill | The cloud, read through labels it was given in the creation request |
| When a machine starts, stops or is given up, its budget and its network rules | The application |
| One machine per key, removed stays removed, others untouched | `CloudMachines` |

## Rules

| Rule | What it promises | Checked by |
| --- | --- | --- |
| MACHINE-001 | Every machine carries its key's label from creation, so `list` shows it, running or stopped, even if the caller lost its id. | `AlwaysFindable`; contract `lost_answers_make_one_machine`, `every_machine_is_listed` |
| MACHINE-002 | A request to make one is sent only after a search by key found none. | `NoSecondOverAKnownOne`; `lost_answers_make_one_machine`, `a_key_names_one_machine` |
| MACHINE-003 | A search that finds several machines under one key answers `Ambiguous`: all are listed, none is chosen, and `remove` removes all. | `NeverChosen`; `several_machines_are_never_chosen_between` |
| MACHINE-004 | The key is retired before anything is deleted, and read again after a creation is answered. A retired key never hands out a machine. | `RemovedStaysRemoved`; `a_removed_machine_stays_removed` |
| MACHINE-005 | A machine that lands late, after its key was retired, is listed as retired, and `remove` takes it away. | `RetiredIsSwept`; `a_late_machine_is_swept` |
| MACHINE-006 | A saved id is only a hint. A machine that does not carry the key is never stopped, changed or removed by its id, and one that does is found and removed even when the saved id is wrong or gone. | `OthersUntouched`; `other_machines_are_never_touched` |
| MACHINE-007 | What a cloud cannot do is in `limits()`, and a request that needs it is refused before the cloud is asked. What it can do reaches the machine. | `what_a_cloud_cannot_do_is_told_first`, `a_machine_is_given_what_was_asked_for`, `a_connection_goes_to_the_machine_asked_for` |
| MACHINE-008 | A failed read is an error, on whichever page, never a shorter list or an absent machine. A refused credential is told as one, except by a creation or a connection. | `a_failed_read_is_never_an_empty_answer`, `a_refused_credential_is_told_as_one`, `every_machine_is_listed` |
| MACHINE-009 | Stopping, waking, removing and taking a snapshot can each be repeated after a lost answer. | `every_step_can_be_repeated`, `a_snapshot_is_taken_once` |
| MACHINE-010 | A machine is restored from exactly the snapshot the caller saved. Several under one key, which a late attempt can leave, are `Ambiguous`. | `a_snapshot_is_taken_once` |
| MACHINE-011 | A machine that runs something else than was asked for is named and refused. An answer that made no sense is an error, not a refusal. | `an_error_that_says_nothing_happened_is_true`, `a_machine_that_is_not_what_was_asked_for_is_refused`; Boat `a_found_vm_gets_the_checks_a_new_one_does`, `a_vm_with_a_wipe_pending_passes_once_it_was_stopped`, Agent37 `an_answer_that_makes_no_sense_is_never_a_refusal` |
| MACHINE-012 | An error says that nothing changed only when nothing did, whichever request of the operation failed. | `an_error_that_says_nothing_happened_is_true` |

## Failure and retry

`ProvisioningUncertain`, `Timeout`, `Provider` and `Records` say nothing about whether a machine exists. Repeat the same call. `Ambiguous` and `KeyRetired` stay as they are. `Ambiguous` machines all go on billing until someone decides, as the next paragraph says. `MachineError::applied()` answers `No` only for the errors after which nothing changed and nothing will. `NotFound` from `remove` means nothing carries the key now; a creation the cloud has not acted on yet can still land, so an application that ever lost a creation's answer calls `list` from time to time and removes whatever it reports as retired. A machine under a key it does not recognize, or with no key, may be someone else's: a person looks at it. The SDK does not run that sweep by itself. A stop or a wake can land late in the same way; `state` tells where a machine stands.

`create` is for getting a machine, not for using one again. It judges what it finds by the account as it stands now, so a machine that was admitted and used can be refused later, for example after someone edited its environment. No answer is by itself a reason to remove a machine, neither a refusal nor `Ambiguous`: only the application knows whether the disk may hold work, and `remove` deletes everything the key names. What it does in each case is said in the documentation of `IMachines`. A machine refused as `Pending` passes once it was stopped and is asked for again.

`remove` first deletes the machine whose id was saved and then searches for others, so a search that fails keeps no known machine billing. It still answers the failure, because another machine may be left.

`Unkeyed` means that nothing carries the key and the saved id names a machine with no key at all. Boat VMs made before this contract are like that: they carry no label, so `CloudMachines` neither finds nor changes them. Stop and delete those through the code that made them, or label them first; `list` shows them as `unkeyed`. Agent37 instances made before carry the key already.

Attempts for one key are serialized by the caller. Where `limits().idempotency` is `Tagged`, two attempts at the same moment, or one that lands after a second was sent, can make two machines. One of them can then be handed out by the attempt that made it, before any search sees both. The next search does, and MACHINE-003 applies from there.

## Cost

Reading, stopping, waking or connecting to a machine whose id is known makes a constant number of requests. `create` and `remove` always search by key, and the others do when the id is missing or gone: one filtered request on Boat and EC2, and one read of the whole list on Agent37, which has no filter, and on Fly, whose filter may miss a machine on a lost host. EC2 is read up to three times before an instance counts as gone. `list` reads every machine of the account once, page by page. One retired key is kept for each machine ever removed.

## Model coverage

The model has one key, one serialized caller, up to two creation requests that can be lost or land at any later moment, and another person's machine. It assumes the cloud's list shows a machine as soon as it exists; a cloud that lists late, as EC2 does for some seconds, can lead to a second machine, which MACHINE-003 then covers. It does not model snapshots, admission, time or the cloud's own idempotency keys. Seven controls remove one rule each, and the checker finds the failure for every one.
