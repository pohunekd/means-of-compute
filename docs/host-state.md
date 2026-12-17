# Host state plugin

The host probe from `crates/moc-host-state` ships to fleet hosts as a Rust `moc-host-state` binary (0.7.0) bundled as a plugin package.
A Pohunek daemon from 0.38.1 on runs the plugin as a package command
(`package-commands-v1`) on each host and carries its `HostCapacity` output back
to the coordinator, where the collector validates it before placement sees it.
The same binary answers `host-load`, which reports current host load for the
host watcher.

## Collector

`src/hoststate/collector.ts` asks every host in `port.hosts()` for the plugin
output in parallel through `HostStatePort` and turns each reply into one
`HostObservation`: `reported` with the validated `HostCapacity`, or
`unavailable` with a cause. A failure never yields an idle host.

## Host load

`moc-host-state host-load` prints exactly one `host-load-v1` JSON line and
exits 0. It takes no arguments; the `host-state` arguments (`--facts`,
`--scenario`) are rejected with exit 2. Unlike `HostCapacity`, the line is not
validated by the collector: it reports facts the watcher decides with.

```json
{
  "schemaVersion": "host-load-v1",
  "timestamp": "2026-12-17T09:07:55.887Z",
  "swapUsedPercent": 57.6,
  "psiSomeAvg300": { "memory": 0, "io": 89.94, "cpu": 0 },
  "disks": { "pohunekDataFreePercent": 83.06, "homeFreePercent": 21.13 },
  "sessions": { "user": 4, "pohunek": 20 },
  "heavyRuns": [{ "unit": "pohunek-heavy-1-4242.scope", "ageSeconds": 12 }]
}
```

| Fact                           | Source                                                                                                                                                                                                |
| ------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `timestamp`                    | UTC clock, same format as `host-state`                                                                                                                                                                |
| `swapUsedPercent`              | `/proc/meminfo` `SwapTotal` and `SwapFree`; `null` without swap, where the percentage is undefined                                                                                                    |
| `psiSomeAvg300.memory`         | `/proc/pressure/memory` `some avg300`                                                                                                                                                                 |
| `psiSomeAvg300.io`             | `/proc/pressure/io` `some avg300`                                                                                                                                                                     |
| `psiSomeAvg300.cpu`            | `/proc/pressure/cpu` `some avg300`                                                                                                                                                                    |
| `disks.pohunekDataFreePercent` | `statfs` of the Pohunek data directory (`<home>/.local/share/pohunek`), or of the running package when a host keeps its data elsewhere; `f_bavail` of `f_blocks`                                      |
| `disks.homeFreePercent`        | `statfs` of the exec user's home directory, which is read from the password database                                                                                                                  |
| `sessions.user`                | rows of `loginctl list-sessions --no-legend`                                                                                                                                                          |
| `sessions.pohunek`             | active `pohunek-*-worker-*.service` units of the user manager                                                                                                                                         |
| `heavyRuns[].unit`             | active user scopes of a heavy run: `pohunek-heavy-<slot>-<pid>.scope`, the name agent-managers `heavy-run` gives them, and `run-<suffix>.scope`, which systemd names a scope started without `--unit` |
| `heavyRuns[].ageSeconds`       | `CLOCK_MONOTONIC` minus the `ActiveEnterTimestampMonotonic` of the unit                                                                                                                               |

Every fact is best effort and never fatal. A fact that cannot be read is `null`
(or an empty `heavyRuns` array) and the command still exits 0 with one line;
the percentages are `null` rather than `0` when they are unknown, so a watcher
never reads a missing fact as an idle host. The data directory is named by the
XDG default, because the environment cannot answer it: the sandbox has its own
`XDG_DATA_HOME`. A host whose data and home directories share a filesystem
reports the same percentage twice, which is the truth for that host.

`host-load` runs as the same package command as `host-state`, whose sandbox has
its own `HOME`, `XDG_RUNTIME_DIR` and `TMPDIR`. The facts therefore come from the
host and never from that environment: the home directory from the password
database (`getpwuid_r`) and the user manager over `/run/user/<uid>`, which the
`systemctl --user` and `loginctl` children receive explicitly. Both user-manager
facts are `null` when the host has no user manager socket.

## Package contents

`plugin:build` assembles one per-target directory:

```text
moc-host-state-<version>-<target>/
  runtime.toml                package manifest: one [commands.*] table per command (host-state, host-load)
  bin/moc-host-state          Rust binary (crates/moc-host-state)
  config/plugin.json          fleet-wide host file path
  config/probe.json           fleet-wide probe policy and macOS tool paths
  config/scenarios/*.json     scenario inputs (tests and diagnosis only)
  build.json                  { packageId, version, command, gitCommit, sourceDigest, rustcVersion, cargoTarget, binarySha256 }
```

