# Architecture

Workspace SDK is a Rust library with an explicit native Rust supervisor executable. Applications own cloud accounts, target paths, credential stores, UI, and agent logic. The SDK coordinates work through injected interfaces.

## Features

The default build (`boat`) holds providers, workspace create and attach,
runs, terminals, file reads and writes, ports, private state, runtime
preparation and `Machines`. Optional features add the rest:

| Feature | Default | Adds |
| --- | --- | --- |
| `boat` | yes | The Boat provider (`BoatProvider`) and the reexported `boat_client`. |
| `portability` | no | Workspace portability: checkpoints (`checkpoint` engine), `SyncService` sync and handoff, `RecoveryService`, Git worktree helpers (`git`), `DirectoryObserver` and the `FileBrowsing` (`list_directory`, `read_versioned_file`, `publish_file`) and `TreeTransfers` (`export_tree`, `import_tree`, `remove_transfer`) backend capabilities with their supervisor operations; and on Unix `moving`, which takes a project's folder to another machine and back. |
| `container` | no | The Docker/Podman-compatible `ContainerProvider`. |
| `space` | no | The SPACE attachment provider (`SpaceProvider`). |
| `agent37` | no | Agent37 Cloud (`Agent37Machines`, `Agent37Cloud`, `Agent37Provider`). |
| `fly` | no | Fly Machines (`FlyCloud`). |
| `ec2` | no | Amazon EC2 instances (`Ec2Cloud`). |
| `testing` | no | For tests only: `MemoryStateRepository`, and `testing` with `StandInCloud`, `MemoryRetiredKeys` and the `machines_contract!` tests. |

Two things do not depend on features. The state file: the synchronization
records and the checkpoint values they refer to (`src/domain/synchronization/`,
`src/checkpoint/domain/`) are compiled in every build, so any build reads and
rewrites a file with workflow records unchanged; only the services, engine and
workflow repository ports are gated. The supervisor protocol: a supervisor
answers an operation name it was not built with as `Unsupported`
(`SupervisorRequest::decode`), so a client built with `portability` talking to
a supervisor built without it gets a clear refusal. CI builds the shipped
supervisor with `portability`.

## Boundaries and dependency direction

| Layer / context | Source | Responsibility |
| --- | --- | --- |
| Workspace domain | `src/domain/workspace/` | Identity, descriptors, resources, paths, file/port commands, and deletion observations. |
| Execution domain | `src/domain/execution/` | Run identity, commands, transient input, state, and output values. |
| Machines domain | `src/domain/machines.rs`, `src/domain/machines/` | A caller's machines on any cloud: keys, requests, limits, proofs and states. |
| Synchronization domain | `src/domain/synchronization/` | Typed session and handoff progress records. |
| Application | `src/application/` | Open/reconnect, managed-run handles, sync, and handoff use cases. |
| Core interfaces | `src/ports/` | `IProvider`, `IBackend` with its capability traits (`ManagedRuns`, `Terminals`, `PrivateState`, `Ports`, `Lifecycle`, `Deletion`, `Connections`, `FileBrowsing`, `TreeTransfers`), and persistence/lease contracts. |
| Checkpoint context | `src/checkpoint/{domain,ports,infrastructure}/` | Immutable file artifacts, reconciliation, apply recovery, and native tree transport. |
| Moving context (`portability`, Unix) | `src/moving/{domain,application,ports,infrastructure}/` | Taking a person's project folder to another machine and back: the hold, the checkpoint, the transfer and the decision. |
| Runtime preparation context | `src/runtime/` | Typed requirements, recipes, auth progress, services, and injected host/credential/store interfaces. |
| Provider infrastructure | `src/providers/` | Native HTTP, SSH, local process, and container-engine adapters. |
| Machine rules | `src/providers/cloud_machines.rs`, `src/providers/creation.rs` | `CloudMachines`: the one implementation of `IMachines`, over any cloud's `IMachineCloud`. |
| Target supervisor | `src/supervisor/`, `src/bin/workspace-supervisor.rs` | Native process/file operations behind a typed versioned protocol. |
| Persistence infrastructure | `src/infrastructure/` | Atomic file and in-memory implementations of repository interfaces. |

