# Commands through the open SSH connection: quality and adversarial review

Decision: **PASS** from both independent reviewers. No P1/P2 finding is
open.

## Scope

- `src/providers/openssh/connection.rs`: `run` without an input is a session
  of the connection's master instead of a connection of its own. Its standard
  input is a lease: sshd closes it when the caller or the connection goes, and
  the wrapper ends the command. The wrapper says when the command starts.
- `src/ports/i_connection.rs`: what sharing means for a command that is lost
  or timed out.

## Commands and results

- `cargo test --features boat --lib connection -- --include-ignored` with a
  local `sshd` and an account named `user` (Ubuntu 24.04, OpenSSH 9.6): 32 pass.
- One `true` with 80 ms of round trip added, plain `ssh`, five times each:
  0.76 s with a connection of its own, 0.17 s through an open one. On
  localhost a shared `run` takes about 40 ms. A few samples, not a baseline.
- Adversarial tries on real sshd: 360 and 240 mixed runs with `MaxSessions 2`,
  320 connections cut while a command starts, 40 connects. No command ran
  twice, and none was called lost while its connection lived.

## Findings

| # | Severity | Finding | Disposition |
|---|---|---|---|
| 1 | P1 | A command that sshd had no session for was answered as `Lost`, though it never ran: after dropped commands that were still ending, and beside file channels | Fixed. The wrapper says when the command starts. A session that ends without that, while the master answers, ran nothing, and the command runs on a connection of its own. A dropped command keeps its place until it has ended |
| 2 | P2 | Counting the free sessions when connecting took them all, and sometimes made connecting 5 s slower | Fixed. Nothing is counted when connecting |
| 3 | P2 | A first fix also asked processes to end that appear during the grace, such as what a command starts to save its work | Fixed. Ending a session is as it was, and a test holds the grace |
| 4 | P3 | A command that timed out before it started ran later | Narrowed, and said in the port: the machine may already have been asked |
| 5 | P3 | A finished command gave its place back late | Fixed |
| 6 | P3 | The branch for a master that dies before the command started had no test | Fixed |
| 7 | P2 | Found by Codex on the pull request, and named as contrived in round 2: where a login sends standard output elsewhere, a shared command that exits with 255 ran twice | Fixed. The first command of a connection shows whether the start is seen; where it is not, no command is shared |

Three rounds; both reviewers passed the final scope.

## Residual limitations

- A machine whose sshd takes fewer sessions than the default ten may refuse a
  file channel while commands run.
- A master that lives but does not answer within a second makes a refused
  command read as `Lost`.
- Not tried: a real network cut, macOS as the client, a live machine.
