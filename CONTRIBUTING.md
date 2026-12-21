# Contributing to splitstream-core

## Development setup

- Rust 1.91+ (required for the `wasm32v1-none` Soroban target, and the MSRV
  declared by `soroban-sdk` 28.0.0).
- `rustup target add wasm32v1-none` — used by `stellar contract build`.
- `stellar-cli` 27.x (matching `soroban-sdk` 27.x) for building the deployable
  wasm. Never use `cargo build` to produce the contract artifact — it does not
  produce a valid Soroban wasm.
- Tests run with plain `cargo test` using the SDK's `testutils` feature
  (`Env::default()`, `env.register(...)`, `env.mock_all_auths()`). Check the
  harness API against the pinned SDK version — `register`/`mock_auths` APIs
  have changed across majors.

## Coding standards

- **No floats, ever.** All math is integer / basis-points (`amount * bps /
  10_000`).
- **No `unwrap()` outside `#[cfg(test)]` code.** Use `?` with
  `SplitStreamError` or explicit `match`.
- **Every state-changing function emits an event** — no silent state changes.
- **Extend TTL on every persistent-storage write** in the same function that
  performs the write (`storage::bump_persistent`); bump the instance TTL on
  every admin-gated call (`storage::bump_instance`). A skipped `extend_ttl`
  silently expires accounting data — this is the most common Soroban bug.
- **Check every `require_auth()` against the correct address** (admin vs
  oracle vs contributor). Never default to `env.current_contract_address()` or
  leave test-only auth in production paths.
- **Pull-payment pattern:** the contract never iterates an unbounded
  contributor list in one transaction. The fixed-split loop is bounded by the
  small, admin-configured share list; never add a loop over the full
  contributor set.
- Naming: `snake_case` functions, `PascalCase` types, `SCREAMING_SNAKE_CASE`
  constants (e.g. `SWEEP_TIMELOCK_SECS`).
- Keep the public surface exactly as specified in the README. Do not add
  speculative functions "just in case" — file a follow-up issue instead.

## Merkle leaf format — frozen

The leaf format in `merkle.rs::leaf_hash` is part of the cross-repo contract
with splitstream-actions:

```
sha256(contributor.to_xdr(env) ++ amount.to_xdr(env))
```

