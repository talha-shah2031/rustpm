# Contributing to rustpm

Thanks for taking the time to contribute! Whether you are fixing a typo, reporting
a bug, or shipping a feature, this document explains how to get set up and what we
expect from a change.

Please be respectful and constructive in issues and pull requests. Assume good
intentions, and keep discussion focused on the technical topic.

## Contents

- [Ways to contribute](#ways-to-contribute)
- [Reporting bugs](#reporting-bugs)
- [Suggesting features](#suggesting-features)
- [Development setup](#development-setup)
- [Project layout](#project-layout)
- [Testing](#testing)
- [Coding standards](#coding-standards)
- [Commit messages](#commit-messages)
- [Pull requests](#pull-requests)
- [Continuous integration](#continuous-integration)
- [Releases](#releases)
- [License](#license)

## Ways to contribute

- **Report bugs** and **suggest features** through
  [GitHub Issues](https://github.com/talha-shah2031/rustpm/issues).
- **Improve documentation** — the README, this guide, and `docs/`.
- **Review pull requests** — a careful review is as valuable as a patch.
- **Ship code** — look for issues labelled `good first issue` if you are new.

If you plan a larger change, open an issue first and describe your approach. That
saves everyone time when we agree on the design before the code is written.

## Reporting bugs

A good bug report lets us reproduce the problem without asking follow-up questions.
Please include:

- **Version and install method** — output of `rustpm --version`, and whether you
  used the release installer or built from source.
- **Environment** — distro and version, architecture, and systemd version
  (`systemctl --version`). rustpm only supports Linux with systemd and journald.
- **Exact command and full output** — copy/paste the terminal text, or attach it as
  a file. Redact hostnames, IPs, and secrets.
- **Service state** — output of `rustpm list` and `rustpm info <name>`.
- **Logs** — `rustpm logs <name> --no-follow -n 200`, or the relevant journald
  entries.
- **Reproduction steps** — the smallest sequence of commands that triggers the bug.

Search the existing issues before filing a new one.

## Suggesting features

Open an issue that describes:

1. The problem you are trying to solve.
2. The behaviour you would like.
3. Alternatives you considered, and how other tools (PM2, systemd itself) handle it.

rustpm is deliberately thin: **systemd stays the supervisor**, there is no background
daemon beyond the optional metrics agent, and the goal is a compact PM2-style
workflow rather than a replacement for systemd. Features that duplicate what systemd
already does well are likely to be declined — an issue discussion is the right place
to find that out early.

## Development setup

### Prerequisites

- **Rust 1.95 or newer** (`rustup` recommended); the crate is on edition 2021 and
  `rust-version = "1.95"`.
- **Linux with systemd and journald** for anything end-to-end: unit generation,
  service control, logs, and the dashboard against real services.
- **`sudo`** if you want to manage real services in the system unit directory.
- Compiling and running the test suite works on macOS and Windows too, but systemd
  behaviour can only be exercised on Linux.

### Build and verify

```sh
git clone https://github.com/talha-shah2031/rustpm.git
cd rustpm

cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Run all three before every push — CI runs exactly these commands, and a red build
blocks the pull request.

### Try your changes locally

```sh
# Use a scratch copy of the binary instead of installing it
cargo run -- --version

# Talk to systemd through the shell backend if D-Bus is unavailable
cargo run -- --backend shell list
```

For manual testing without touching the real system directories, point rustpm at
temporary locations:

```sh
export RUSTPM_CONFIG_DIR="$PWD/.rustpm-config"
export RUSTPM_UNIT_DIR="$PWD/.rustpm-units"
export RUSTPM_STATE_DIR="$PWD/.rustpm-state"

cargo run -- init --name demo --bin /path/to/demo --port 3000 --start
cargo run -- list
cargo run -- monit
```

When the config and unit directories are not the system defaults, rustpm skips the
automatic `sudo` re-exec, so no root privileges are needed.

### Build a static binary

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
cargo build --locked --release --target x86_64-unknown-linux-musl
```

On a non-Linux host, use a musl cross toolchain such as `cargo-zigbuild`.

## Project layout

| Path | Purpose |
| --- | --- |
| `src/main.rs` | Process entry point and CLI dispatch. |
| `src/cli.rs` | clap definitions: commands, flags, and examples. |
| `src/commands.rs` | Implementation of every subcommand. |
| `src/config.rs` | Metadata (`/etc/rustpm/<name>.toml`) and global config handling. |
| `src/systemd/` | `SystemdBackend` trait, the D-Bus and `systemctl` shell backends, unit generation. |
| `src/logs/` | `journalctl` integration and Rust/tracing log parsing. |
| `src/metrics/` | cgroup-based CPU/memory sampling and the persisted metric store. |
| `src/analysis/` | Checks behind `rustpm doctor` (crash loops, memory trends, error spikes, OOM, fd/disk, config drift). |
| `src/health.rs` | HTTP readiness checks used by `init`, `deploy`, and `rollback`. |
| `src/deploy.rs` | Atomic binary replacement, health-gated rollback. |
| `src/ui/` | Table rendering and the ratatui dashboard (`rustpm monit`). |
| `src/error.rs` | Error types (`thiserror`) shared across the crate. |
| `tests/` | Integration tests. |
| `docs/DECISIONS.md` | Design decisions and tradeoffs — read it before changing behaviour. |
| `install.sh` | Release installer. |
| `packages/` | npm manifests and the `rustpm` launcher; platform binaries are stamped in at release time. |
| `scripts/` | Release helpers for preparing and publishing the npm packages. |
| `.github/workflows/release.yml` | CI and release pipeline. |

The crate is split into a library (`src/lib.rs`) and a thin binary, so most logic is
reachable from integration tests without spawning a process.

## Testing

- **Unit tests** live next to the code in `#[cfg(test)]` modules — table rendering,
  log parsing, config validation, unit generation, and the analysis heuristics.
- **Integration tests** live in `tests/`. `deploy_flow.rs` drives deploy and
  rollback end to end using temporary directories and fake binaries; it does not
  need a running systemd or network access.
- **When you fix a bug, add a regression test** that fails without your patch.
- **Keep tests deterministic** — use temporary directories (see the `temp_root`
  helper), avoid real network calls, and do not depend on wall-clock sleeps.
- Tests must pass without `sudo` and without a systemd session, because that is how
  CI runs them.

## Coding standards

- **Formatting and lints are non-negotiable**: `cargo fmt --all` with the default
  style, and `cargo clippy --locked --all-targets -- -D warnings` with no warnings.
- **No `unsafe`.** The crate is currently `unsafe`-free; keep it that way.
- **Respect the MSRV.** Do not raise `rust-version` above 1.95 without discussion.
- **New dependencies need a justification** in the issue or pull request. Releases
  are static musl binaries, so the dependency tree stays small on purpose: Rustls
  only, no OpenSSL, no runtime requirements.
- **Errors**: `anyhow` with `context`/`bail!` at the command layer, `thiserror` for
  reusable library error types.
- **Keep the Linux boundary clean.** Non-Linux builds must still compile — use
  `#[cfg(target_os = "linux")]` with a sensible fallback instead of assuming Linux
  APIs exist everywhere.
- **Update documentation with behaviour changes.** New flags belong in the README
  command/option tables; meaningful tradeoffs belong in `docs/DECISIONS.md`.

## Commit messages

We use [Conventional Commits](https://www.conventionalcommits.org/), which is what
the existing history follows:

```
feat: add health check retries
fix(tui): scroll logs past the terminal height
docs: document the list output columns
ci: skip musl build for documentation-only changes
test: cover rollback when the health check fails
refactor: share uptime formatting between cli and tui
chore: update dependencies
```

Type is one of `feat`, `fix`, `docs`, `ci`, `test`, `refactor`, `chore`. An optional
scope in parentheses points at the area (`tui`, `logs`, `deploy`, …). Keep the
subject line short and imperative; add a body when the *why* is not obvious.

## Pull requests

1. Fork the repository and create a branch from `main`:
   `feat/your-change` or `fix/your-change`.
2. Keep the change focused. Unrelated refactors make review harder — split them
   into a separate pull request.
3. Run the verification commands locally (see [Development setup](#development-setup)).
4. Update the README, `docs/`, and this guide when behaviour changes.
5. Open the pull request with a description that covers **what** changed, **why**,
   and **how you tested it**. Attach screenshots for any TUI or CLI output change.
6. Be responsive to review comments; maintainers may ask for changes or a rebase.

### Pull request checklist

- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo clippy --locked --all-targets -- -D warnings` passes
- [ ] `cargo test --locked` passes
- [ ] New behaviour is covered by tests
- [ ] Documentation updated (README, `docs/`, `CONTRIBUTING.md`)
- [ ] Screenshots attached for user-visible changes
- [ ] Commit messages follow Conventional Commits

## Continuous integration

`.github/workflows/release.yml` runs on pushes to `main`, on `v*` tags, and on pull
requests. A `changes` job diffs against the base commit and gates everything else:

| Job | Runs when | What it does |
| --- | --- | --- |
| `test` | `src`, `tests`, `examples`, `Cargo.toml`, `Cargo.lock`, `install.sh`, `packages`, `scripts`, or `.github/workflows` changed | `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, shell syntax checks |
| `musl` | same paths as `test` | Static `x86_64` and `aarch64` builds, verifies the binaries are fully static, then runs a real systemd smoke test (`init` → `list` → `restart` → `logs` → `stop`) |
| `publish` | a `v*` tag **and** `src`/`tests`/`examples`/`Cargo.*`/`packages`/`scripts` changed | Creates the GitHub release and publishes to npmjs.com and GitHub Packages |

Documentation-only changes (`README.md`, `docs/`, this file) skip `test` and
`musl` entirely. Releases are never produced from a plain push to `main`.

## Releases

For maintainers:

1. Make sure `main` is green.
2. Tag the release commit and push the tag:

   ```sh
   git tag -a v0.2.0 -m "rustpm v0.2.0"
   git push origin v0.2.0
   ```

3. The `publish` job verifies the musl binaries are on `main`, checks that
   `Cargo.toml` matches the tag, and creates or updates the GitHub release with the
   assets, checksums, and `install.sh`.
4. It then stamps the tag version and binaries into `packages/`, publishes
   `rustpm-linux-x64` and `rustpm-linux-arm64`, and publishes the `rustpm` wrapper
   package to npmjs.com. It publishes the same three packages under the
   `@talha-shah2031` scope to GitHub Packages. Already-published versions are
   skipped per registry, so a failed run can be re-run.

Keep the `version` field in `Cargo.toml` in sync with the tag you cut; the workflow
fails before releasing if they differ.

### npm publishing setup

One-time setup for the repository owner:

1. Add an npm access token with publish access for the new packages as the
   repository secret `NPM_TOKEN` (the workflow uses it when the secret is set). Cut
   the first `v*` tag so the workflow creates `rustpm-linux-x64`,
   `rustpm-linux-arm64`, and `rustpm` on npm.
2. On npmjs.com, add a **Trusted Publisher** for each package: GitHub owner
   `talha-shah2031`, repository `rustpm`, workflow `release.yml`. After that, remove
   the `NPM_TOKEN` secret; releases authenticate through GitHub OIDC with provenance.

### GitHub Packages visibility

The workflow uses `GITHUB_TOKEN` to publish the scoped packages and links them to
this repository through their `repository` metadata. After the first publish,
open **Package settings → Change visibility** for each of the three packages and
make them **Public** so visitors can see them in the repository's **Packages**
section.

## License

By contributing, you agree that your contributions are licensed under the MIT
License the project ships with — see [License](README.md#license) in the README and
the `license = "MIT"` field in `Cargo.toml`.
