# Using the Rust SDK

## Features

The default features are `["boat"]`. Checkpoints, sync, handoff, recovery,
Git worktrees and the file browser below need the `portability` feature; the
container provider needs `container`.

| Feature | Default | Adds |
| --- | --- | --- |
| `boat` | yes | The Boat provider (`BoatProvider`) and the reexported `boat_client`. |
| `portability` | no | Workspace portability: checkpoints (`checkpoint` engine), `SyncService` sync and handoff, `RecoveryService`, Git worktree helpers (`git`), `DirectoryObserver` and the `FileBrowsing` (`list_directory`, `read_versioned_file`, `publish_file`) and `TreeTransfers` (`export_tree`, `import_tree`, `remove_transfer`) backend capabilities with their supervisor operations; and on Unix `moving`, which takes a project's folder to another machine and back. |
| `container` | no | The Docker/Podman-compatible `ContainerProvider`. |
| `space` | no | The SPACE attachment provider (`SpaceProvider`). |
| `testing` | no | `MemoryStateRepository`, for tests only. |

Saved state reads and writes the same with or without `portability`. Deploy a
supervisor built with `portability`; one built without it refuses the
portability operations with `Error::Unsupported`, never a schema error.
The `FileBrowsing` and `TreeTransfers` traits and their `IBackend` accessors
(`file_browsing`, `tree_transfers`) exist only when the feature is on. A crate
outside this one that implements them must forward the feature, for example
`portability = ["workspace_sdk/portability"]`, and gate its implementations on
it.

## Register infrastructure explicitly

Create a `WorkspaceSdk` with an injected `IWorkspaceRepository`, then register each `IProvider`. `FileStateRepository` is the default durable implementation and, with `portability`, also implements `IWorkflowRepository`; `MemoryStateRepository` is useful for ephemeral consumers and tests. Keep state outside project roots.

The provider IDs default to `local`, `boat`, `ssh`, and `container`. Each adapter supports `with_id(ProviderId)` so one application can register multiple SSH hosts or cloud accounts. Credentials belong to configured providers and credential resolvers, never to `WorkspaceRef`. The pinned Boat client is reexported as `workspace_sdk::boat_client`, so consumers need no separate sibling dependency.

| IProvider | Construction | Create options | Attach options |
| --- | --- | --- | --- |
| Local | `LocalProvider::new(LocalConfig::trusted_host(base_dir))` | none; creates an owned project | `LocalAttachOptions { path }` |
| Boat | `BoatProvider::new(explicit_boat_api)` | `BoatCreateOptions::new(root)`: target root and Boat type/TTL/environment | `BoatAttachOptions { root, sandbox_id }` |
| SSH | `SshProvider::new(SshConfig::trusted_host(host, root))` | none; creates a project under the root | `SshAttachOptions { path }`; host keys and SSH login must already work |
| Container | `ContainerProvider::new(ContainerConfig::new(engine, image, root))` (feature `container`) | none; creates a labeled container/volume | `ContainerAttachOptions { container_id }` |
| SPACE | `SpaceProvider::new(config)` (feature `space`) | create is refused | `SpaceAttachOptions::new(sandbox_id, root)` |

Create with `CreateRequest::new(workspace_id)` or `CreateRequest::with_options(workspace_id, &options)`, and attach with `AttachRequest::new(workspace_id, &options)`. `ProviderOptions` erases the concrete type only for registry dispatch; the adapter decodes it immediately into its own schema. Create refuses attach-shaped options rather than ignoring them. Resource requirements are validated or rejected; they are never silently treated as provisioned. Boat sizing currently uses an explicit Boat type. Runtime resource checks can verify the CPU, memory, disk, platform and GPU needs of an existing host.

Local and SSH execution share the user's host permissions. Container isolation depends on the selected engine/image; the SDK does not claim a hardware security boundary. `create` returns an `OwnedWorkspace`, the only handle with `stop`, `destroy` and `inspect_delete`; `attach` returns a plain `Workspace`, which has no way to reach them: its backend is not public. A backend never offers lifecycle for an attachment: its `lifecycle()` and `deletion()` are `None`.

## Backend capabilities

`IBackend` holds only what every backend does: `descriptor`, `ensure_ready`, `refresh`, `exec`, `read_file` and `write_file`. Everything else is a small capability trait in `workspace_sdk::ports`, handed out by an `IBackend` accessor that returns `Some(self)` when the backend has it and `None` (the default) when it does not:

