---
id: "folder-move"
title: "Move the files of a piece of work"
kind: "statechart"
sourceRevision: "7f5246386b388ded600cdb71bfc97d3ce3f16038"
status: "implemented"
summary: "A project's folder is held on both machines, copied, compared, and
  then opened on one of them. Nothing is lost or mixed when a step fails."
parent: "workspace-sdk"
sources:
  [
    "src/moving/domain/ledger.rs",
    "src/moving/application/mover.rs",
    "src/moving/infrastructure/folder.rs",
    "src/moving/infrastructure/place.rs"
  ]
diagramLinks: { Decided: "machine-move" }
model: { "spec": "tla/folder-move.tla", "config": "tla/folder-move.cfg" }
modelCheck:
  sourceRevision: "7f5246386b388ded600cdb71bfc97d3ce3f16038"
  checker: tlc-1.7.4
  date: 2026-12-23T12:08:09.328Z
  config: tla/folder-move.cfg
  modelDigest: a1da42d26c9ab64879b7eff8b6edeba96a730bdab27ea90838d207c4e4f5a3a9
  states: 366
  held:
    - OnlyOneWorks
    - WorksOnTheLatest
    - NothingReplaced
    - NothingLeftBehind
    - NeverStuck
    - SomewhereToWork
    - PutBackWhole
  broke: []
  unchecked: []
---
`moving` takes the files of one piece of work from one machine to another, and back. A `Mover` holds the project's folder on both sides, copies what the other side lacks, compares, saves one decision, and opens the folder on one side only.

It holds **the folder, not the machine**. [Keep one machine working during a move](machine-move.md) asks the cloud to refuse a wake, and no cloud we use can do that. A machine also runs other work: holding a whole Cloud Box for one chat would stop all its chats. So the hold is a file in the project itself, and every program that wants to work there asks it first.

## Example: the network drops halfway

A person moves a project from their computer to their own Cloud Box under move `move-0001`. `leave` shuts the folder for new work, waits until every program there has ended, and takes the checkpoint. The box says which files it lacks and gets them in batches. Then the network drops while the box puts them in place.

Neither folder is open now. The application calls `carry` again with the same key. The box goes on with the phase it was in, compares every file with the checkpoint, and answers. The computer is compared with the checkpoint once more, in case an editor saved something. Only then is "moved" saved, the box opened and the computer's folder left shut, with its files. Had the person given up instead, "returned" would be saved, the computer opened first, and the box would get back what it had. Each side is told also when the other cannot be reached, so a box that is gone for good never keeps the computer shut.

```mermaid
stateDiagram-v2
    [*] --> Working
    Working --> Held: leave / no new work, wait for the rest
    Held --> Captured: nothing works / checkpoint saved
    Captured --> Copying: need / destination held and looked at
    Copying --> Placing: everything received and checked
    Placing --> Arrived: compared with the checkpoint
    Arrived --> Decided: source unchanged / moved
    Held --> Decided: give up / returned
    Captured --> Decided: give up / returned
    Copying --> Decided: give up / returned
    Placing --> Decided: give up / returned
    Arrived --> Decided: give up / returned
    Decided --> [*]: open one folder, end the move on both
```

## Rules

