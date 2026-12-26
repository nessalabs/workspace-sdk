---
id: "folder-move"
title: "Move the files of a piece of work"
kind: "statechart"
sourceRevision: "3efe068742ea64ecc0510994267beda2f8aaf6cf"
status: "implemented"
summary: "A project's folder is held on both machines, copied, compared, and
  then opened on one of them. Nothing is lost or mixed when a step fails."
parent: "workspace-sdk"
sources:
  [
    "src/moving/domain/ledger.rs",
    "src/moving/application/mover.rs",
    "src/moving/infrastructure/folder.rs",
    "src/moving/infrastructure/layout.rs",
    "src/moving/infrastructure/place.rs",
    "src/moving/infrastructure/secrets.rs"
  ]
diagramLinks: { Decided: "machine-move" }
model: { "spec": "tla/folder-move.tla", "config": "tla/folder-move.cfg" }
modelCheck:
  sourceRevision: "5c78e739a12010b4a369b20cda0bff5a75c91f48"
  checker: tlc-1.7.4
  date: 2026-12-23T15:40:06.299Z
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

Neither folder is open now. The application calls `carry` again with the same key. The box goes on with the phase it was in, compares every file with the checkpoint, and answers. The computer is compared with the checkpoint once more, in case an editor saved something. Only then is "moved" saved, the box opened and the computer's folder left shut, with its files. Had the person given up instead, "returned" would be saved, the computer opened first, and the box would get back what it had. Both are told at the same time, so a box that is slow or gone for good never keeps the computer shut.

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
| FOLDER-004 | A checkpoint is put only into a folder that is empty, or that is exactly what it was when its work last left it. That is looked at twice: before anything is sent, and again when everything has been received. After a crash before everything that was there is out of the way, it is put back and looked at again. | `NothingReplaced` (controls `arrive-over-new-work`, `place-without-another-look`); `work_that_did_not_come_from_a_move_is_never_replaced`, `work_that_arrived_is_not_replaced_by_another_project`, `an_edit_at_the_destination_during_the_transfer_is_not_replaced`, `work_done_after_a_crash_is_not_replaced` |
| FOLDER-005 | One decision is saved for each move, by the `Mover`, before either folder is told. The first one saved stands. Then both are told at once, and neither waits for the other. | `OnlyOneWorks` (control `decide-twice`); `two_decisions_at_once_save_one`, `neither_end_waits_for_the_other_to_be_told` |
| FOLDER-006 | "Moved" is decided only after everything is in place and was compared with the checkpoint. | `PutBackWhole`, `WorksOnTheLatest` (control `decide-before-it-is-in-place`); `an_edit_while_everything_is_put_in_place_stops_the_move`; the random folders below |
| FOLDER-007 | An ended move stays ended in both folders. A request that comes late answers `MoveEnded` and changes nothing. A key is for one direction: asked the other way round, both folders refuse. | `NeverStuck` (controls `forget-an-ended-departure`, `forget-an-ended-arrival`); `a_request_that_comes_after_the_end_changes_nothing`, `a_key_is_not_used_for_the_way_back` |
| FOLDER-008 | A move that is given up puts back what the destination had. Doing so only moves files back and reads what that machine wrote down itself, so nothing that arrived can prevent it. Whatever a move replaced, and whatever someone changed meanwhile, is kept until someone calls `let_go`. A repository is prepared as a copy and swapped by renaming, see below. | `PutBackWhole` (control `give-up-without-putting-back`); `a_full_disk_at_any_step_leaves_what_was_there`, `what_someone_wrote_while_the_destination_was_held_is_kept`, `files_and_rules_that_cannot_be_read_do_not_wedge_the_folder`, `a_repository_that_cannot_be_used_does_not_touch_the_one_that_is_there`, `no_stash_is_lost_wherever_it_stops`, `edits_that_rules_would_leave_out_are_kept_too`, `a_commit_made_in_what_arrived_is_kept_when_it_is_given_up` |
| FOLDER-009 | Bytes are named by their SHA-256 and checked before they are used. A file the destination has, and has not changed, is not sent. | `an_unchanged_file_is_never_sent_twice`, `a_transfer_goes_on_where_it_stopped`, `received_bytes_are_read_again_before_they_are_used`; damaged bytes in the random folders |
| FOLDER-010 | Hooks, and unless the application says otherwise (FOLDER-011) files with the usual names of secrets, and every setting but a short list of harmless ones stay on their machine, and the caller is told which. A checkpoint from another machine cannot bring a hook or such a setting, write outside the folder, or make this machine send a file with such a name on the way back. | `secrets_hooks_and_sign_ins_stay_and_are_named`, `a_repository_from_elsewhere_cannot_bring_a_program`, `nothing_is_written_through_a_link_or_a_file`; the tests in `untrusted.rs` |
| FOLDER-011 | An application can let secrets travel (`Secrets::Travel`), for machines that are all the same person's. Then such files go there and come back like the rest, also where git ignores them. That is chosen where the `Mover` is made: a machine that began the same move with another choice is refused before anything is sent. A secret that did not leave with the work is never replaced or removed by it. | `an_ignored_secret_goes_there_and_comes_back_changed`, `only_what_is_named_like_a_secret_goes_along`, `a_rule_about_what_is_in_a_folder_lets_its_secret_travel`, `a_secret_deleted_there_is_deleted_here_whatever_else_is_in_its_folder`, `a_secret_in_a_folder_that_is_ignored_there_now_is_not_taken_for_deleted`, `what_an_older_version_saved_keeps_secrets_where_they_are`, `folders_named_like_secrets`, `an_ignored_secret_travels_without_a_repository`, `a_deleted_secret_is_back_when_the_move_is_given_up`, `ignored_things_stay_in_place_after_git_cleaned_up_there`, `a_move_given_up_leaves_secrets_where_they_were`, `an_ignored_name_that_is_not_text_does_not_stop_a_move`, `a_folder_can_still_say_that_a_secret_stays`, `secrets_that_never_left_are_not_replaced_or_removed`, `a_move_is_not_taken_up_with_another_choice`, `a_box_that_says_secrets_travel_is_not_believed`, `the_ignored_secrets_are_the_ones_that_a_move_carries`, `a_folder_in_a_repository_is_asked_for_its_own_ignored_secrets`, `a_secret_that_a_copy_would_not_ignore_is_not_named`; every second of the random folders below |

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