| Accessor | Trait | Methods |
| --- | --- | --- |
| `runs()` | `ManagedRuns` | `start`, `inspect_run`, `read_output`, `read_output_bytes`, `cancel` |
| `terminals()` | `Terminals` | `start_terminal`, `write_terminal_input`, `resize_terminal` |
| `private_state()` | `PrivateState` | `exec_private`, `start_private`, `ensure_private_directory`, `write_private_file`, `inspect_resources` |
| `ports()` | `Ports` | `policies`, `port` |
| `lifecycle()` | `Lifecycle` | `stop` |
| `deletion()` | `Deletion` | `destroy`, `inspect_delete` |
| `connections()` | `Connections` | `connection` |
| `file_browsing()` | `FileBrowsing` (`portability`) | `list_directory`, `read_versioned_file`, `publish_file` |
| `tree_transfers()` | `TreeTransfers` (`portability`) | `export_tree`, `import_tree`, `remove_transfer` |

A capability never refuses a call only because the backend lacks it; lacking it is `None`. It may still refuse one request, such as a port policy outside `Ports::policies`. `Workspace` methods keep their names and return `Error::Unsupported` naming the capability when the accessor is `None`; `Workspace::connection(forward)` opens a live connection. `OwnedWorkspace::stop` uses `Lifecycle`, and `destroy` and `inspect_delete` use `Deletion`. SSH stops its managed runs but cannot delete its target, so it offers `Lifecycle` without `Deletion`.

`Capabilities` flags are derived from the accessors (`<dyn IBackend>::capabilities()`): `managed_runs` from `runs`, `stop` from `lifecycle`, `destroy` from `deletion`, and `private_ports`/`hosted_ports` from the `Private`/`Authenticated` policies `Ports` reports; `file_transfer` is always true. `Workspace::descriptor()` and every descriptor the SDK saves carry the derived flags. The copy in a saved `MachineRecord` is a snapshot from the last connect, refreshed on every reconnect; the SDK decides nothing from it, so read flags from a connected `Workspace`.

## Deploy the Rust supervisor

Build `workspace-supervisor` for the target platform, with the `portability` feature so it serves every client build. `LocalConfig.supervisor` names the local executable. For remote providers, configure `SupervisorDeployment::Preinstalled { executable }` or `SupervisorDeployment::Upload { artifact, executable }`. `SupervisorArtifact` contains the local binary path and `TargetPlatform`; the adapter checks the target OS/architecture before upload. The supplied build must also support the target’s C runtime.

All roots are explicit: local application directories, SSH and Boat target roots, and the container mount root. No adapter assumes `/home/user`. An upload destination is also an explicit absolute target path. Keep private application state and credentials outside synchronized project roots.

The helper is Rust, so targets using a prebuilt artifact need no Python interpreter or Rust compiler. They still need the tools required by the workload and Git for file-tree checkpoint policy. Remote transport bootstrap uses the provider’s native file API or ordinary SSH/container transfer tools; it does not embed an interpreted supervisor.

## Workspaces and runs

Build a `CreateRequest` with `CreateRequest::new` or `with_options` and then set `resources`; the SDK fills in the saved provision key itself. Each workspace ID has one saved `MachineRecord`. The provider first checks the request with `check_create` or `check_attach`, which have no effect, so a request that can never succeed reserves nothing. Then `create` saves the record as `Provisioning` (with the provider's idempotency key, derived from the ID and the record's generation, so a create made after a forget never reuses an old key) and `attach` as `Attaching`, both before the provider does anything. The record then becomes `Ready` with the target's descriptor, or `Refused` with a typed `Refusal` when the provider rejects the target; records never move back, a Ready target never changes its reference, ownership or admission, and a Ready target can be refused only under the admission it was made Ready with. Repeating the same request continues from the saved state: a pending create asks the provider again with the same key, Ready reconnects, and Refused returns the saved refusal without calling the provider. When two callers race, the first outcome saved wins and the other caller gets it too. A different request under the same ID, including attaching where a create was reserved, returns a conflict. A record upgraded from an older state file (`RequestOrigin::Upgraded`) is adopted by the first create or attach that fits it. If a create never got an outcome and the provider confirms it holds nothing for it, `forget_unfinished(id, revision)` deletes the pending record read at that revision; revisions never repeat, so a request still in flight cannot land on a later record. `record(id)` reads it in any state; `workspace(id)` reconnects a Ready target and `connect(reference)` a saved reference, without recreating missing state. `owned_workspace(id)` and `connect_owned(reference)` return the stop and destroy operations only for a saved Ready target this SDK created; a target only reconnected here never qualifies, whatever its locator claims.

`Machines` keeps SDK-owned machines awake while something uses them. `hold(id, name)` wakes a resting machine and returns a `MachineUse` guard; the machine is in use exactly while a guard is alive. `rest_idle()` is the one path that stops machines, once they have had no use for the idle time the caller chose; `rest_every(period, report)` runs it on a timer. Opening for use and resting take the same per-machine lock, so a rest never stops a machine a new use has just opened. A machine that is being opened is skipped by a rest pass. Keep one `Machines` per state store, because its lock lives in memory. A `MachineUse` gives the workspace's operations but not stop or destroy; it derefs to `Workspace`, which has no public path to the backend's `Lifecycle`. A provider's own auto-stop lifetime is only a backstop for a process that dies.