| Rule | What it promises | Checked by |
| --- | --- | --- |
| FOLDER-001 | Programs work in at most one of the two folders. Each asks the folder itself, and gets a permit only while the folder is not held and its work has not left. | `OnlyOneWorks`, `WorksOnTheLatest` (controls `work-in-a-held-folder`, `open-the-folder-the-work-left`); `every_reachable_ledger_keeps_the_rules` |
| FOLDER-002 | The checkpoint is taken after the folder was held and the last permit came back. | `OnlyOneWorks` (control `capture-while-someone-works`); `nothing_is_captured_while_a_program_works_and_none_starts_after` |
| FOLDER-003 | The source's files, and what is checked out, staged and under way there, are compared with the checkpoint once more before the decision. So are its own branches, tags and stashes, unless other worktrees share them. A program that asked nobody, such as an editor, stops the move instead of losing what it wrote. | `NothingLeftBehind` (control `decide-without-another-look`); `a_file_that_changes_on_the_way_stops_the_move` |
| FOLDER-004 | A checkpoint is put only into a folder that is empty, or that is exactly what it was when its work last left it. That is looked at twice: before anything is sent, and again when everything has been received. | `NothingReplaced` (controls `arrive-over-new-work`, `place-without-another-look`); `work_that_did_not_come_from_a_move_is_never_replaced`, `an_edit_at_the_destination_during_the_transfer_is_not_replaced` |
| FOLDER-005 | One decision is saved for each move, by the `Mover`, before either folder is told. The first one saved stands. | `OnlyOneWorks` (control `decide-twice`); `two_decisions_at_once_save_one` |
| FOLDER-006 | "Moved" is decided only after everything is in place and was compared with the checkpoint. | `PutBackWhole`, `WorksOnTheLatest` (control `decide-before-it-is-in-place`); the random folders below |
| FOLDER-007 | An ended move stays ended in both folders. A request that comes late answers `MoveEnded` and changes nothing. A key is for one direction: asked the other way round, both folders refuse. | `NeverStuck` (controls `forget-an-ended-departure`, `forget-an-ended-arrival`); `a_request_that_comes_after_the_end_changes_nothing`, `a_key_is_not_used_for_the_way_back` |
| FOLDER-008 | A move that is given up puts back what the destination had. Doing so only moves files back and reads what that machine wrote down itself, so nothing that arrived can prevent it. Whatever a move replaced, and whatever someone changed meanwhile, is kept until someone calls `let_go`. | `PutBackWhole` (control `give-up-without-putting-back`); `a_full_disk_at_any_step_leaves_what_was_there`, `what_someone_wrote_while_the_destination_was_held_is_kept`, `files_and_rules_that_cannot_be_read_do_not_wedge_the_folder`, `a_commit_made_in_what_arrived_is_kept_when_it_is_given_up` |
| FOLDER-009 | Bytes are named by their SHA-256 and checked before they are used. A file the destination has, and has not changed, is not sent. | `an_unchanged_file_is_never_sent_twice`, `a_transfer_goes_on_where_it_stopped`, `received_bytes_are_read_again_before_they_are_used`; damaged bytes in the random folders |
| FOLDER-010 | Files with the usual names of secrets, hooks, and every setting but a short list of harmless ones stay on their machine, and the caller is told which. A checkpoint from another machine cannot bring a hook or such a setting, write outside the folder, or make this machine send a secret on the way back. | `secrets_hooks_and_sign_ins_stay_and_are_named`, `a_repository_from_elsewhere_cannot_bring_a_program`, `nothing_is_written_through_a_link_or_a_file`; the tests in `untrusted.rs` |

FOLDER-001 holds for programs that ask. Whatever starts an agent in a project has to take a `WorkPermit` first and keep it until the agent and what it started have ended.

## Who can hold a machine

| Where the work is | Can the cloud refuse a wake? | What holds the work instead |
| --- | --- | --- |
| A person's own computer | There is no cloud to ask | The folder |
| Boat | No. Its resume request has no lock, version or condition, and a stop can throw away later changes | The folder |
| Agent37 | No. `start` wakes any stopped instance, also one that is set not to wake by itself | The folder |

Both were read from the clouds' own documentation on 2026-12-23. `limits().moves` stays false for both, and moving a whole machine waits for a cloud that can refuse.

## What travels

- Files with their contents and permissions, empty folders, and links as they are written.
- What git does not know yet, too. What git or `.workspaceignore` ignores stays, since it is built again or belongs to that machine.
- Repositories the way git sees them: branches, tags, stashes, what is staged, and a merge, rebase, pick or bisect that is under way. Only commits the other side lacks are sent, as one pack.
- A few settings by name, such as remotes without their sign-in, and who commits.

What stays is listed in `Carried::left_behind`. On the way back, this machine's own `.env`, build output and sign-ins are where they were, also when the folder they are in changed meanwhile. The SDK never follows a link to find them.

