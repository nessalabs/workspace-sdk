# Bump `pty-runtime` to `4ad1c58c`: quality and adversarial review

Decision: **PASS** from both independent reviewers. Zero P1/P2 findings are
open.

## Scope

- `Cargo.toml`: bump `pty-runtime` git revision from
  `c68837e2b7bf1c9009e1a4587a1a58107ec0425c` to
  `4ad1c58c5fa4c7e639550c07764a0b84eaeb95a5` (`nessalabs/pty-runtime#33`,
  preserving `default-features = false`).
- `Cargo.lock`: refresh `pty-runtime*` crates to `4ad1c58c5fa4c7e639550c07764a0b84eaeb95a5`
  and update `libc` from `0.2.189` to `0.2.192` to satisfy
  `pty-runtime-infrastructure`'s `libc = "=0.2.192"` pin.
- `docs/pty-integration.md`: update the documented `pty-runtime` revision to
  `4ad1c58c5fa4c7e639550c07764a0b84eaeb95a5`.

## Commands and results

Executed on Ubuntu 24.04 (`x86_64`, `rustc 1.100.0`, `netcat-openbsd` installed):

- All mechanical steps from `scripts/quality-gate.sh`:
  - `cargo fmt --all -- --check`: pass.
  - `cargo clippy --locked` across `--all-features`, default, `--no-default-features`,
    `portability`, `container`, `agent37`, `fly`, `ec2` (`--all-targets -- -D warnings`): pass.
  - `cargo build --locked` for `--all-features --example pty_live_probe`,
    `--no-default-features --example pty_live_probe`, `--bin workspace-supervisor`,
    and `--no-default-features --features portability --bin workspace-supervisor`: pass.
  - `cargo test --locked` across `--all-features`, `--no-default-features --features space --test space_provider_contract`,
    `agent37`, `fly`, `ec2`, `--no-default-features`, default, and `portability`: pass.
  - `RUSTDOCFLAGS='-D warnings' cargo doc --locked --no-deps` (default and `--all-features`): pass.
  - `cargo test --locked --test runtime_performance -- --ignored --nocapture`: pass (0.93s).
  - `cargo test --locked --test runtime_pty_performance -- --ignored --nocapture`: pass (13.35s;
    15 samples across populations 1 and 4; 821–864 KiB/s observed throughput;
    18 open descriptors; 5112–5544 KiB supervisor RSS).
- Dependency graph audit:
  - `libc`: single version (`0.2.192`).
  - `tokio`: single version (`1.53.1`); `mio`: single version (`1.2.3`).
  - `pty-runtime*`: single revision (`4ad1c58c5fa4c7e639550c07764a0b84eaeb95a5`),
    `ghostty` and `event-stream` disabled.
  - `rust-version = "1.89"` aligned across `workspace_sdk`, `boat_client`, and
    `pty-runtime`.

## Independent reviewers and findings

- **Independent Code-Quality Reviewer** (subagent `7d9c6f5d000504289c8565f657893aad`): **PASS**
- **Independent Adversarial Reviewer** (subagent `d0f3de43b1f0d12f497d320e360f8194`): **PASS**

| # | Reviewer | Severity | Finding | Disposition |
|---|---|---|---|---|
| 1 | Code-Quality | P3 | `docs/pty-integration.md:4` still cited old `pty-runtime` rev `c68837e2b7bf1c9009e1a4587a1a58107ec0425c`. | Fixed: updated to `4ad1c58c5fa4c7e639550c07764a0b84eaeb95a5`. |
| 2 | Adversarial | P3 | `Cargo.lock` remains on `tokio 1.53.1` / `mio 1.2.3` (`pty-runtime#33` bumped `tokio` only in dev-dependencies). | Deferred out of scope: kept this PR strictly scoped to the `pty-runtime` rev bump and required `libc` update; `workspace-sdk/Cargo.toml` does not exact-pin `tokio`, so downstream workspaces resolve `tokio 1.55.1` without conflict. |

## Residual limitations

- Local verification ran on Linux `x86_64` with `rustc 1.100.0`; `macos-15` and
  `local-sshd` jobs are verified in GitHub Actions CI, and MSRV `1.89`
  compatibility was verified via crate metadata (`rust-version`) and upstream
  diff inspection rather than a local `rustc 1.89.0` build.
- Because `scripts/quality-gate.sh` exceeds a single 10-minute command timeout
  locally when running all feature suites sequentially, lines 6–23 and lines
  24–30 were executed back-to-back in two consecutive commands covering 100% of
  the script.