What stays is listed in `Carried::left_behind`. On the way back, this machine's own build output, secrets that did not leave and sign-ins are where they were, also when the folder they are in changed meanwhile. When that folder did not come back at all, they are in what is kept until `let_go`. The SDK never follows a link to find them.

What the other machine writes in `.gitignore` counts on the way back, as after a `git pull`: a file that was only ignored here, and has no usual name of a secret, can travel then.

A remote whose address changed on the other machine loses its sign-in here. The old one is in what the move kept, until `let_go`.

### Secrets

A project often needs its `.env` to build or run. An application that moves work between a person's own machines makes its `Mover` with `Mover::new(records).secrets(Secrets::Travel)`. The default is `Secrets::Stay`.

| | `Stay` | `Travel` |
| --- | --- | --- |
| `.env`, `config/server.pem` | Stays | Travels, with its permissions |
| `conf/.env`, where a rule names what is in `conf`, such as `conf/*` | Stays | Travels |
| `node_modules/pkg/.env`, where a rule names the folder `node_modules` and nothing in it is committed | Stays | Stays with the folder |
| `.ssh`, `.aws` and other folders for sign-ins | Stay | Travel, also where git ignores them |
| A folder that has only the name of a secret file, such as a Python environment called `.env` | Stays | Like every other folder |
| One that `.workspaceignore` names | Stays | Stays |
| Hooks, sign-ins in `.git/config`, build output | Stay | Stay |

With `Travel`, a secret that was changed or deleted there is changed or deleted here when the work comes back, unless the folder it was in did not come back or is ignored as a whole there. That is only so when it left with `Travel` too. Otherwise the secret here is this machine's own: it stays as it is, and one that arrives with the same name and other contents is refused.

A folder that is ignored only because each thing in it is, stays whole when no secret is in it. When one is, the folder travels with the secret, and each other thing in it is named as what stays. `Why::IgnoredInside` tells the two kinds of whole folder apart, and one of the other kind in it is named too, so that a secret that was deleted there is not taken for one that stayed.

An application that makes a worktree or a copy of a project itself asks `moving::ignored_secrets` which secrets git ignores in a folder of the repository. Of what git ignores, it names the files that `Travel` carries, but not those in another repository in this one, unless it is in a folder for sign-ins, and not those that a copy would not ignore: ones that only `core.excludesFile` of this machine names, or a `.gitignore` that is ignored itself.

The bytes of a secret are then also in what a move keeps in `.workspace-sdk/move` on both machines, until `let_go`.

