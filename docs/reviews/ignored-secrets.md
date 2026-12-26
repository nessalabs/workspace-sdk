# The ignored secrets of a repository: quality and adversarial review

## Scope

`moving::ignored_secrets`, added against `c70d994`. An independent code-quality reviewer (Q) and a separate adversarial reviewer (A).

## Findings on `ef134c1`

| Finding | By | Disposition |
| --- | --- | --- |
| P2: names what is in a folder that `.workspaceignore` names, when a later rule takes it back in, and what is in `.workspace` | Q, A | Fixed: folders are gone through from the top, and one that stays is not opened. A test compares the answer with a real move |
| P2: a relative path or a link to a folder in the repository was answered as if it were the top | Q, A | Fixed: the path is resolved first |
| P2: the rules were read again for each file, 10.5 s for 8,000 files | A | Fixed: each `.workspaceignore` is read once |
| P2: a secret in a folder that git may not read is passed over, where a move stops | A | Kept and written down. git lists nothing there, and whoever copies the project cannot read it either |
| P3: the pages said more than it does, and named an error that does not exist | Q, A | Fixed |
| P3: a file that is gone after git listed it failed the call | A | Fixed: it is passed over |
| P3: the tests moved in `deletion.rs` have nothing to do with this | Q | Kept: without it clippy of Rust 1.101 stops on main. The pull request says so |

## Findings on `b7f2982`

Both reviewers accepted it, with no P1 or P2 open. 600 random repositories gave the same names as a real move.

| Finding | By | Disposition |
| --- | --- | --- |
| P3: a repository in a folder for sign-ins is opened, and the page said it is not | Q, A | The page is right now: a move carries it too |
| P3: a missing root and a worktree whose repository is gone answer errors that were not named | Q, A | Written down |
| P3: a folder in the repository was still answered when a path above it has a `:` | A | Fixed: the folder is looked at before git is asked |
| P3: a folder for sign-ins that goes away in between failed the call | A | Fixed: it is empty then |
| P3: no limit on the number of files | Q | Kept: the caller decides what it copies |

## Checks

On Linux, debug build, without network: the tests about secrets, and clippy with every feature and target.