`config/hosts.json` is never copied into the package: a digest-pinned package
is identical on every host and cannot carry a per-host fact, and a fleet-wide
hostname map would put private hostnames into a distributed artifact.

## Building and checking the digest

```sh
bun run plugin:digest
bun run plugin:build --out <dir> --target <triple>
```

`--out` and `--target` are required. `--out` must be absent or an empty
directory; the script never overwrites. `--target` is `x86_64-unknown-linux-musl`
or `aarch64-apple-darwin` and must match the build host OS (`linux` or `darwin`);
otherwise the build exits 2 before running cargo.
`plugin:build` refuses to build when `plugin:digest` does not match, so a stale
digest cannot be built.

The source digest pins the source inputs of the Rust crate: `Cargo.toml`,
`Cargo.lock`, `crates/moc-host-state/Cargo.toml`, every file under
`crates/moc-host-state/src/` (recursive), `config/plugin.json`, `config/probe.json`
and every `config/scenarios/*.json` file. The toolchain is recorded separately as
`rustcVersion` and `cargoTarget` in `build.json`.
`plugin:digest` prints the digest and exits 0 only when it equals
`package.sourceDigest` in `config/host-state.json`. It exits 2 with
`plugin:digest: <file>: include_str!/include_bytes! is not allowed` when a crate
source file matches `/\binclude_(str|bytes)\b/`, and as a fast early check with
`plugin:digest: <file>: include!/#[path] is not allowed` when a crate source file
matches `/\binclude\b/`, `/\bcfg_attr\b/` or `/#\s*!?\s*\[\s*path\b/` (text regexes cannot cover every Rust
token spelling, so the authoritative guard is the compiler's dep-info in
`plugin:build`). It also exits 2 with `plugin:digest: <file>: <key> is not allowed`
when `crates/moc-host-state/Cargo.toml` or `Cargo.toml` parsed with `Bun.TOML.parse`
has `package.build` not `false`, `lib.path` or `bin[].path` not under `src/` or containing a `..` segment, any
`dependencies`/`dev-dependencies`/`build-dependencies` (including `target.*` and
`workspace.dependencies` in the root manifest) entry with a `path` key, or the root
manifest has `patch` or `replace`, and exits 2 with `plugin:digest: <file>: cannot parse manifest` when `Bun.TOML.parse` fails. It also exits 2 with
`plugin:digest: <path> is not allowed (it changes the build outside the digest inputs)`
when any of `crates/moc-host-state/build.rs`, `.cargo/config.toml`, `.cargo/config`,
`rust-toolchain` or `rust-toolchain.toml` exists.
`plugin:build` is the authoritative guard: after a successful cargo build it reads
`<root>/target/<triple>/release/moc-host-state.d`, ignores empty and `#` lines,
takes the rule whose target is the built binary (first line with an unescaped `:` after
the target path), splits prerequisites on unescaped whitespace handling `\ `, and exits
2 with `plugin:build: <file> is not a digest input` for any prerequisite not in the
digest inputs or under `<cargoHome>/registry/src/`; a missing `.d` file exits 2 with
`plugin:build: <path>: dep-info not found` and exits 2 with `plugin:build: <path>: no rule for <builtBinary>` when no rule's target matches the built binary.

## Version rule

Any change that alters the digest must also bump `package.version` and add the
new version to `collector.acceptedVersions`. Old versions stay in
`acceptedVersions` only while hosts are being upgraded. Removing one makes
those hosts `unavailable` with cause `version-not-accepted`, which is the
intended way to retire a build whose idle rule is outdated.

## Host precondition

Every fleet host carries its alias in `/etc/means-of-compute/host.json`:

```json
{ "hostAlias": "laptop-a" }
```

The fleet-wide path lives in the package as `config/plugin.json`; the host file
itself stays outside the package, outside `HOME`, and outside the
digest-pinned inputs. Writing it needs `sudo` once on every host.

The host file may carry an optional `unattended` window `{ "start": "HH:MM", "end": "HH:MM" }`
in host local time, where equal values mean the whole day. Writing it needs `sudo`, like the alias. It is Linux only:
inside a host's unattended window a local login without an active graphical
session is judged by its logind idle hint instead of reporting activity
unknown. A bad value fails the plugin run (`plugin-failed`).

The plugin reads this file for a live run (never the hostname, never
`config/hosts.json`). A missing file or an invalid alias fails the plugin run,
which the collector reports as `plugin-failed`.