Secrets are known by name, such as `.env`, `*.pem`, `id_rsa` or `.ssh`: the list is `src/checkpoint/domain/secret_names.rs`. A token in a file with another name travels. A secret that is committed exactly as it is travels too, because the history holds it already. With `Stay` its bytes are compared for that, so it stays when git was told to overlook its changes, or when it is committed encrypted. The staged content of a secret travels: git has stored it.

Not carried: times, owners, access lists, extended attributes, and logs of where branches pointed. A file with several names becomes several files. Large files kept by Git LFS travel as files where they are checked out, not from its store.

A history that was cut short (`git clone --depth`) arrives as short as it is. One that was fetched further on the other machine is that long here too, and shorter again if the move is given up.

## How a repository is replaced

When the work comes back, the destination has an older version of the same repository. It is not changed. Its `.git` is copied beside it. Files of commits are written once, so the copy links to the same ones and is quick and small. The copy gets the new commits, branches, stashes and settings, and what is staged. Then it is made sure that nothing in the original changed since the copy began: not a setting or a hook, and that git did not clean it up or add a worktree. If something did, the answer is `Busy`, and asking again makes a new copy. Then the two change places by renaming, together with the files.

Giving up only renames them back, so nothing that arrived can damage what was there. The old `.git` is kept until `let_go`. A submodule comes along with the `.git` that holds it.

That cannot be done where other worktrees need the same `.git` all the time. So the folder's own repository stays where it is when it has other worktrees, is one, or is kept outside the folder. It is changed only in ways that take nothing away:

- Its settings stay as they are.
- New stashes are added on top. None is removed, also when the move is given up.
- Branches change in one step, and never one that another worktree has checked out.
- What each branch was is kept under `refs/workspace-sdk`. Giving up puts the branches back. When someone changed one meanwhile, or has checked it out, theirs stays, and what it was is kept until `let_go`. So does a new branch that this folder itself was switched to.
- What someone committed there on no branch, or staged, is not written over: the move stops with `Disturbed`, and giving up keeps it. While git itself holds the index, for example during a `git commit`, the answer is `Busy`.

A linked worktree inside the folder is another piece of work. It stays with everything in it, is named in `left_behind`, and its branch travels with the repository. While something arrives it is out of its place for a moment, like everything else that stays.

`layout.rs` is the one place that decides which of the two a repository is, or that it is neither. Both ends ask it before anything changes, so a repository that could not come back does not leave.

Checked by `what_could_not_come_back_does_not_leave`, `cleaning_up_during_the_copy_makes_it_start_again`, `what_changes_in_a_repository_after_the_copy_is_not_lost`, `a_worktree_that_is_added_after_the_copy_keeps_its_repository`, `a_worktree_in_the_folder_stays_with_its_work`, `other_worktrees_can_be_used_at_every_step`, `stashes_that_worktrees_share_are_only_added_to`, `a_branch_someone_changed_meanwhile_hides_no_commit`, `work_on_no_branch_in_a_shared_repository_is_kept`, `work_on_no_branch_done_after_a_crash_is_kept`, `giving_up_leaves_branches_that_other_worktrees_need`, `a_hook_or_a_worktree_made_in_what_arrived_is_kept`, `a_branch_checked_out_elsewhere_during_the_transfer_is_not_moved`, `a_submodule_goes_there_and_comes_back`, `a_branch_without_commits_is_one_again_when_a_move_is_undone` and `a_second_name_for_a_branch_does_not_arrive_where_worktrees_share_branches`.

## What is refused

Before any file changes:

- names that are not UTF-8, or that the destination's disk cannot tell apart, and more than 250,000 entries;
- files their owner cannot read, folders their owner cannot open, and rules about what to ignore that cannot be read;
- partial clones, and plain files that git would take for a repository without a `.git`, since its settings could run a program;
- repositories kept in a way that could not come back whole: a repository deeper in the folder, or a submodule, that has other worktrees (a deleted one that was locked still counts until `git worktree unlock` and `git worktree prune`); a submodule of a repository that has some; a submodule that names its repository by a full path or keeps it outside the repository around it; links in `.git`, but for its hooks; a worktree or submodule whose repository is not where it says; and objects borrowed from another repository by a relative path;
- a branch that only stands for another one (`git symbolic-ref refs/heads/old refs/heads/new`), in a repository that is shared with other worktrees or kept outside the folder, or on its way to one. Check out the other branch wherever the name is checked out, and then remove it with `git symbolic-ref -d`. A name for a branch that does not exist is not seen, and a destination that is not shared itself is not asked, so its own names are found only on the way back;
- a repository that other worktrees need here, or that holds a submodule that arrives, when it does not come back;
- a branch, stash or setting that changed on both machines in different ways, or a branch that another worktree has checked out there. One whose folder is gone counts until `git worktree prune`, since it may only have been renamed;
- a file that arrives where the destination has another one of its own that did not leave with the work, or where a worktree or a repository of this machine's own would lose the folder it is in. Move that one away first.

