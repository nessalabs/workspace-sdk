# Secrets that travel with a moved folder: quality and adversarial review

## Scope

`Secrets::Travel` in `src/moving`: rule FOLDER-011 of [folder-move](../state/folder-move.md), against `cb6decf`. An independent code-quality reviewer (Q) and a separate adversarial reviewer (A) read each version in clones of their own.

## Rounds

| Round | Version | P1 | P2 | Decision | What was behind the findings |
| --- | --- | --- | --- | --- | --- |
| 1 | `92c5a11` | 0 | 3 | Neither accepted | git was asked folder by folder, and what is in an ignored folder was guessed from the folder |
| 2 | `8bd026f` | 1 | 2 | Neither accepted | Every folder that holds only ignored things was opened, also without a secret in it |
| 3 | `e0ae116` | 0 | 1 | Neither accepted | A folder that is ignored as a whole inside another one was not named, so a secret in it was taken for deleted |
| 4 | `01288bb`, only the fix of round 3 | 0 | 1 | One fresh reviewer: needs a fix | What is named in a folder that stays was looked at for itself, not with its folder |

## Findings

| Finding | Disposition |
| --- | --- |
| A rule such as `conf/*` kept the secret in `conf` behind | Fixed: git's list of what is ignored is asked once and decides, not a second question about each folder |
| One or two programs were started for each ignored folder | Fixed by the same |
| A secret deleted on the other machine stayed here when only ignored files were left beside it | Fixed: the checkpoint says of a folder that no secret is in it (`Why::IgnoredInside`) |
| Ignored data was taken out of its place after git tidied up an empty folder on the other machine | Fixed: a folder without a secret stays whole |
| 250,001 ignored files, or an ignored name that is not text, stopped a move | Fixed by the same |
| A secret in a folder that is ignored as a whole inside such a folder was taken for deleted | Fixed: such a folder is named too |
| A repository in an ignored folder could not stay there when the work came back | Fixed: folders are looked at before what is in them, and what is in one that stays, stays with it. 1,200 random round trips with changed rules and deletions found nothing else |
| A Python environment called `.env` travelled | Fixed: only a file is a secret by its own name |
| git 2.31 does not tell which folders hold only ignored things, so those things travel | Older than this change. The page now asks for git 2.32 |
| An ordinary file deleted on the other machine is still here when only ignored files were left beside it | Older than this change, and written down as a limit |
| A first try that only waited for a program did not keep its choice | Fixed, found on the pull request: it is saved before the wait |
| A repository in a folder of sign-ins hid that folder's name, so its ignored files stayed | Fixed, found on the pull request |
| Giving up stopped, or followed a link, when someone had replaced the folder of a deleted secret | Fixed, found on the pull request: such a secret stays among what is kept |
| Going on after a stop took a file from elsewhere when someone had put a link in place of the folder of a deleted secret | Fixed, found on the pull request: the path is looked at again right before, and the move says what was disturbed |
| The example guessed from the clock when a move was under way | Fixed, found on the pull request: its line hangs after so many bytes |

## Checks

On Linux with git 2.43, debug builds, without network. The secret tests also with git 2.32.7 and 2.51.0, built from source.

| Command | Result |
| --- | --- |
| The library's tests under `moving::` | 141 passed, 1 left out (it needs a small disk) |
| Random folders, 100 seeds, every second one with `Travel` | Passed |
| `examples/move_there_and_back` on one machine, the supervisor in a process of its own | Passed three times. It was not run on a real cloud with `Travel` |

In the container these fail with and without the change: seven tests that need `ssh-keygen` or a sign-in helper that is not installed, and `terminal_path_search_skips_a_non_executable_shadow_before_a_valid_program`.