Secrets are known by name, such as `.env`, `*.pem`, `id_rsa` or `.ssh`: the list is `src/checkpoint/domain/secret_names.rs`. A token in a file with another name travels. A secret that is committed exactly as it is travels too, because the history holds it already. Its bytes are compared for that, so it stays when git was told to overlook its changes, or when it is committed encrypted. The staged content of a secret travels: git has stored it.

Not carried: times, owners, access lists, extended attributes, and logs of where branches pointed. A file with several names becomes several files. Large files kept by Git LFS travel as files where they are checked out, not from its store.

A history that was cut short (`git clone --depth`) arrives as short as it is. One that was fetched further on the other machine is that long here too, and shorter again if the move is given up.

Refused before anything changes:

- names that are not UTF-8, or that the destination's disk cannot tell apart, and more than 250,000 entries;
- files their owner cannot read, and folders their owner cannot open;
- partial clones, and plain files that git would take for a repository without a `.git`, since its settings could run a program;
- a branch, stash or setting that changed on both machines in different ways, or a branch that another worktree has checked out there;
- a file that arrives where the destination has another one of its own that never travels. Move that one away first.

## Which routes are real today

| Route | Today | Waits for |
| --- | --- | --- |
| Folder to folder on one machine | Works | |
| Between two machines, over any connection that runs `workspace-supervisor --serve-folder` there | Works. Tested with that program in processes of its own, killed at random | |
| A person's computer to their own Cloud Box and back | Every part is here. It never ran on a real box | Saurav's yes to run on a real cloud, and a supervisor built from this version in the box |
| Between a Boat box and an Agent37 box | The same, through the application in the middle | The same |
| Moving a whole machine with everything on it | Not offered | A cloud that can refuse a wake |
| Windows | Not offered | Locks and permissions there |
| A chat with its files | Not offered | The piece that moves chats, which also has to make Nessa ask for a `WorkPermit` |

## Limits an application has to know

- The hold is in `.workspace-sdk/move` in the project. Deleting that folder, for example with `git clean -fdx`, or putting a disk back to an earlier moment, forgets it. An application that opens a chat should also check its own record of where the chat is.
- Everything is built beside the old files first, so the destination needs room for the project twice. Too little room for the files is said before any is sent; too little for the history, once its size is known and before it is sent.
- When a disk has no room left even for the hold's own small file, the destination stays held until there is some. The work goes on at the source meanwhile.
- A folder that is a part of a larger repository moves as plain files.
- A linked worktree shares its branches and stashes with the others. What others changed is left alone when the moved work did not change it too. When it did, the move stops.
- Both machines need git 2.31 or later.
- The person's own settings stay in force. If one includes a file of the project (`include.path = ../.gitconfig`), what the other machine wrote in that file is in force too, as it would be after a `git pull`.
- A rebase that is under way can hold commands to run. They travel, and git runs them only when someone continues the rebase.

## Why not one of the other ways to copy files

- `checkpoint` and `SyncService::handoff` move a workspace the SDK made itself, whose place is a value in its own state file. They take the files a project tracks, and nobody else may write there meanwhile. A person's own project has an editor open, unfinished work and more than files. Use `handoff` for such workspaces, and `moving` for a folder that belongs to a person.
- nessa-sync keeps growing collections of small records alike everywhere, and does not know one owner, folders, or a decision. [What it would need](../research/nessa-sync-for-moves.md) is written down.

## Model coverage

The model has two folders and one or two moves one after another, where the second starts at any point after the first was decided. Every request can be lost, repeated or take effect at any later moment. A program can work, stop or die at any time. An editor can save without asking, also in the destination, except while the files are being put in place: what happens then is only tested. The saved check has one move, at most two versions of the work, and 366 states. `tla/folder-move-wide.cfg` has two moves and three versions: 14,720 states, run by hand with TLC 1.7.4 because Nessa Docs takes at most 2,000. Eleven controls remove one rule each, and the checker finds the failure for every one.

The model does not know files. `random_folders_arrive_whole_or_not_at_all` does: random folders with repositories, merges under way, links, odd names and read-only folders are moved up to three times, while requests and answers are lost, bytes damaged and disk steps fail. Any other error fails the test. What arrived is compared by listing files and asking git, not by the code under test. `MOVE_SEEDS=0..1000` runs a thousand of them.