The launch `PATH` the daemon gives the plugin no longer needs `bun` for `0.6.0`,
because the package ships a native binary; it still does for older versions
whose bundle starts with `#!/usr/bin/env bun`.

## Idle detection and agent runtime

- On Linux the probe reads the logind `IdleHint` and `IdleSinceHint` of the active local graphical session. A compositor that never sets the hint (such as sway) makes the host report recent input forever, so it is never idle. Run an idle daemon that sets the hint, for example swayidle with `idlehint 60`. `secondsSinceInput` then counts from the moment the hint was set, so the host turns idle `idleMinutes` (`config/probe.json`) plus the `idlehint` timeout after the last input: 16 minutes with `idleMinutes: 15` and `idlehint 60`.
- A local login without an active graphical session, such as a TTY-only login, reports activity unknown and is never idle. Inside a host's `unattended` window, such a login is judged by its logind idle hint instead, and the reason names the window. Remote (SSH) sessions are ignored: a host with only SSH sessions counts as logged out and can be reported idle.
- The Pohunek daemon resolves agent programs (`pi`, and `node` for the `pi` shebang) on its own process `PATH`, like the `bun` that versions before 0.6.0 need (see "Host precondition"). That `PATH` is fixed when the Pohunek service is installed (the launchd job on macOS, the systemd user manager environment on Linux). Place the agent where that `PATH` already looks, or reinstall the service after installing the agent: editing `search_path` in the service config takes effect only at a version-changing service upgrade or a reinstall.
- The daemon's version probe runs the agent with a minimal environment, so an agent wrapper script must use absolute paths instead of `$HOME`.
- Check a host with `pohunek host inspect <host> --json`: the agent's runtime entry must show `available: true`, `supported: true` and a version.

## Adapter

`src/dispatcher/adapter/host-state-port.ts` reads plugin output through the
daemon's `command.run`: one call per host with `package` set to the
configured package id, `command` set to `host-state`, `timeout_ms` set to
`limits.pluginTimeoutMs`, and `max_output_bytes` set to
`limits.maxOutputBytes`. `requestTimeoutMs` is never sent to the daemon.
SDK errors map to `HostStateError` through
`src/dispatcher/adapter/host-state-map.ts`; anything unmapped is rethrown
and the whole `collect()` rejects. A `host-unreachable` or `request-timeout`
error drops the connection as best effort before the mapped error is thrown,
so the next round re-resolves the route. `hosts()` returns the connector
aliases in sorted order. The first `close()` marks the port closed and
closes the connector; later `close()` calls return at once, and a later
`read()` throws `host state port is closed`.

## Artifacts

Built packages are never committed (`dist/` is gitignored) and never published
from this repository. The owner builds each per-target package from the package
workflow (`.github/workflows/host-state-package.yml`) via `workflow_dispatch`; only
a `workflow_dispatch` run uploads the tarballs (`actions/upload-artifact@v4` with
`if: github.event_name == 'workflow_dispatch'`). A pull request that touches the
workflow or `scripts/host-state-build.ts` only checks the build (no upload). Download
artifacts from a `workflow_dispatch` run with `gh run download`, then extract on the
host with `tar -xzf` (keeps `0755`).

Install on each host locally (plugin commands are local only; `--host` is rejected):

```sh
pohunek plugin link <dir>
# compare the printed digest with other hosts of the same target
pohunek plugin link <dir> --yes
pohunek plugin enable moc.host-state --version 0.7.0
pohunek plugin select moc.host-state --version 0.7.0
```

Rollback is `pohunek plugin select moc.host-state --version <previous>` (for example `0.6.0`);
hosts keep their installed TS versions as the rollback until a later retirement issue.

Rebuilding the TS package: check out the first parent of

```sh
git log --reverse --format=%H -G'"version": "0.7.0"' -- config/host-state.json | head -1
```

and run `bun run plugin:build --out <dir>` there.

## Causes

Every failure maps to one `unavailable` observation with a cause; placement
records it as an excluded candidate. No failure yields a `reported` host.