The [domain model guide](domain-model.md) explains which objects carry identity, which are values, and which are observations. Related concepts share a file within a context; `RunId`, `RunRef`, and `RunState` belong together rather than becoming unrelated files in a flat folder.

Application services depend on interfaces and domain values. Concrete providers implement the interfaces. `IBackend` holds only what every backend does; each optional operation group is a capability trait it hands out through an accessor returning `Option`, and the `Capabilities` flags are derived from those accessors, so a flag cannot disagree with what the backend does. A plain `Workspace` keeps its backend private, so only `OwnedWorkspace` reaches `Lifecycle` and `Deletion`, and providers never offer them for an attached target. Provider-specific options and reconnect locators are encoded from named structs only at the adapter registry boundary. Known supervisor operations and workflow records remain typed structs/enums throughout the implementation; JSON is their transport or persistence encoding.

`IMachines` is separate from workspaces. An application asks it for a machine and may then attach a workspace to it, or connect to it directly. Two ports keep the rules in one place: a cloud adapter implements `IMachineCloud`, which reports and changes one machine by its id, and `CloudMachines` turns any of them into `IMachines`, which works by the caller's key. An adapter therefore cannot get a key rule wrong, and `limits()` is the one place that says what a cloud can do. For an organization's Boat, Fly and EC2, an application that rotates its credentials implements `IAccessKey` or `IAwsCredentials`, which the adapters ask each time they go to the cloud. [Clouds for machines](machine-clouds.md) says how each one is set up and what it cannot do.

```mermaid
flowchart LR
    App[Application: when, budget, network rules] --> Port[IMachines]
    Port --> Rules[CloudMachines: key rules]
    Rules --> Retired[IRetiredKeys: the application's store]
    Rules --> Cloud[IMachineCloud]
    Cloud --> Boat[BoatCloud: a person's or an organization's]
    Cloud --> Agent37[Agent37Cloud]
    Cloud --> Fly[FlyCloud]
    Cloud --> EC2[Ec2Cloud]
    Cloud --> StandIn[StandInCloud, tests only]
```

## Why there is a supervisor

A client connection cannot own a remote process’s entire lifetime. Managed work needs a target-side component to retain run identity, capture bounded output, record completion, enforce deadlines, and stop the process group after the caller disconnects.

`workspace-supervisor` is that component, implemented in Rust. It receives a typed request, validates the workspace ownership/location context, and returns a typed result. A managed run has a detached supervising process and durable receipts. Workload output is read through cursor operations rather than mixed into protocol responses.

`workspace-supervisor --serve-folder PATH` is a second, separate mode: it answers the requests of one `RemoteFolder` about one folder over standard input and output, and ends with them. It uses none of the managed-run protocol. See [Move the files of a piece of work](state/folder-move.md).

The supervisor does not contain an agent loop or model-provider login implementation. Runtime recipes launch native tools; those tools own their supported authentication flows. The private control root is separate from the synchronized project tree.

There is no embedded Python script assembly. `SupervisorDeployment` explicitly selects an installed executable or a caller-supplied artifact tagged for the target platform. An uploaded artifact must match the target OS/architecture. Applications must also select a build compatible with the target’s C runtime. Building a library on macOS does not automatically produce a Linux supervisor.

## Configuration and state

Project roots and private application state locations come from configuration. Boat and SSH adapters do not assume a user name or home directory. Container roots are configured for the selected image. Child names used for run records and scoped transfers are internal format conventions beneath those caller-selected roots.

`WorkspaceRef` is a non-secret reconnect value. `RunRef` adds a run identity in that workspace. `SecretEnvironment` and `SecretInput` are transient execution values; their contents are not written to normal command receipts or debug output. The wire transport must still carry those bytes to the target securely. Programs can print their own credentials, so workload output is not automatically sanitized.

