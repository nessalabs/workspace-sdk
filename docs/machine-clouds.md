# Clouds for machines

`IMachines` works the same on every cloud ([guide](sdk-guide.md#machines-on-any-cloud)). This page says how each cloud is set up, what it cannot do, and what has only been tried against a stand-in.

| | Boat, a person's | Boat, an organization's | Agent37 | Fly | EC2 |
| --- | --- | --- | --- | --- | --- |
| Adapter | `BoatCloud::new` | `BoatCloud::for_team` | `Agent37Cloud` | `FlyCloud` | `Ec2Cloud` |
| Feature | `boat` | `boat` | `agent37` | `fly` | `ec2` |
| A template is | a saved image or snapshot | the name of a saved snapshot | `<name>@<revision>` | an image with its `@sha256:` digest | the tag of one of the account's images |
| The proof names | the environment and its version | the snapshot | the template and its digest | the image and its digest | the id of the image |
| The cloud stops it itself | after a time limit | after a time limit | when unused | never | never |
| Sizes per request | no | yes | yes | yes | yes |
| Secret variables | no | with `with_secret_file` | no | no | no |
| Direct connection | yes | yes | with an identity | no | no |
| Two attempts at once make one | for a day | for a day | not promised | by the machine's name | within one zone |

None of them enforces a network rule, takes a snapshot or holds a machine for a move through `IMachines` yet. Boat, Fly and EC2 can each do more about networks than that says; what they can do is not the same rule everywhere, so it is not offered as one.

## What a variable is safe for

On Fly and EC2 every variable can be read by whoever may read the account, and `limits().secrets` is false. An address that carries its own signature is a secret too: give it a short life if a machine there needs one. Boat keeps an organization's secrets out of what it shows, in a file in the VM. Boat shares a new VM of an organization with every member unless the organization's settings say otherwise, and whoever it is shared with may open a shell in it and read the file until the snapshot's own program has protected it.

## An organization on Boat

```rust,ignore
let team = BoatTeam::new(key, events).with_secret_file("/home/user/.boot/env");
let cloud = BoatCloud::for_team(team)?;
```

`key` is an `IAccessKey`: an API key of the organization, or one of a person together with `with_org`. Boat lets only the creator of a VM delete it, so prefer the organization's own key, and never replace one person's key with another's. A VM is asked for with no environment and none of the organization's logins, only what the request names. The snapshot holds a program that reads the secret file at its first start, protects it, and passes the values on. A snapshot's name is all that ties a VM to its contents, so give new contents a new name.

Boat may drop the disk of a VM that was stopped for long, and then refuses to wake it (`snapshot_data_expired`). `ready` answers `Provider` each time, so remove a VM that never gets ready and make a new one.

## Fly

```rust,ignore
let cloud = FlyCloud::new(FlyConfig::new("team-machines", key)?.with_region("iad")?)?;
```

Use an app that holds nothing else: `list` shows every machine in it. The app's own secrets are withheld from the machines. The root disk is kept through a stop, but Fly calls that no safe place: it is not backed up, and Fly [may wipe it](https://community.fly.io/t/your-rootfs-reboot-resistant-try-persist-rootfs/26146) for maintenance or recovery. Keep nothing there that is not also somewhere else. Fly does not say before a machine is made whether an image exists, so `prepare` checks only the image's form and the app.

While Fly cannot reach the host of a machine, it leaves out what the machine was made with, and may not say the labels either. The machine is then still found by its key, because its name is made from the key. Asked for by its saved id, or listed with the others, it is answered as `Provider`, because the machine could be any key's.

## EC2

```rust,ignore
let config = Ec2Config::new("eu-west-1", "lt-0123456789abcdef0", credentials)?;
let cloud = Ec2Cloud::new(config.with_subnets(subnets)?)?;
```

The launch template says what a request does not: security groups, the instance role, and whether programs in the instance may reach the metadata service, which answers with the variables. Images are the account's own, tagged `workspace_sdk_image` with the template a request names, and need a program that reads the user data (`export NAME='value'` lines, at most 16 KiB) at the first start. The image's volumes, the root and any other, are encrypted and deleted with the instance. A volume that the launch template adds is not covered: it would stay and cost money, so let the template name none.

For a while EC2 may not know an instance it just made. The adapter waits until a new one can be found, asks three times before it believes that one is gone, and never takes a deletion EC2 refused as done. A search by key is asked once: if `create` was cut off a moment ago, `remove` with the key alone can answer `NotFound` too early, so look with `list` a little later, as after every creation without an answer.

EC2 remembers a client token only within one availability zone. A `create` that is repeated after the subnets or the default version of the launch template changed can therefore make a second instance, which `remove` finds by its key and deletes too. Name one version with `with_launch_template_version`, and change it or take a subnet away when no `create` waits to be repeated.

`credentials` is an `IAwsCredentials`. The SDK does not look for any itself, on disk, in the environment or in an instance role. They need `ec2:DescribeInstances`, `DescribeImages`, `RunInstances`, `CreateTags`, `StartInstances`, `StopInstances` and `TerminateInstances`, and `iam:PassRole` when the launch template names a role. When the account encrypts volumes with a KMS key of its own, they also need `kms:CreateGrant`, `kms:Decrypt`, `kms:DescribeKey`, `kms:GenerateDataKeyWithoutPlaintext` and `kms:ReEncrypt*` on it. `list` shows every instance of the region.

EC2 can accept a creation and end it a moment later, for example when the account's volume limit is reached or the credentials may not use the key that encrypts the volumes. `create` answers `Funds` or `Provider` then, and the reason stays in the EC2 console for about an hour. This uses up the machine key: an instance that ended so, or that someone deleted outside the SDK, leaves its key without a machine for good: EC2 makes no other for the same client token. `create` answers `ProvisioningUncertain` then; remove the key and use a new one.

## Not yet tried on a real account

Each adapter runs `machines_contract!` and its own tests against a stand-in that answers as the service's documentation says. That costs nothing and proves nothing about what the documentation leaves out. A first run on a real account should check:

- **Boat:** that it never answers with a redirect, which its client would follow with the request's body; that a VM asked for with no environment gets no logins; which file permissions the secret file gets; whether `ttlSeconds` and `wipePendingUntilRestart` are reported as the adapter expects for an organization, running and archived; whether a VM in `error` can be stopped; what `setupStatus` says when a file could not be written; that the documented sizes and plans are the ones sold.
- **Fly:** how a name that is taken and an image that does not exist are refused, and whether a refusal can come after the name was already used; that `config.image` comes back exactly as it was sent; that the root disk outlives a stop at every size; whether a long list has pages; what it says of a machine whose host it cannot reach; what stopping a machine that still starts does; whether a machine can stay in `created`, which `ready` waits out and never starts.
- **EC2:** how long a new instance takes to be found, and whether it can go missing again; how long a client token is remembered after its instance is gone; what stopping a `pending` instance does; that the permissions above are enough.