Proofs use the sorted-pair convention (each pair is hashed in ascending byte
order), so left/right order never matters. Any change here breaks on-chain
verification — treat it as a breaking protocol change. See
[docs/protocol-mechanics.md](docs/protocol-mechanics.md#building-a-proof-from-a-payout-manifest)
for a worked four-leaf example showing every hash and the final root, the XDR
encoding details, and a reference snippet that reproduces the contract's bytes.

## Workflow action pinning

Every GitHub Action in `.github/workflows/` must be pinned to a full 40-character
commit SHA with a trailing comment naming the version, for example
`uses: actions/checkout@3d3c42... # v7`. Dependabot's `github-actions` ecosystem
keeps the SHAs current. `python3 scripts/malware_scan.py --strict` must report
no workflow warnings.

## Git workflow

- One commit per logical unit: one function, one type file, one test block.
- Never `git add .` — stage specific files only.
- Conventional commits: `type(scope): description`, e.g.
  `feat(vault): add merkle proof verification`.
- Push after every commit — never batch.

## Changelog format

`CHANGELOG.md` follows [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/)
and the project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
The rules:

- Keep `## [Unreleased]` at the top. Add every user-visible change (contract
  behaviour, ABI, scripts, workflows, docs) as a bullet there in the same PR
  that makes it.
- Use the Keep a Changelog headings, in this order: `Added`, `Changed`,
  `Deprecated`, `Removed`, `Fixed`, `Security`.
- Match the existing bullet style: a short bold summary sentence, then the
  detail (what changed, the error/event/constant name, and what a developer
  must do, if anything).
- Released sections are immutable. Never rewrite, reorder or delete entries
  under a version that already has a date; corrections and follow-ups go under
  `[Unreleased]`.
- On release, rename `## [Unreleased]` to `## [x.y.z] - YYYY-MM-DD`, add the
  new `[x.y.z]` compare link at the bottom, and leave a fresh empty
  `## [Unreleased]` section.

## Release checklist

- [ ] Every change since the last tag is listed under `[Unreleased]` in
      [CHANGELOG.md](CHANGELOG.md), following the
      [changelog format](#changelog-format).
- [ ] Rename `## [Unreleased]` to `## [x.y.z] - YYYY-MM-DD`, add the
      `[x.y.z]` compare link at the bottom, and restore an empty
      `## [Unreleased]` section.
- [ ] `cargo check --all-targets`, `cargo test --all-targets`,
      `cargo clippy --all-targets -- -D warnings` and
      `stellar contract build --package splitstream-vault` pass.
- [ ] `python3 scripts/malware_scan.py` reports 0 errors, files changed since
      the previous release tag pass
      `python3 scripts/malware_scan.py --changed <previous-tag> --strict`, and
      `python3 scripts/check_error_docs.py` passes.
- [ ] Tag `vX.Y.Z`; `.github/workflows/release.yml` reproduces the wasm,
      attests provenance and publishes the artifact and its SHA-256.
- [ ] Update the deployed address tables in the README and the contract
      reference.

## Malware scan allowlist

The scanner reads `.malware-scan-allowlist`. Add an entry only for a reviewed
finding, in the form `path:rule # reason`, and explain the exception in the PR.
Do not allowlist directories or add an entry without a reason.

## Changelog

`CHANGELOG.md` follows [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/)
and the project uses [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html);
both are declared at the top of the file. The rules:

- Record user-visible changes under `## [Unreleased]` using the Keep a
  Changelog category headings — `### Added`, `### Changed`, `### Deprecated`,
  `### Removed`, `### Fixed`, `### Security` — in that order, keeping only the
  headings you need. Add new entries to the existing lists rather than
  replacing them.
- One bullet per logical change, leading with a bold summary and naming the
  function, error, script or workflow where relevant (match the existing
  entries).
- Never rewrite, reorder or remove a released section such as
  `## [0.1.0] - 2026-09-08`. Released sections are history; corrections and
  follow-ups are new entries under `[Unreleased]`.
- At release time, move the `[Unreleased]` entries into a new
  `## [x.y.z] - YYYY-MM-DD` section directly below `[Unreleased]`, update the
  link references at the bottom (`[Unreleased]` and the new `[x.y.z]`), and
  leave a fresh empty `## [Unreleased]` heading at the top.

## Release checklist

- [ ] `CHANGELOG.md` is current: every user-visible change since the last
      release is under `[Unreleased]`, and the release moves those entries
      into a new dated version section and link reference (see
      [Changelog](#changelog)). Do not edit released sections.
- [ ] CI is green on `main`: `ci.yml` (`cargo check --all-targets`,
      `cargo test --all-targets`, `cargo clippy --all-targets -- -D warnings`,
      `stellar contract build --package splitstream-vault`, and
      `python3 -m unittest discover -s scripts -v`), `docs.yml` (assembly plus
      `mkdocs build --strict` on PRs) and `malware-scan.yml`.
- [ ] Push the release tag `vX.Y.Z`. `.github/workflows/release.yml` then
      builds `splitstream_vault.wasm` twice and compares the SHA-256, attests
      build provenance, and publishes `splitstream_vault.wasm` plus its
      `.sha256` on the GitHub release.
- [ ] Verify the published wasm and hash before deploying it, per the README
      ("Verify a release wasm before deploying").

## Testing

- One test module per feature in `test.rs`: deposit/pull-payment claims,
  Merkle verification, challenge-window semantics, fixed-split/vesting/sweep
  timelocks, and per-address authorization (via `mock_auths`, not blanket
  `mock_all_auths`).
- Challenge-window tests must exercise the window boundaries (inclusive) and
  the replacement lockouts: before window closes, after claims started, second
  replacement.
- Run `cargo test --workspace` and keep `cargo clippy --all-targets` clean
  before opening a PR.

## Stale policy

Issues are marked stale after 90 days and closed after 120 days.