## Which routes are real today

| Route | Today | Waits for |
| --- | --- | --- |
| Folder to folder on one machine | Works | |
| Between two machines, over any connection that runs `workspace-supervisor --serve-folder` there | Works. Tested with that program in processes of its own, killed at random | |
| A person's computer to their own Cloud Box and back | Works. Ran from a Mac to a Boat box and back on 2026-12-25, also with the line cut and with a move given up (`examples/move_there_and_back.rs`). Secrets that travel were tried on one machine only | A supervisor built from this version in the box |
| Between a Boat box and an Agent37 box | The same, through the application in the middle. It never ran on real boxes | The same |
| Moving a whole machine with everything on it | Not offered | A cloud that can refuse a wake |
| Windows | Not offered | Locks and permissions there |
| A chat with its files | Not offered | The piece that moves chats, which also has to make Nessa ask for a `WorkPermit` |

## Limits an application has to know

- When a folder on the other machine holds only ignored things in the end, a file that was deleted from it there is still here after the way back. A secret is not, with `Secrets::Travel`.
- The hold is in `.workspace-sdk/move` in the project. Deleting that folder, for example with `git clean -fdx`, or putting a disk back to an earlier moment, forgets it. An application that opens a chat should also check its own record of where the chat is.
- Everything is built beside the old files first, so the destination needs room for the project twice. Too little room for the files is said before any is sent; too little for the history, once its size is known and before it is sent.
- When a disk has no room left even for the hold's own small file, the destination stays held until there is some. The work goes on at the source meanwhile.
- A folder that is a part of a larger repository moves as plain files.
- When a computer loses power while git changes a shared repository, git can leave a lock file behind (`index.lock`). The move answers `Git` or `Busy` until someone removes it, as every git command does.
- A file of a kind that never travels, such as build output, that someone makes in a destination during a transfer is kept with what was there before when it is in the way.
- A linked worktree shares its branches and stashes with the others. What others changed is left alone when the moved work did not change it too. When it did, the move stops.
- Both machines need git 2.32 or later. Older ones do not tell which folders hold only ignored things, and then those things travel.
- The person's own settings stay in force. If one includes a file of the project (`include.path = ../.gitconfig`), what the other machine wrote in that file is in force too, as it would be after a `git pull`. The move itself runs no program such a file names, as long as git knows `GIT_NO_LAZY_FETCH`. Older versions, probably those before 2.45, can be made to fetch missing objects with a program of the file's choice.
- A rebase that is under way can hold commands to run. They travel, and git runs them only when someone continues the rebase.

## Why not one of the other ways to copy files

- `checkpoint` and `SyncService::handoff` move a workspace the SDK made itself, whose place is a value in its own state file. They take the files a project tracks, and nobody else may write there meanwhile. A person's own project has an editor open, unfinished work and more than files. Use `handoff` for such workspaces, and `moving` for a folder that belongs to a person.
- nessa-sync keeps growing collections of small records alike everywhere, and does not know one owner, folders, or a decision. [What it would need](../research/nessa-sync-for-moves.md) is written down.

## Model coverage

The model has two folders and one or two moves one after another, where the second starts at any point after the first was decided. Every request can be lost, repeated or take effect at any later moment. A program can work, stop or die at any time. An editor can save without asking, also in the destination, except while the files are being put in place: what happens then is only tested. So is another project that arrives at a folder whose work came from elsewhere. The saved check has one move, at most two versions of the work, and 366 states. `tla/folder-move-wide.cfg` has two moves and three versions: 14,720 states, run by hand with TLC 1.7.4 because Nessa Docs takes at most 2,000. Eleven controls remove one rule each, and the checker finds the failure for every one.

After a crash the model only goes on; that what was there is put back and looked at again first is checked by `work_done_after_a_crash_is_not_replaced`.

The model does not know files. `random_folders_arrive_whole_or_not_at_all` does: random folders with repositories, merges under way, links, odd names and read-only folders are moved up to three times, while requests and answers are lost, bytes damaged and disk steps fail. Any other error fails the test. What arrived is compared by listing files and asking git, not by the code under test. `MOVE_SEEDS=0..1000` runs a thousand of them.
