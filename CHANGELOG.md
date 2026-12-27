# Changelog

## 0.2.0 — unreleased replacement API

- Replace the prototype with a Rust SDK using explicit context boundaries and injected `I…` interfaces.
- Add workspace/run identity, durable supervision, file transfer, checkpoint reconciliation, and stopped-source handoff.
- Add runtime preparation, credential resolution, and native agent authentication actions.
- Scope login attempts to their backend, coordinate preparations through shared store leases, and expose bounded observation/input/resize/cancellation controls with explicit delivery uncertainty.
- Require independent design and adversarial reviews plus local performance qualification at every acceptance gate; retain real PTY support as pending dependency integration.
- Group related domain concepts and document their identity, value, command, and snapshot roles in Rustdoc.
- Use a native Rust supervisor with typed requests/results and explicit target artifact deployment.
- Require caller-owned storage roots instead of assuming a remote home directory.
- Remove the prototype APIs, obsolete spikes, TypeScript package, and JSONL client CLI.
- Replace `IMachines` with one contract for getting a machine on any cloud. A caller saves a `MachineKey` before asking, and the key alone finds, stops or removes the machine afterwards. Adds listing, labels, sizes, snapshots, direct connections, a removal that stays removed (`IRetiredKeys`), and the shape of a move. `limits()` tells what a cloud cannot do before it is asked. `CloudMachines` keeps the rules for every cloud; adapters (`BoatCloud`, `Agent37Cloud`) implement the new `IMachineCloud`. `MachineRequest` and `CloudMachines` are made with a builder, and `MachineError` is non-exhaustive and says with `applied()` whether anything may have changed. In `domain::machines`, `Disposition` and `Made::restore` are gone and `Idempotency` has moved there from `ports`; `BoatMachines` keeps its own `Disposition`.
- Add `moving` (feature `portability`, Unix): take the files of a piece of work from one machine to another and back. `Mover` holds a `Folder` on both sides, copies only what is missing, compares, and saves which one goes on. It holds the project's folder and not the machine, so it needs nothing from a cloud. `workspace-supervisor --serve-folder PATH` serves one folder to a `RemoteFolder` over any connection.
- Let secrets travel with a moved folder where the application says so: `Mover::secrets(Secrets::Travel)`. They stay by default. `IFolder::leave` takes the choice, `Checkpoint` says it, and both machines need a supervisor of this version.
- Add `moving::ignored_secrets`: the secrets of a project that git ignores, for an application that makes a worktree or a copy itself and wants them in it too. Of what git ignores, it names the files that `Secrets::Travel` carries.
- Add `MachineEvent::DeletionRequested` and `DeletionAnswered`, which `BoatCloud` records around a deletion. `BoatMachines` and `Agent37Machines` otherwise keep their API; `BoatMachines::prepare` now answers `Missing` for a named image only when Boat says it has none, and `Provider` when it could not be asked. `Agent37Machines::ready` answers `MissingDigest` for an instance that names no digest, `Provider` for a template or digest that makes no sense and `Failed` for one that failed, whatever image it names. It called all of these a changed image.
- Add three clouds for a team's machines, each an `IMachineCloud`: `BoatCloud::for_team` with a `BoatTeam` for an organization's VMs, `FlyCloud` (feature `fly`) and `Ec2Cloud` (feature `ec2`). They ask the new `IAccessKey` or `IAwsCredentials` for their credentials each time they go to the cloud, so a replaced one is used at once. `BoatCloud::new` and what it makes are unchanged. See `docs/machine-clouds.md`.
- Add `MachineFailure::Unauthorized`, for a call that Boat refused because of the account's credential, a stop, a deletion and a rollback included, and `MachineFailure::Funds`, for one that the account's plan, limits or balance do not allow. Both were `Provider` before; a creation request refused so is still `ProvisioningUncertain`. An exhaustive `match` needs both.
- `IConnection::run` without an input goes through the connection that is already open, instead of signing in once more for each command, up to four at a time. A command still ends when its caller or the connection goes, and one that shares the connection is `Lost` with it. Streams, runs with an input and commands the open connection has no room for have a connection each, as before.
- `Agent37Config` refuses an address with a user, a query or a fragment.
- `testing::IContractCloud::unknown_template` answers an `Option`: Fly cannot tell whether an image exists before it makes a machine.
- Boat VMs made before `CloudMachines` carry no key label, so it does not find them: finish them with `BoatMachines`. `remove` answers `Removal::Unkeyed` when a saved id names one.
- Add `testing::StandInCloud` and the `machines_contract!` tests every cloud adapter passes.
- Add `BoatMachines::publish`: serve one port of a VM at Boat's own public `https://<subdomain>-<port>.on.boat.dev` address, for a service that authenticates every request itself. Only a plain public `https://` origin is taken; a protected answer carrying `_token` is refused.
- Sync the vendored Box client to upstream `main` at `69ca3c9`, remove the local file-write patch, and use its command/text-file helpers and typed create/hosting requests.

This is a breaking pre-publication API. The Box dependency is vendored; registry publication remains disabled.