| Input or condition                                                                                                                         | Cause                                             |
| ------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------- |
| `config/host-state.json` missing, unreadable, invalid, extra key, or a failed cross-check                                                  | throw naming the key; no default                  |
| `config/probe.json` missing in the package                                                                                                 | `plugin-failed`                                   |
| host file missing or invalid                                                                                                               | `plugin-failed`                                   |
| unknown plugin argument                                                                                                                    | `plugin-failed`                                   |
| host or daemon unreachable, overlay down                                                                                                   | `host-unreachable`                                |
| daemon older than the extension point, without `command.run`                                                                               | `daemon-unsupported (command_unsupported)`        |
| protocol version mismatch or translation failure                                                                                           | `daemon-rejected` with code                       |
| ClientError kind `json`                                                                                                                    | `daemon-rejected (json_error)`                    |
| protocol or remoteProtocol error with a code not otherwise listed                                                                          | `daemon-rejected (<code>)`                        |
| package not installed, no version selected, or no such command                                                                             | `plugin-missing (<code>)`                         |
| package disabled                                                                                                                           | `plugin-disabled`                                 |
| concurrency limit                                                                                                                          | `plugin-busy`                                     |
| plugin exit or signal (`process_exit`)                                                                                                     | `plugin-failed (exit-<n>)` or (`signal-<n>`)      |
| plugin past `pluginTimeoutMs`                                                                                                              | `plugin-timeout`                                  |
| SDK deadline passed                                                                                                                        | `request-timeout`                                 |
| adapter never settles                                                                                                                      | `request-timeout` from the guard                  |
| stdout over the cap (daemon or collector)                                                                                                  | `output-too-large`                                |
| stdout not UTF-8                                                                                                                           | `output-invalid`                                  |
| other package id in the reply                                                                                                              | `package-mismatch`                                |
| the reply is missing a field                                                                                                               | `daemon-rejected (reply-incomplete)`              |
| the daemon cannot run the command (shutdown, unreadable registry, failed root verification, or a failed spawn such as a missing `#!` line) | `daemon-rejected (command_unavailable)`           |
| the command is declared `local` only                                                                                                       | `daemon-rejected (command_not_exposed)`           |
| version not accepted                                                                                                                       | `version-not-accepted`                            |
| not JSON, or more than one document                                                                                                        | `not-json`                                        |
| not a `HostCapacity`, `freeMb > totalMb`, or an unparseable timestamp                                                                      | `contract-invalid`                                |
| reported alias differs from the asked alias                                                                                                | `alias-mismatch`                                  |
| timestamp too old                                                                                                                          | `stale`                                           |
| timestamp too far ahead                                                                                                                    | `future-timestamp`                                |
| `PortRejectedError`, any other error                                                                                                       | `collect()` rejects; nothing is placed this round |

## Deadlines

With `c = config.collector`:

- `pluginTimeoutMs` (`10000`): the daemon kills the plugin at this deadline.
- `requestTimeoutMs` (`pluginTimeoutMs + transportMarginMs`): never sent to the
  daemon and never passed to the SDK. The SDK's own deadline ends a stuck run
  with `request-timeout`, the adapter sets no timer of its own, and the
  collector guard below ends a call that hangs past that.
- `guardMs` (`pluginTimeoutMs + 2 * transportMarginMs`): the collector's own
  bound through `deps.sleep`, for an adapter that never settles.
- `maxOutputBytes` (`16384`): passed to the daemon and re-checked by the
  collector on the verbatim stdout.
- `maxClockSkewMs` (`120000`): accepted clock difference between the plugin
  timestamp and the coordinator clock.

## Round rules

- `collect()` reads every alias in `port.hosts()` in parallel and returns one
  observation per alias, in `hosts()` order. A duplicate alias throws before
  any read.
- A failure of one host never delays or changes another host's observation.
- Coalescing: a `collect()` call while a round is in flight returns that
  round's promise. No port call is made twice for the same round.
- No cache: a finished round is never reused. Each placement uses a fresh
  round.
- Logs: one injected `HostStateLogEvent` per host per round. On a reply,
  `stdoutBytes` and `stdoutSha256` are set, and stdout itself is never logged.
  A `detail` never contains a route, an address, a hostname, or daemon message
  text.

## Observed placement

`src/placement/observed.ts` places over one collector round:

1. A duplicate `hostAlias` in the observations throws.
2. Reported capacities go through `place()` unchanged; scoring and `place()`
   do not change.
3. Every `unavailable` observation is appended to the candidates, in input
   order, as `{ hostAlias, score: 0, reason: "excluded: host state
unavailable (<cause>)", excluded: true }`.
4. When no host is chosen, the reason becomes `no eligible host: <N> of <N>
excluded`, where `N` counts all candidates. Otherwise the `place()` reason
   is kept.
5. The result is validated with `isPlacementDecision` and returned.

## Rust probe

The Rust port lives in `crates/moc-host-state/` and is checked with `bun run gates:rs`. Parity rules with the TypeScript probe are documented in `crates/moc-host-state/src/lib.rs`. Packaging uses the Rust binary as `moc-host-state-0.7.0-<target>/` with `bin/moc-host-state` and `build.json` fields `rustcVersion`, `cargoTarget` and `binarySha256`.
