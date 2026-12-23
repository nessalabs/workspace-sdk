# Moving a project's folder between machines: quality and adversarial review

## Scope

The change against `main` at `8c9968e`: `src/moving`, `workspace-supervisor --serve-folder`, the names of secret files in `src/checkpoint/domain/secret_names.rs`, and the state page [folder-move](../state/folder-move.md) with its model.

An independent code-quality reviewer (Q) and a separate adversarial reviewer (A) read each version. They were new subagents every time, worked in clones of their own, and never saw each other's findings. Codex was not available for this change.

## Rounds

| Round | Version | Decision | What was behind the findings |
| --- | --- | --- | --- |
| 1 | `e8de2e5` | Neither accepted | What the disk and git can do was assumed instead of asked: crashes between two steps, rules from the other machine, files only staged |
| 2 | `3bf2c41` | Neither accepted | The repository that was there was changed where it is, so undoing it could go wrong in many ways |
| 3 | `d54ad04` | A did not accept; Q accepted with two fixes | Each unusual way of keeping a repository was handled where it was met, and some were not |

Each time the shared cause was changed instead of its cases:

- After round 1, every step is saved before it starts and has one that undoes it, and nothing that arrives is asked when a move is given up.
- After round 2, a repository is prepared as a copy beside the old one, and the two change places by renaming.
- After round 3, `layout.rs` alone decides whether a repository is copied, stays where it is, or cannot move at all. Both ends ask it before anything changes. A copy is compared with its original.

## Findings that changed the design

| Finding | Disposition |
| --- | --- |
| Stashes, commits or settings at the destination were lost or mixed when a move failed halfway | Fixed: the old `.git` is not touched, and is kept until `let_go` |
| A setting the other machine sent could make git fail in the repository here, and giving up with it | Fixed: only the copy ever has it |
| A machine that only said "working" kept the other one shut | Fixed: both are told at once, and one of them may be missing |
| Work that had arrived could be replaced by a third folder | Fixed: a folder is replaced only while its work is away |
| What someone changed in what had arrived was thrown away when rules ignored it | Fixed: every name counts, whatever is ignored |
| git cleaning up during the copy left a broken repository that was called complete | Fixed: the original's files are compared before and after the copy, and before the swap |
| Worktrees of a repository deeper in the folder lost their repository, or it could never be given up | Fixed: refused before anything leaves |
| A `.git` with links to another one was changed through the copy | Fixed: refused before anything leaves |
| After a crash, the move went on over work done since | Fixed: what was there is put back and looked at again |
| The name of a setting can hold a token | Fixed: such a setting stays, and its name is not shown |

## Limits

- It never ran on a real cloud: that costs money and waits for the owner. Nor on macOS, on a disk without hard links, or through a real power cut. Crashes are simulated at every step, and by killing the processes at both ends.
- What a program does in the folder in the moment between the last look and the swap is not seen by the move. It is in what is kept until `let_go`.
- The limits of the design itself are on the [state page](../state/folder-move.md#limits-an-application-has-to-know).