The file repository uses typed workflow records and atomic replacement under locks. A workflow lease stays held through publication and receipt updates, including blocking work that outlives cancellation of an async caller. Known older workflow records are decoded through explicit typed migration; corrupt state is rejected rather than reset.

## File synchronization

Checkpoint storage owns selected-file filtering, immutable bundles, merge reviews, and recovery snapshots. The workspace transport moves a validated archive in bounded chunks. Native target import supports an empty destination or a matching interrupted retry; it never silently repairs a destination edited by another writer.

Return sync compares a shared baseline, local changes, and the remote snapshot. It stages a review without changing the local project. Publication requires conflict acknowledgement, the expected local fingerprint, and an explicit quiescent-writer assertion. The assertion is an application contract, not a lock on arbitrary editors.

Handoff requires a confirmed-stopped source run, captures selected files, restores an empty target, and starts an explicit continuation under a stable run identity. Recorded phases make retry behavior inspectable. `Lost` is not a safe-to-duplicate terminal state. VM memory and automatic conversation-format conversion are outside this contract.

Explicit recovery reuses those checkpoint transfers and native run claims.
`RecoverySession` is one canonical record: immutable candidate configuration,
revision, committed checkpoint generation and the pinned current attempt.
`IRecoveryRepository` shares the existing repository and workflow identity
namespace. Its CAS validates transitions under the existing short storage lock;
ordinary workflow saves cannot overwrite recovery records. A separate nonexpiring
per-session lease serializes provider effects, including restore and launch.
Neither mechanism is an expiring distributed ownership lease.

```mermaid
flowchart LR
  A[Complete seed checkpoint] --> B[CAS: pin epoch and target]
  B --> C[Open fresh workspace]
  C --> D[Restore pinned checkpoint]
  D --> E[CAS: launch intent]
  E --> F[Native stable run claim]
  F --> G[CAS: Started reference]
  G --> H[Terminal and all writers stopped]
  H --> I[Capture complete checkpoint]
  I --> J[CAS: publish current epoch head]
  J --> B
```

Retry follows recorded progress without redoing restore after launch intent.
Replacing an accepted run requires a confirmed stop or the caller's explicit
external-effect fencing assertion. Stale epoch publications conflict. Fresh
workspaces preserve old trees rather than overwriting a laptop's changed files.
This protects canonical state and retry identity; it does not fence arbitrary
external actions or provide offsite storage, health detection, or automatic
agent-specific conversation migration.

## Boat client integration

The vendored Boat client tracks upstream `main` at `4d68256bb0b6a889633abc567fb09214681874db`, without source patches. The adapter delegates HTTP transport, retries, response limits, diagnostic redaction, readiness polling, command defaults, and text-file encoding to that client. Workspace creation uses its typed `CreateOptions` with the existing stable idempotency key. Hosting explicitly requests `public: false` and verifies the returned protection status.

Boat's [SSH access](https://docs.ascii.dev/box/ssh-access) supports piped stdin. Its documented [HTTP command request](https://docs.boat.dev/api/v1) and this client revision expose command text, working directory, timeout, and detached mode, but no separate stdin field. This HTTP adapter therefore retains ownership-checked private request files. Client-side debug redaction does not establish server-side logging guarantees.

The client's handoff journal records callback progress; callers still implement capture, copy, verification, and continuation. Workspace SDK retains its provider-independent workflow because it also owns filtered checkpoints, merge/apply recovery, source-run quiescence, and destination run identity. Boat prompt/event streams describe Boat agent activity, while this SDK supervises arbitrary workload processes. Substituting those APIs would change the execution contract.

## Current delivery

The active product is the Rust library plus Rust supervisor. The TypeScript package, its JSONL client CLI, and obsolete spike harnesses have been removed. Historical evidence is retained with its original scope; it is not proof of the rewritten supervisor. Registry publication and additional language bindings remain separate later work.