`MemoryStateRepository` is only built with the `testing` feature: it forgets every record on drop, so a restarted caller would create a second target.

### Machines on any cloud

`IMachines` gets a machine from any cloud and gives it back. It is not the `Machines` above: that one keeps workspaces' machines awake while they are used, and this one works before there is a workspace, on nothing but a key.

Make a `MachineKey`, save it, then call `create`; after a lost answer, call `create` again with the same key and request. Save the `MachineRef` and `Proven` it answers and pass them to `ready` before each use. To give a machine up, call `remove` until it answers anything but `Pending`: the key is retired first, so a retry that is still running cannot bring the machine back.

```rust,ignore
let cloud = BoatCloud::new(boat_machines, "agents", "small")?;
let machines = CloudMachines::builder(cloud, retired_keys).build()?;
let request = MachineRequest::builder("bsh_base", Lifetime::Unlimited)
    .labels(labels)
    .build()?;
let key = MachineKey::new("box-17-a")?; // saved before the next line
let made = machines.create(&request, &key).await?;
match made.refusal().map(|refused| refused.cause) {
    // Save the machine and its proof; from now on call `ready`, not `create`.
    None => machines.ready(&request, made.machine(), made.proven()).await?,
    // It passes after a stop: call `create` again.
    Some(RefusalCause::Pending) => machines.stop(made.machine(), StopReason::NotAdmitted).await?,
    // Every answer for this key was a refusal, so nothing was done on it yet.
    Some(_) => while machines.remove(made.machine()).await? == Removal::Pending {
        tokio::time::sleep(Duration::from_secs(5)).await;
    },
}
```

Never use a refused machine, and never remove a key you saved a machine for that was not refused, without asking a person, whatever error or refusal you got. `create` judges a machine by the account as it is now, so one that was used for weeks can be refused after someone edited its environment, and its disk still holds the work.

Read `limits()` to choose a cloud: a request it cannot meet is refused with `NotOffered` before the cloud is asked. When an operation fails, `MachineError::applied()` answers `No` only when nothing changed. `ProvisioningUncertain`, `Timeout`, `Provider` and `Records` are worth asking again after; `Ambiguous` and `KeyRetired` are not (the documentation of `IMachines` says when a machine may be removed); the others need something fixed first, such as the credential, the balance or the request. `connect` can answer a refused credential as `Provider`, so stop asking after a few of those. The application supplies `IRetiredKeys`, a durable record of the keys it gave up. It also decides when a machine starts, stops and is given up, and removes the machines `list` reports as retired. The rules and their checks are in [Get a machine once and find it again](state/machine-key.md).

`BoatCloud`, `Agent37Cloud`, `FlyCloud` and `Ec2Cloud` are the clouds there are; [Clouds for machines](machine-clouds.md) says how each is set up. A new cloud implements `IMachineCloud` and runs `machines_contract!` against a stand-in for its service. `testing::StandInCloud` is a whole cloud in memory for an application's own tests.

Use `CommandSpec::new(program).args(...)`. A shell is used only if you explicitly choose `sh`, `bash`, or another shell as the program. Working directories and file API paths are workspace-relative and validated; arbitrary program execution remains as powerful as the chosen target's permissions.

`exec` waits for a bounded managed command and returns exit code, timeout and truncation flags. Use `start` for detached work. For retries after a lost response, call `start_with` using the same `RunId` and exactly the same request. Reusing an ID with different command, credentials or output retention settings is a conflict.

Persist `RunRef`; reconnect the workspace and call `workspace.run(reference.id)`. `Run::wait` only bounds the caller's wait. It does not cancel work. `cancel` requests process-group termination. A `Lost` state means the supervisor disappeared and execution outcome is unknown; investigate before starting a replacement.

Output cursors are absolute byte offsets. A page's `gap` signals that older bytes were evicted from the bounded tail. Logs contain UTF-8 text with replacement characters for invalid sequences; use the binary file API for binary artifacts. A process may print secrets into its output, so apply your application's output access/retention policy.

## Git worktrees

