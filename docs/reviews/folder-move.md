# Moving a project's folder between machines: quality and adversarial review

## Scope

The change against `main` at `8c9968e`: `src/moving`, `workspace-supervisor --serve-folder`, the names of secret files in `src/checkpoint/domain/secret_names.rs`, and the state page [folder-move](../state/folder-move.md) with its model.

An independent code-quality reviewer (Q) and a separate adversarial reviewer (A) read each version. They were new subagents every time, worked in clones of their own, and never saw each other's findings. Codex was not available for this change.

## Rounds

| Round | Version | P1 | P2 | Decision | What was behind the findings |
| --- | --- | --- | --- | --- | --- |
| 1 | `e8de2e5` | not counted | not counted | Neither accepted | What the disk and git can do was assumed instead of asked: crashes between two steps, rules from the other machine, files only staged |
| 2 | `3bf2c41` | 8 | 9 | Neither accepted | The repository that was there was changed where it is, so undoing it could go wrong in many ways |
| 9 | `075e037`, all fixes since the merge | 0 | 1 | One fresh reviewer: nothing is lost or stuck; wrong advice in a text. Corrected, and not read again | The advice forgot that the name may be checked out |
| 3 | `d54ad04` | 5 | 9 | A did not accept; Q accepted with two fixes | Each unusual way of keeping a repository was handled where it was met, and some were not |
| 4 | `a292787` | 4 | 8 | The new structure held; A and Q accepted once the findings were fixed | Repositories that other worktrees share: undoing asked fewer questions than doing |
| 5 | `b640405` | 0 | 4 | A and Q accepted once the findings were fixed | Which branches stay was decided twice when undoing, and one name stood for two ways of comparing |
| 6 | `0a9d5d8`, only the fixes of round 5, after they were merged | 0 | 1 | One fresh reviewer: needs a fix | Whether someone had switched the folder to another branch was guessed from how it is now, instead of compared with what was written down before |
| 7 | `8a4e256`, only the fix of round 6 | 0 | 1 | One fresh reviewer: needs a fix | git was asked which branch is checked out, and answered with the branch that one stands for. The move itself can change that |
| 8 | `6369354`, only the fix of round 7 | 1 | 2 | One fresh reviewer: needs a fix | The same again elsewhere: a branch that only stands for another one means two things. The code was changed so that there is none where it matters |

Each time the shared cause was changed instead of its cases:

- After round 1, every step is saved before it starts and has one that undoes it, and nothing that arrives is asked when a move is given up.
- After round 2, a repository is prepared as a copy beside the old one, and the two change places by renaming.
- After round 3, `layout.rs` alone decides whether a repository is copied, stays where it is, or cannot move at all. Both ends ask it before anything changes. A copy is compared with its original.
- After round 8, a branch that only stands for another one is such a layout too. Three rounds had each found one more place that read it differently.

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
| In a repository that stays where it is, staged files and commits on no branch were written over after a crash, or while git held a lock | Fixed: one question is asked before every such write, and "it cannot be told" counts as someone's work |
| Giving up took a branch away from another worktree or from the folder itself, or failed for ever because of a new one | Fixed: such a branch is left alone, and what it was is kept |
| After a move was given up, a folder that was on a branch without commits refused every later move | Fixed: compared with what was checked out before. The test fails at five steps, then gives up or goes on |
| In a repository that stays where it is, a branch that only stands for another one led to wrong answers about what is checked out, in three places | Such a repository is refused before anything changes, by `layout.rs` like every other layout. Repositories that are swapped whole keep such names |
| A worktree that had been renamed counted as deleted, and its branch moved under it | Fixed: refused until `git worktree prune` |
| New branches at the source were not seen when its repository is kept outside the folder | Fixed: only other worktrees are a reason not to look |
| Hooks and commits made in a repository that had just arrived were deleted by giving up | Fixed: everything in its `.git` is compared, not only what travels |
| A worktree in an ignored folder lost its place when the folder did not come back | Fixed: refused |
| A setting in a file of the project made git run a program during the move | Fixed: git is told not to look at signatures, the one way that was found |
| The name of a setting can hold a token | Fixed: such a setting stays, and its name is not shown |

