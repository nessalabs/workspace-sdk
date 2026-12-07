# Boat client: create name, labels, files and network; labels on read; list by label; command user

## Scope

`vendor/sandbox-client` re-vendored from nessalabs/boat-client-rs#8 and #9
(branch `claude/project-thread-q77dej`, commit `db0140b`), byte-identical
`src/` (provenance: `docs/research/boat-client-rs.md`):

- `CreateSandboxRequest` gains `name`, `labels`, `files` (`SandboxFile`, its
  content redacted in `Debug`) and `network` (`NetworkPolicyRequest`).
- `Sandbox.labels`: empty when the field is absent or null.
- `UpdateSandboxRequest.labels`: absent leaves labels alone, null or `{}`
  clears them, a map replaces them all.
- `SandboxesQuery` gains `name`, `name_prefix` and one `label` filter
  (`key=value`, percent-encoded as one parameter).
- `CommandRequest.user` and `with_user`.

The nessa-agent Boat sandbox provider (team sandboxes on Boat) uses them.

## Commands and results

- `cargo test` and `cargo clippy --all-targets -D warnings` in
  boat-client-rs pass (`api_contracts` 23/23).
- `scripts/quality-gate.sh` here: everything passes except two suites this
  change does not touch, which fail in this cloud container: the openssh
  tests (no `ssh-keygen` installed) and
  `runtime_pty_adversarial::terminal_path_search_skips_a_non_executable_shadow_before_a_valid_program`
  (the container runs as root). CI is the judge for both.

## Reviewers

An independent code-quality reviewer (Q) and a separate adversarial reviewer
(A), subagents, read only.

| # | Sev | Finding | Disposition |
| --- | --- | --- | --- |
| Q1, A1 | P2 | `Sandbox.labels` failed to decode `"labels": null`, failing a whole list | Fixed: absent and null both read as empty; tested |
| A1 | P2 | A label update replaces every label, so a read without labels followed by a write would drop the key label | Caller's rule: the provider only retires sandboxes it found by their key label, so the labels it writes back always hold it. Boat has no merge or If-Match yet |
| Q2 | P2 | The test checked the fixture, not that a sandbox without labels parses | Fixed: it parses one without labels and one with null labels |
| Q3 | P3 | One test covered update labels and command user | Fixed: split; the null round trip is tested both ways |
| A2 | P3 | `Error::Api.message` may echo request text | Caller's rule: the provider's errors carry status, code and request id only |
| A3 | P3 | A `label` value may contain `=` | Confirmed one parameter on the wire (`api_contracts`); the server splits on the first `=`; owed on the live run |
| A4, Q4 | P3 | `NetworkPolicyRequest::default()` sends `{}`; mode/inbound/encoding are free strings | Kept: matches `type_` and `state`; the provider sends no network policy yet |
| Q5 | P3 | `name_prefix` had no doc | Fixed |
| Q6 | P3 | `CreateSandboxRequest` Debug leaves out four non-secret fields | Was there before; left |

## Re-review after the fixes

Two new independent subagents, read only, reviewed the fix commit
(boat-client-rs 557ff6c..db0140b) against the final scope. The quality
reviewer ran `cargo test` and `cargo clippy --all-targets -- -D warnings`;
both pass. Neither found a P1 or P2.

| # | Sev | Finding | Disposition |
| --- | --- | --- | --- |
| A1 | P3 | Null labels now read as none; a caller that merged read labels into a replacing update could drop the key label if a server answered null for a labelled sandbox | Caller's rule, as A1 above: the provider finds sandboxes by the `nessa_key` label filter and checks the labels on the client, so a sandbox read without them is never retired from that read |
| A2 | P3 | One sandbox with a non-string label value fails a whole list | As before this change; owed on the live run |
| A3 | P3 | `update`'s doc names name, subdomain and lifetime, not labels | Left for the next client change |
| Q1–Q5 | P3 | Test placement and naming (the null parse sits in a list test, the round trip is two steps, no test that empty labels serialize absent, an async test without await, no line on `deserialize_null_default`) | Left for the next client change; behaviour verified |
| Q6 | P3 | The `SandboxesQuery` doc says the API takes one label per request | From Boat's documentation (docs.boat.dev, list sandboxes); owed on the live run |

Remaining limitations: the label filter's handling of `=` in a value and a
list with a non-string label are checked only against the documented API and
the fake, not a real account.
