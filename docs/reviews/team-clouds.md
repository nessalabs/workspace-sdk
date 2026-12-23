# A team's machines on Boat, Fly and EC2: quality and adversarial review

## Scope

The change against `main` at `8b2345e`: `BoatTeam` beside a person's Boat account, `FlyCloud` and `Ec2Cloud`, the ports `IAccessKey` and `IAwsCredentials`, the shared `waking` and `bounded_http`, the stand-ins and new cases in `src/testing`, [what each cloud can do](../machine-clouds.md), and the state page [machine-wake](../state/machine-wake.md) with its model.

An independent code-quality reviewer (Q) and a separate adversarial reviewer (A) read each version. They were new subagents every time, read only, and never saw each other's findings. Codex was not available for this change.

## Rounds

| Round | Version | P1 | P2 | What was behind the findings |
| --- | --- | --- | --- | --- |
| 1 | `8370ebd` | 2 | 10 | Each adapter had its own wake, checks and limits |
| 2 | `2ccc39d` | 1 | 6 | What a cloud leaves out was read as a fact |
| 3 | `4ba06fb` | 0 | 5, one found twice | The same, decided again in each adapter |
| 4 | `6a2d497` | 0 | 2, one found twice | Two calls were left out of the change after round 3 |
| 5 | `5382813` | 0 | 1, from A; Q passed it | Two readers of one cloud's refusals |
| 5, confirmed | `2842d97` | 0 | 1, a sentence in the documentation of `IMachines` | |

After round 3 the shared cause was changed instead of its cases: `Seen::labelled` alone turns labels into a key, `waking::usable` alone judges whether a machine can become ready, and a filter on a cloud's side never decides that a machine is gone. After round 5 each cloud has one reader of what a refusal says against the account. The commits after `2842d97` change comments and documents only.

## Findings that changed the design

| Finding | Disposition |
| --- | --- |
| A Fly machine whose host cannot be reached was answered as gone, while it billed | Fixed: a machine without readable labels is known by its name, and an error by its id |
| An EC2 launch that EC2 gave up was reported as made | Fixed: a creation waits until EC2 shows the instance by its key and its id, and tells why it ended |
| EC2 says for some seconds that it does not know a new instance | Fixed: it has to say so three times, apart |
| A wake was asked of a machine that had not stopped yet, or its loss was not put back | Fixed: one loop for the three clouds, with a model (WAKE-001 to WAKE-004) |
| A replaced credential was used only by the next adapter | Fixed: it is asked for each time an adapter goes to its cloud, also during a wait |
| Boat shows a new VM, and the file with its secret variables, to every member of the organization | Kept: it is Boat's default and its client has no field for it. Said in the documentation |
| A refused credential was "ask again" on some calls, and a full plan was a refused credential on others | Fixed: the shared contract asks every cloud for the first, and each cloud has a test for a refused wake |
| The gate never built a feature alone | Fixed in `scripts/quality-gate.sh` |

## Checks

- `scripts/quality-gate.sh`, command by command, on `5382813`; on `2842d97` again every lint, the documentation, and the tests of every feature set that holds a cloud. Everything passes except one test, `terminal_path_search_skips_a_non_executable_shadow_before_a_valid_program`. It fails only for root, who may execute what the test made non-executable; it passes as an ordinary user. This change does not touch it.
- `check.mjs --models`: every rule holds on all six models, `machine-wake` with 482 states. `probe-models.mjs`: all 30 controls are caught, 6 of them for the wake.
- The reviewers removed rules in a copy. What survived got a test, except what is named under Limits.

## Limits

- Nothing was run against a real cloud: that costs money and waits for the owner. What a first run should check is listed in [machine-clouds](../machine-clouds.md#not-yet-tried-on-a-real-account).
- None of the three offers snapshots, moves or network rules.
- These have no test of their own: a 408 from EC2 to a creation, its code `SignatureDoesNotMatch`, the choice between two images of one date, and that a loopback address is reached without a proxy.
- Boat's vendored client follows redirects, with the request's body. The other clients do not.
- `BoatTeam` reports a bad option in `for_team`, not where it is given.