## Checks

All on Linux with git 2.43 and Rust 1.97, debug builds, without network. The version is the one the state page names; only a test changed after it.

| Command | Result |
| --- | --- |
| The library's tests under `moving::`, as a user without special rights | 114 passed, 1 left out (it needs a small disk, next row) |
| `a_disk_that_is_really_full` on a 40 MB disk | Passed |
| `a_full_disk_at_any_step_leaves_what_was_there` with `MOVE_EVERY_STEP=1` | Passed |
| `random_folders_arrive_whole_or_not_at_all` with `MOVE_SEEDS=3000..4000` | Passed: 955 moves arrived, 1,044 were given up and put back. Seeds 0 to 3,000 passed on the versions before |
| 17 rules removed from the code, one at a time | A test failed for every one |
| `check.mjs --models` and `probe-models.mjs` | Every rule of the seven models held, and every broken version was caught |
| Every command of `scripts/quality-gate.sh`, one by one | Passed, except `terminal_path_search_skips_a_non_executable_shadow_before_a_valid_program`, which fails as root, because root passes over file permissions. It passes as root without that right (`setpriv --bounding-set=-dac_override,-dac_read_search`). It is not part of this change |

Tests that call `ssh` need its client installed.

After the fixes of rounds 6 to 9, on the version that the state page names now: 120 tests under `moving::` as a user without special rights and the one on a small disk; seeds 6000 to 6500 on the version of round 9 and 7000 to 7100 on this one; the library's tests with all features; the test that kills the processes at both ends; `clippy` for three feature sets; the documentation build; and the model. Removing each new check made a test fail.

## Limits

- On a real cloud it ran only on one Boat box, with one small project, as [below](#a-real-cloud-box). It never ran on Agent37, on a disk without hard links, or through a real power cut. Crashes are simulated at every step, and by killing the processes at both ends.
- What a program does in the folder in the moment between the last look and the swap is not seen by the move. It is in what is kept until `let_go`.
- The limits of the design itself are on the [state page](../state/folder-move.md#limits-an-application-has-to-know).

## A real Cloud Box

On 2026-12-23 `tests/move_folder_live.rs` ran three times between a Mac (git 2.54.0) and one small Boat box (Ubuntu 24.04, git 2.43.0), each time into a new empty folder, at commit 44606e6. The project had 400 small files, one of 12 MB, a merge under way, staged and unstaged changes, a stash and a tag.

| Step | Time |
| --- | --- |
| Connect | 2 to 3 s |
| There, the first time | 7 to 14 s |
| Back, with a few files changed | 5 to 6 s |
| There, with the line cut 5 or 6 times | 22 to 25 s |
| Cut once, then given up | about 5 s |

After every step both sides were compared: file contents, links, what may be run, branches, tags, the stash, staged changes and the merge. They were what they should be. Not compared: empty folders, other permissions and git settings. In one run the box was stopped for more than ten minutes and came back on another host; the project was still complete there. In another run it came back on the same live machine, which proves nothing about a restart. One more run was ended by the script that restarts the box, because it saw the same machine again; the move was not at fault.

The box ran for about 9 minutes and was deleted afterwards. The connection was the `boat ssh` command, not this SDK's own SSH adapter. No agent was working in the folder.

The move that was given up was cut so early that the box had probably changed nothing yet. Putting back what was there is shown by the tests on one machine, not by this trial. The checks that the commit in the box succeeded, and that `.env` kept its contents here, were added after these runs.

What to know before repeating it:

- Boat usually resumes the same live machine within ten minutes of a stop. Wait longer, and compare `/proc/sys/kernel/random/boot_id`.
- When the command in the box fails, `boat ssh` writes a line of JSON to standard output and always exits with 1.
- What a move replaced stays in `.workspace-sdk/move` until `let_go`, so a box can hold the project twice.
