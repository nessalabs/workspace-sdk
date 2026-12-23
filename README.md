# Workspace SDK

A Rust library for running work on a machine the user owns: their own computer,
a Boat cloud box, a container, or a server over SSH. It starts processes there,
lets you reconnect to them later, and moves project files between machines,
showing you any conflicts before it changes anything.

Your application brings the settings, storage paths, credentials and its own
agent loop. A small Rust program, the supervisor, runs on the target machine
and does the work there.

**Status:** version 0.2, not yet published to crates.io. Use it from source.

## Get started

You need Rust 1.89+, a POSIX system and Git.

```sh
cargo build --locked --no-default-features --features portability --bin workspace-supervisor
cargo run --locked --no-default-features --features portability --example local_workflow -- target/debug/workspace-supervisor
```

The example creates a workspace, runs a small job, reviews and applies file
changes, and cleans up. Running locally uses your own user's permissions; it is
not a sandbox.

## Use it

```toml
[dependencies]
workspace_sdk = { path = "/path/to/workspace-sdk" }
```

```rust,no_run
use std::{path::PathBuf, sync::Arc};
use workspace_sdk::{
    CommandSpec, CreateRequest, ProviderId, Result, WorkspaceId, WorkspaceSdk,
    infrastructure::FileStateRepository,
    providers::{LocalConfig, LocalProvider},
};

async fn run_workload(
    state_directory: PathBuf,
    workspace_directory: PathBuf,
    supervisor_binary: PathBuf,
) -> Result<()> {
    let state = Arc::new(FileStateRepository::new(state_directory)?);
    let mut local = LocalConfig::trusted_host(workspace_directory);
    local.supervisor = supervisor_binary;
    let sdk = WorkspaceSdk::builder(state)
        .provider(Arc::new(LocalProvider::new(local)?))?
        .build()?;

    let request = CreateRequest::new(WorkspaceId::new("experiment-1")?);
    let workspace = sdk.create(&ProviderId::new("local")?, request).await?;
    let run = workspace.start(CommandSpec::new("git").args(["--version"])).await?;
    let reference = run.reference(); // Persist this value to reconnect later.
    let _ = reference;
    Ok(())
}
```

Save `run.reference()` to reconnect to the same run later, even from a new
process.

## Features

The default build can create and attach workspaces, run commands and
terminals, read and write files, and open ports. Everything else is opt-in.

| Feature | Default | Adds |
| --- | --- | --- |
| `boat` | yes | The Boat cloud box provider. |
| `portability` | no | Checkpoints, file sync, handoff between machines, and recovery. |
| `container` | no | Docker and Podman containers. |
| `space` | no | Attaching to an existing SPACE sandbox. |
| `agent37` | no | Agent37 Cloud instances. |
| `fly` | no | Fly Machines. |
| `ec2` | no | Amazon EC2 instances. |
| `testing` | no | In-memory stores, a stand-in cloud, and the tests every machine cloud passes. |

Build the supervisor you deploy with `portability`, so it works with apps built
with or without it.

## Develop

```sh
cargo test --locked --all-features --all-targets
cargo clippy --locked --all-features --all-targets -- -D warnings
cargo fmt --check
scripts/quality-gate.sh    # the full local check
```

## Learn more

- [SDK guide](docs/sdk-guide.md): settings, runs, setup, sync, handoff and
  recovery.
- [State atlas](docs/state/README.md): how each part changes state.
- [Domain model](docs/domain-model.md) and [architecture](docs/architecture.md).
- [Validation evidence](docs/evidence/README.md): what is tested and its limits.
- [Coding standards](coding_standards.md) and [AGENTS.md](AGENTS.md).
- API docs: `cargo doc --no-deps --open`.