`git::GitWorktrees::new(anchor, git_executable)?.discover().await` reads
the repository visible from an existing `Workspace`. It executes the explicit
Git program through that workspace's backend, using the stable
[`worktree list --porcelain -z` format](https://git-scm.com/docs/git-worktree#_porcelain_format).
An inventory carries its anchor `WorkspaceRef` and target-host paths, branch or
detached HEAD state, and lock/prune annotations. Spaces and newlines are preserved.
Bare and unborn repositories are represented explicitly.

The inventory is an observation, not ownership or a portable worktree identity.
Refresh it before acting. To run work in a selected checkout, explicitly open an
attachment using the correct provider's attach options: `LocalAttachOptions`
takes a path, while `SshAttachOptions` takes a target-host path string. Continue
through the returned workspace's normal `exec` or managed-run API. Discovery does
not attach automatically, prune directories, grant deletion permission, or turn
an ordinary SDK-created directory into a Git worktree.

The command requests a ten-second execution deadline and disables inherited Git
repository redirects and inline configuration overrides. Host global/system
configuration and `safe.directory` checks remain in effect. Failed, timed-out,
truncated or malformed results produce no partial inventory. Acceptance is bounded
to 256 KiB combined stdout/stderr, 256 worktrees, 16 KiB per path and 4 KiB per
reason/reference. Backend capture limits apply before these acceptance checks.
The text execution port is lossy, so discovery rejects replacement characters and
supports only unambiguous UTF-8 metadata. Backend execution errors propagate;
captured Git stderr is not copied into discovery's own diagnostics.
`GitWorktreeDiscovery` remains a compatible alias for this same binding.

To create a checkout, choose and persist a `GitWorktreeCreateRequest` before
calling `GitWorktrees::start_create`. The request contains a workspace-qualified
`RunRef`, an absolute POSIX target-host path, a full new `refs/heads/` reference,
and a pinned full nonzero 40- or 64-hex commit object ID. Before managed creation,
a `rev-parse --verify --end-of-options OID^{commit}` invocation must
return exactly that full ID. Abbreviations, hex-named references and annotated tag
object IDs that peel to another commit are rejected. Verification and creation
set `GIT_NO_REPLACE_OBJECTS=1` so replacement refs cannot change the pinned tree.
Path and reference bounds match discovery: 16 KiB and
4 KiB. Paths reject NUL, replacement characters, empty components, `.` and `..`;
spaces and newlines remain literal arguments. The default deadline is 120 seconds
and output retention is 256 KiB; accepted bounds are 1–3600 seconds and 2 bytes–16 MiB.

```rust
use workspace_sdk::{git::{GitWorktrees, GitWorktreeCreateRequest}, RunRef};

let git = GitWorktrees::new(anchor.clone(), "git")?;
let request = GitWorktreeCreateRequest::new(
    RunRef { workspace: anchor.reference(), id: run_id },
    target_host_path,
    "refs/heads/new-work",
    pinned_oid,
)?;
// Persist request before launch; preserve all fields when retrying a lost reply.
let run = git.start_create(request.clone()).await?;
```

Creation uses the existing `Workspace::start_with` claim and returns the ordinary
`Run`. Built-in native managed backends prevent duplicate starts of the same
request and reject incompatible reuse of its run ID. Custom backends must honor
that launch contract. A successful start call does not establish Git success:
inspect or wait for the run, read its bounded output, or cancel it explicitly.
A waiting timeout leaves the process running. A transport error or `Lost` state
leaves its outcome uncertain; reconnect or retry the exact saved request instead
of choosing a new run ID. There is no inventory preflight on a create retry, so
an already successful path and branch do not prevent reconnecting to the claim.
Commit verification repeats before the creation claim on every `start_create`,
requires the repository and executable to remain available, and requests a
ten-second deadline with a 256 KiB combined output acceptance bound, checked
after the backend's own capture and allocation limits. It requests
no branch/worktree changes, but Git may fetch promised objects or write configured
diagnostics; these effects are outside the creation claim. Verification checks a
point in time and does not atomically bind the later command to a repository
namespace. To inspect an existing run without repeating verification, use
`anchor.run(request.run.id.clone())`.

The command uses Git's non-resetting `worktree add -b` behavior, described in the
[Git worktree documentation](https://git-scm.com/docs/git-worktree). Branch
validation follows [Git reference rules](https://git-scm.com/docs/git-check-ref-format).
Creation never adds force/reset options or issues rollback or deletion. Git may
reuse an existing empty directory. Git's own failure/signal cleanup may remove
an in-progress worktree, while partial files or a new branch may also remain.
The caller must keep the repository stable and serialize access to an exclusive,
quiescent destination, including against external creators. The caller must
trust the target Git executable, hooks, filters and host configuration: they run
with the host's authority and may change files or expose output. Execution is
bound to the workspace connection; concurrent external replacement of its
repository is not prevented. After confirmed zero exit, discover afresh and explicitly attach
the desired path through the existing provider. Creation does not grant deletion
permission or add a separate worktree registry, attachment, or cleanup lifecycle.

To remove a checkout, separately authorize its deletion and persist a
`GitWorktreeRemoveRequest::new(run_ref, target_host_path)` before calling
`GitWorktrees::start_remove(request.clone())`. It uses the same qualified run
identity, path syntax, deadline and output bounds as creation, and returns an
ordinary managed `Run`. It executes the literal argv
`git --no-pager -c status.showUntrackedFiles=all worktree remove -- PATH`.
The explicit setting keeps ordinary untracked-file checks effective even if host
configuration hides them. Git's dirty, locked, main-worktree and populated
submodule safeguards remain enabled. **Git can delete ignored files even without
force.** Failed or interrupted removal can partially delete files; no rollback or
blanket local-data preservation is promised. There is no force, unlock, prune,
reset, branch deletion, automatic cleanup or provider attachment destruction.

Stop all processes and users of the target before removal, and maintain exclusive,
quiescent access through terminal resolution or uncertainty. Creation and inventory
paths do not establish ownership or deletion permission. Pure lexical checks reject
a target equal to, or containing, the anchor's project or control directory, and
refuse malformed descriptor paths. The caller must additionally keep the anchor,
control storage and common Git repository metadata stable and physically outside
the removal subtree, including aliases and symlinks. These syntax checks do not
resolve physical aliases or prevent concurrent external repository replacement.

Removal performs no mutable existence or inventory preflight. Retry the exact
persisted request and run ID after an uncertain reply: built-in native backends
reconnect the existing launch claim even if its old target was removed and a new
checkout now occupies the path. A fresh ID authorizes a new execution; never use
one merely because the old outcome is unknown. Custom backends must honor the
managed launch contract. As with creation, successful start handling is not Git
success, waiting timeouts do not cancel, and transport errors or `Lost` remain
uncertain. Inspect the run before interpreting the outcome and discover afresh
after confirmed success. This operation does not change `Workspace::destroy`
permissions or introduce a worktree ownership registry.

## Credentials and preparation

Inject `ICredentialResolver`, `IRuntimeHost`, and `IPreparationStore` into `PreparationService`. `workspace.runtime_host()` connects runtime preparation to a connected workspace, and `BackendRuntimeHost::new(backend)` to a backend you hold. The host uses the `ManagedRuns`, `Terminals` and `PrivateState` capabilities and gives no way to stop or delete the workspace.

A `CredentialRef` is an application-owned identifier. The resolver returns `CredentialResolution::Available(SecretValue)`, `Missing`, or `Expired`. Only declare variables a workload or setup step requires. Ordinary command/recipe configuration is serializable; put credentials in secret fields and keep credentials out of arguments.

Build a `PreparationRequest` with a stable ID, matching target ID, private `owned_root` under `workspace.descriptor().control_root`, workspace working directory, `RuntimeRecipe`, `EnvironmentSpec`, and explicit `Authentication` choice. Recipe constructors `runtime::codex(version)`, `opencode(version, provider)`, `claude_code(version)`, and `generic(id, program, version)` require a pinned version.

The request authorizes its declared installer and setup commands. Existing compatible tools are reused. Installations use an owned prefix rather than replacing global tools. `SetupStep` pairs a read-only probe with an idempotent apply command; use it for Python dependencies, model/data downloads, or a custom server. Artifact storage is application-owned, and artifact paths are ordinary files subject to checkpoint size/filter rules.

`prepare` returns one of:

- `Ready`: build a command with `PreparedRuntime::launch_command`, then use `BackendRuntimeHost::launch`.
- `NeedsInput`: ask the user for the named missing or expired credential, update the resolver, and retry the same request.
- `NeedsAuthentication`: show the native authentication action and call `start_authentication` when the user chooses it. Poll its managed process/output and then check authentication again.
- `SetupFailed`: report the failed stage and retryability; repair the environment or update the recipe under a new request identity.

Codex and OpenCode handle their own native ChatGPT authentication. Native Claude Code keeps its supported login choices; an interactive terminal requirement is returned explicitly. Claude through OpenCode or a custom Agent SDK uses API or supported third-party credentials. Choosing subscription authentication never silently switches to API billing. See [authentication sources](research.md) for current product constraints.

`IRuntimeHost::provision_private_file` is available for an application's explicit private-file integration. The SDK only includes a built-in auth-cache provisioning action for Codex's documented file-backed cache. Ordinary sync never copies agent auth directories.

For an OpenCode server, `PreparedRuntime::opencode_server(port, password)` requires a password and defaults to loopback. Exposing a service requires both an intentional bind address and the target's supported private/authenticated port mechanism.

## Checkpoints and conflict review

Inject `GitCheckpointEngine::new(git_executable, state_directory)` into `SyncService` with a `IWorkflowRepository`. The default limits are 25,000 files, 32 MiB per file and 256 MiB of selected content. Large training datasets/model weights should be separate artifacts or use explicit, reviewed limits.

`SyncService::initialize(id, local_path, workspace, true)` captures the local baseline and populates an empty target. The final flag asserts that **all writers are stopped**. It is a contract with your application, not a filesystem lock on an editor. Retrying initialization retains the original baseline.

After a workload stops, call `sync_back`. It returns a `Reconciliation` containing a review directory, preserved original versions, conflicts, and the expected destination fingerprint. This operation leaves the local project unchanged.

For conflicts, edit the review directory and call `ICheckpointEngine::accept_resolution(reference, resolved_paths)`, acknowledging every conflicted path. Then call `apply_sync` with `ApplyOptions { quiescent: true, expected_fingerprint }`. Clean merges also require explicit apply. If the destination changed since staging, stage a new review instead of overwriting the edits.

Apply records a recovery checkpoint before changing files. Keep the returned recovery reference. `ICheckpointEngine::rollback` requires exclusive access and restores the selected pre-apply files; it can overwrite later selected-file edits, so review them first. An interrupted apply is recovered under the same reconciliation identity. Conflicts, incomplete restores and unknown run outcomes remain visible errors.

Mandatory exclusions include Git metadata, credentials, agent auth state, `.env*`, private keys, common dependency/build caches and SDK control state. `.gitignore` handles untracked files and `.workspaceignore` adds project-specific exclusions. Local captures report excluded paths. If Git probing fails or reports a non-worktree while a `.git` entry exists at the capture root or any ancestor, capture and tree export refuse rather than silently omit tracked files that match ignore rules. Ordinary directories without such markers retain their existing ignore behavior, including the prior behavior for bare repositories without a `.git` marker. Keep source files and Git metadata quiescent: these conservative marker checks do not atomically bind repository identity or prevent concurrent metadata replacement. This does not reconstruct Git history, branches or indexes. Binary content, executable bits and safe relative symlinks are supported; submodules, unresolved LFS pointers, special files and escaping symlinks fail explicitly.

`export`/`import` move immutable Git checkpoint bundles between controllers. `export_checkpoint_archive`/`capture_archive` preserve an already-selected file tree over provider transfers, including tracked files that match `.gitignore`.

## Sync cancellation and ownership

Once admitted, initialization, sync-back, handoff, and direct checkpoint transfers run in an owned Tokio worker. Dropping or timing out the awaiting caller does not stop that operation. The worker retains coordination, completes its transfer, removes scoped staging, and publishes the workflow receipt where that API has one. A waiter canceled before admission starts no work. Keep all asserted writers quiescent until the accepted operation completes, and keep the Tokio runtime alive.

Initialization, sync-back, and handoff can be reconciled through their saved workflow IDs. Direct `capture_workspace` and `restore_checkpoint` have no pollable workflow handle. If a UI needs to stop waiting, retain the application's spawned task and await it before resuming writers or shutting down; do not abort that task and assume cleanup completed. The service and its clones serialize these accepted operations. Separate service instances coordinate workflow IDs through the shared repository; direct transfers require application coordination.

This survives observer cancellation, not process death or runtime shutdown. Cleanup transport errors remain best effort. Reconcile target evidence before retrying an uncertain remote operation. Checkpoint Git subprocess output is collected before manifest-size validation, so archive bounds do not provide a global subprocess-memory bound.

## Checkpoint durability

Checkpoint capture/import acknowledge publication only after syncing the owned
artifact files, directories and final directory entry. Export also validates and
syncs existing artifacts before acknowledging readiness. Directory sync errors
are returned; a post-rename error can leave a visible checkpoint whose publication
is uncertain. Retry the same import or inspect/export that identity to validate
and sync it. Do not delete uncertain artifacts merely to permit a retry.

The storage filesystem must support file/directory sync and atomic rename.
Constructor setup syncs canonical directory ancestry through the filesystem root,
including when retrying previously interrupted setup. This is not proof that a
remote mount or disk controller honors persistence. Store both artifacts and
recovery authority independently of a host you need to survive. Full validation,
Git tree reads and artifact syncing add work proportional to checkpoint size and
entry count; this is a durability change, not an incremental sync optimization.

## Handoff

Ask the source workload to flush portable state and exit. Confirm its managed run is terminal. Open an empty destination, then call:

```rust,ignore
let receipt = sync.handoff(
    operation_id,
    &source_workspace,
    &source_run,
    &destination_workspace,
    continuation_command.into(),
    true, // all other source/destination writers are stopped
).await?;
```

The service captures files, restores the target, and launches the continuation under a deterministic run ID. Persisted phases make retries resume the same operation. Failures keep the source stopped. `Lost` source state prevents duplication.

This is portable file state plus an explicit continuation command. It does not migrate VM memory or automatically translate Codex, Claude or OpenCode conversation stores. The runnable [local workflow example](../examples/local_workflow.rs) demonstrates the shared sync path; the opt-in [Boat integration test](../tests/boat_live.rs) exercises Boat-to-Boat handoff with a deterministic worker.

The ignored Boat test creates two billable fixtures only when explicitly selected.
It records creation intent, a stable API idempotency key and the returned provider
ID in a durable ledger before native SDK bootstrap. The fixture is created through
the raw Boat API, then connected through the SDK attachment path. This keeps the
cleanup handle available if readiness, supervisor upload or initialization fails;
it qualifies attachment, files and native runs rather than the SDK-owned creation
path. It does not fix the production provider's creation/bootstrap persistence gap.

Keep the ledger beside `BOAT_SDK_REPORT` until cleanup is confirmed. A failed or
uncertain creation retains its original identity; do not start another fixture to
hide the uncertainty. These tests do not establish the server's idempotency-key
retention period, so an old uncertain creation requires provider reconciliation
rather than an assumption that replay remains safe forever. A nonblocking
per-ledger lifetime lock prevents the live test and cleanup-only process from
overwriting each other's ownership records. Repeated error classifications are
deduplicated so retries do not grow the ledger indefinitely. The cleanup-only ignored test
`cleanup_registered_boat_fixtures` loads `BOAT_FIXTURE_LEDGER` and retries cleanup
without provisioning, uploading artifacts or launching workloads. Credentials may
be supplied through the hidden PTY prompt; keep them out of source, report files
and command arguments. Confirm the deletion operation belongs to the recorded
target and reaches `completed`. A blocked or pending operation, an accepted stop,
or a missing resource lookup is not confirmation. Incomplete cleanup fails the
live test even if all functional checks passed. Review unresolved cleanup with
the account owner before running another billable fixture.

Select one ignored entrypoint explicitly, rather than running every ignored Boat
test together:

```sh
cargo test --locked --all-features --test boat_live native_rust_box_workflow -- --ignored --exact --nocapture
cargo test --locked --all-features --test boat_live cleanup_registered_boat_fixtures -- --ignored --exact --nocapture
```

## Explicit recovery and placement

`RecoveryService` adds a durable placement decision around the existing workspace,
checkpoint transfer, and native process APIs. Configure it with an `Arc<WorkspaceSdk>`,
an `Arc<SyncService>`, and an `Arc<dyn IRecoveryRepository>`. The file and memory
repositories implement this port. Keep both the authority repository and immutable
checkpoint artifacts outside projects and on storage that survives the host you
intend to recover from. A directory on the failed laptop is not an offsite backup.

1. Capture a complete checkpoint at a consistent boundary. Call `create` with its
   reference and priority-ordered `RecoveryCandidate` values, for example laptop,
   development machine, then Boat. Each provider must be registered separately.
   The candidate configuration must create a fresh target, not attach a live project.
2. Call `recover` with a stable `RecoveryRequest` ID, `expected_previous_epoch: 0`,
   caller-observed available providers, a continuation command, and a safety mode.
   The first available candidate in the stored priority order wins. Its epoch,
   target, checkpoint and deterministic workspace/run IDs are saved before opening
   a target. An open failure remains pinned: retry it rather than silently moving
   possibly accepted work elsewhere.
3. Keep that request ID and expected epoch when retrying. Progress is
   `Preparing → Restored → LaunchRequested → Started`. Once launch intent is
   durable, changed nonsecret commands conflict. The native salted claim checks
   transient credentials on launch retries; a completed `Started` retry simply
   returns its historical reference and does not authenticate new credentials.
   Retry never restores over files
   changed by an already accepted run. `Started` means the native claim was accepted,
   not that the workload completed successfully.
4. After the run is terminal and **all** writers are stopped, `publish(id, epoch,
   true)` captures a new complete checkpoint and conditionally advances the head.
   Failed capture or stale epoch never advances it. This quiescence assertion does
   not stop editors or unmanaged writers for you.
   Publication is a new capture on every call. After an ambiguous publication
   response, inspect the committed generation and checkpoint before retrying;
   another call can create another complete generation and retained artifact.
5. To move again, submit a new request against the current epoch. Every move gets a
   fresh isolated workspace, even when returning to the laptop. Old directories
   remain available for inspection or reviewed reconciliation. Their identities are
   not recycled. Updating availability on an existing request does not preempt it.

`RecoverySafety::ConfirmedStopped` queries the previous run and refuses running,
lost, or unreachable work. `ExternallyFenced` is an explicit application assertion:
the caller guarantees that the old process cannot perform unfenced external
effects. The SDK cannot verify that promise. Epoch checks protect canonical
checkpoint publication; they do not stop an old process or prevent it from sending
an API request. A network timeout alone is not evidence that it stopped. An
unfinished attempt cannot be replaced by a new epoch, even with this assertion;
resolve its pinned launch uncertainty first.

The repository uses a nonexpiring, fail-fast session lease across provider work,
plus short atomic revision checks for authority writes. Concurrent operations on
that session return a conflict; they do not steal a live controller's lease.
All controllers must share the same authority implementation and lock semantics.
Once polled, create/recover/publish continue in an owned Tokio task if their caller
is dropped or times out. The task keeps its session lease through effects and
transfer cleanup. Read session state and retry the same identity to reconcile;
dropping a caller is not a stop command. Providers must bound their own operations.
Runtime or process loss can still interrupt work and leave transfer staging or
unpublished artifacts; there is no aggregate garbage collector for crash orphans.
This is explicit placement, not an automatic health monitor or a distributed
expiring ownership service. File repository format 3 reads format 1/2 records;
older binaries cannot read format 3. Back up authority state before upgrading and
do not run old binaries against the upgraded repository.

Checkpoint transfer still uses bounded full archives, with time and memory
proportional to selected project data. There is no incremental transfer or
deduplication claim. Periodic capture, remote artifact replication, health policy,
native agent conversation conversion, and abandoned cloud resource cleanup remain
application responsibilities. Poll deletion receipts to completion when cleaning up
billable targets; an accepted delete request is not proof billing stopped.

## Deletion and extension

`destroy` is restricted to owned resources. Save its `DeleteOperation` and inspect asynchronous provider cleanup until completed. Boat may report blocked cleanup even after a delete request is accepted; a missing Boat lookup does not prove deletion finished. Local deletion receipts persist outside the deleted workspace. SSH target deletion is currently unsupported; stopping its managed runs is supported.

To add another cloud, implement `IProvider`, `IBackend` and the capability traits the target supports, returning each from its accessor; the capability flags follow from those accessors, and the ownership in the descriptor must be truthful. Never return `lifecycle()` or `deletion()` for an attached target. You may use native HTTP APIs, SSH or your own process transport. No common remote server is required. Register the adapter through the builder and run the conformance scenarios used by the supplied providers.

## File browser primitives

Use `Workspace::list_directory` for bounded immediate-child pages and
`read_versioned_file` for binary chunks. Carry the first revision token across
chunks and discard buffered content on Conflict. `observe_directory(path)` owns
a metadata baseline: call `poll().await` on your application's timer, apply reset
first, then reconcile upserts/removals. It owns no background task or OS watcher.
Poll visible directories only and back off on failure.

`publish_file` with `FilePrecondition::Missing` creates a complete file without
clobbering an existing entry. Never automatically replay Unknown. Native revision
replacement is Unsupported; delete/rename mutations are not introduced. Use
checkpoint review and quiescent apply for deliberate edits. Low-level `write_file`
remains a non-atomic transfer primitive.

Browser observations use descriptor-relative POSIX operations on Linux and macOS; exclusive publication
requires Linux anonymous-file support. Local Linux is qualified; macOS portable tests run in CI. Remote adapters
only carry the protocol and are not live-qualified by these tests. Directories
above 4096 children are Unsupported. See the [full contract and state map](state/files.md)
for metadata-token limitations, reconciliation, uncertain outcomes and remaining
collaborative editing requirements.

## Move a project to another machine

With `portability`, on Unix. A `Mover` takes a project's folder from one machine to another and back, with its branches, staged changes and unfinished merges. [Move the files of a piece of work](state/folder-move.md) says what travels, what stays, and what a failure leaves.

```rust,ignore
let mover = Mover::new(Arc::new(FileMoveRecords::new(state.join("moves"))?));
let here = Folder::open(project)?;
// `supervisor` is this version's `workspace-supervisor` on the other machine.
let there = RemoteFolder::connect(connection, supervisor, "/home/user/project").await?;

// Save `moving` and both folders before the first call.
let carried = mover.carry(&moving, &here, &there).await?;
for left in carried.left_behind.unwrap_or_default() { /* tell the person: .env stayed here */ }
```

- Start no program in a project without a permit from `Folder::work()`, and keep the permit until that program and all it started have ended. A move waits for it.
- Use a new key for every move, also for the way back. Repeat a key only to go on with the same move in the same direction.
- After an error either call `carry` again with the same key, or `give_up`. Until one of them succeeds both folders can be held. `MoveError` says after which errors which of the two helps. `give_up` takes `None` for a machine that cannot be reached any more, so the other one opens all the same.
- Ask programs to stop before `carry`. It refuses new ones, but it stops none.
- What a move replaced stays on the disk until `let_go`. Offer that to the person, with `kept`.
