# Developer guide

## Local setup

- **Rust 1.91+** — `rust-version = "1.91"` in the workspace manifest, required
  for the `wasm32v1-none` Soroban target and the MSRV declared by
  `soroban-sdk` 28.0.0.
- **Soroban target** — `rustup target add wasm32v1-none`.
- **`soroban-sdk` is pinned to `28.0.0`** in `contracts/vault/Cargo.toml`. Do
  not use release candidates. The test dependency uses the same version with the
  `testutils` feature.
- **`stellar-cli` 28.x** — pinned to the SDK major so the wasm path used
  locally matches the one used for the Testnet deployment. CI pins `28.1.0`.
  SDK 28 refuses to emit a contract artifact from a CLI older than 25.2.0, so
  a matching CLI is required, not optional.
  Install it from the release binary
  (`stellar-cli-<version>-x86_64-unknown-linux-gnu.tar.gz`) rather than
  building it.

```bash
rustup target add wasm32v1-none
cargo check --all-targets
```

## Build and test

```bash
# Tests — soroban-sdk testutils, no network needed
cargo test --workspace

# Lint
cargo clippy --all-targets -- -D warnings

# Deployable wasm
stellar contract build --package splitstream-vault
# artifact: target/wasm32v1-none/release/splitstream_vault.wasm (~20 KB)
```

CI (`.github/workflows/ci.yml`) runs `cargo check --all-targets`,
`cargo test --all-targets`, `cargo clippy --all-targets -- -D warnings` and
`stellar contract build` on every push and PR to `main`. Keep all four green.

### Do not `cargo build` for the artifact

**`cargo build` does not produce a valid Soroban wasm.** Building the crate
with plain cargo produces a host-target binary that will not deploy; the
`wasm32v1-none` path is a different build entirely, which is why CI exercises
`stellar contract build` as a separate step from `cargo test`. Always produce
the deployable artifact with `stellar contract build --package
splitstream-vault`.

The release profile in the workspace manifest (`opt-level = "z"`,
`overflow-checks = true`, `lto = true`, `codegen-units = 1`, `panic = "abort"`,
`strip = "symbols"`) is tuned for wasm size and is the profile that produces the
~20 KB artifact.

Tests use the SDK's testutils: `Env::default()`, `env.register(...)`, and
`env.mock_all_auths()` for the happy paths, with per-address `MockAuth` for the
authorization suites. The `register`/`mock_auths` APIs have changed across SDK
majors — check them against the pinned version. Tests are one module per feature
in `contracts/vault/src/test.rs`.

## Repository scripts

Four scripts live in `scripts/`. The Python ones use only the standard library
and `testnet_snapshot.sh` is plain bash, so there are no extra install steps
to run any of them (`requirements-docs.txt` is only for running `mkdocs`
itself, see [Assembling the unified documentation site](#assembling-the-unified-documentation-site)).

### `scripts/assemble_docs.py`

Merges this repo's `docs/`, `docs-hub/`, `assets/` and the two sibling repos'
`docs/` into one `docs_dir` for MkDocs, rewriting old GitBook links and the
legacy account URLs. See
[Assembling the unified documentation site](#assembling-the-unified-documentation-site)
for the full workflow.

Usage (needs `splitstream-actions` and `splitstream-sdk-cli` checked out next
to this repo):

```bash
python3 scripts/assemble_docs.py \
  --core docs \
  --actions ../splitstream-actions/docs \
  --sdk-cli ../splitstream-sdk-cli/docs \
  --hub docs-hub \
  --assets assets \
  --out .docs-build/docs
```

`--out` is deleted and recreated on each run; every flag is required. Expected
output (the per-repo counts depend on the sibling checkouts; `SUMMARY.md` is
skipped):

```
Assembled docs into /path/to/.docs-build/docs
  core     14 file(s)
  actions  6 file(s)
  sdk-cli  7 file(s)
  hub      2 file(s)
```

(Measured with the sibling repos at `main` on 2026-12-17; `actions`/`sdk-cli`
counts follow whatever the sibling repos contain.)

A missing source directory fails with
`error: docs directory not found: <path>`. Runs in CI: yes —
`.github/workflows/docs.yml` (`Assemble combined docs` step, followed by
`mkdocs build --strict` on pull requests).

### `scripts/check_error_docs.py`

Parses `contracts/vault/src/errors.rs` and checks that every variant and
discriminant appears in the error troubleshooting table of
`docs/contract-reference.md`.

```bash
python3 scripts/check_error_docs.py
# expected: error table covers all 19 variants        (exit 0)
# on a gap: missing error table rows: Foo=20         (exit 1)
```

It resolves the repo root from its own path, so it runs from any directory.
Runs in CI: no — no workflow invokes it. Run it locally after editing
`errors.rs` or the error table.

### `scripts/malware_scan.py`

The dependency-free malware/supply-chain scanner. Rule classes, allowlist
policy and limits are on the
[repository malware scanning](security-scanning.md) page.

```bash
python3 scripts/malware_scan.py                       # full scan
python3 scripts/malware_scan.py --strict              # warnings fail too
python3 scripts/malware_scan.py --json report.json    # write findings as JSON
python3 scripts/malware_scan.py --changed origin/main # files changed vs a ref
```

Expected output: one line per finding
(`path:line: severity: [rule] message`), then a summary such as
`malware-scan: 0 error(s), 0 warning(s)`. Exit codes: `0` clean, `1` errors
(or any warning with `--strict`), `2` usage error or a failed `git diff`
against the `--changed` ref. With `--changed` it prints
`malware-scan: changed files against <ref>` and `removed: <path>` lines, and
`malware-scan: no changes to scan` (exit 0) when the diff is empty.

Runs in CI: yes — `.github/workflows/malware-scan.yml` runs it on push, on pull
requests (`--changed "origin/$GITHUB_BASE_REF"` and
`--json malware-report.json`, uploaded as the `malware-report` artifact),
weekly on `main`, and on manual dispatch. `.github/workflows/ci.yml` also has
a `python script tests` job running
`python3 -m unittest discover -s scripts -v`; there are no test modules in
`scripts/` yet, so that step currently discovers 0 tests.

### `scripts/testnet_snapshot.sh`

Manual Testnet rehearsal: initializes a vault (when it does not answer yet),
deposits 1,000,000 stroops, posts cycle 1 with a placeholder root, creates a
vesting schedule and queues a sweep request, then prints a JSON summary. The
network is hard-coded to `testnet`; it cannot point at Mainnet.

```bash
# Reuse an existing Testnet vault:
ADMIN_IDENTITY=<admin identity> ORACLE_IDENTITY=<oracle identity> \
  VAULT_ID=<testnet contract id> scripts/testnet_snapshot.sh

# Or deploy a fresh vault first (from the built wasm artifact):
DEPLOY_WASM=1 ADMIN_IDENTITY=<admin> ORACLE_IDENTITY=<oracle> \
  scripts/testnet_snapshot.sh
```

Required: `ADMIN_IDENTITY`, `ORACLE_IDENTITY`, and either `VAULT_ID` or
`DEPLOY_WASM=1` (with the wasm built at
`target/wasm32v1-none/release/splitstream_vault.wasm`). `TOKEN_ID` is optional
and defaults to the Testnet native XLM SAC. It needs the `stellar` CLI and
identities created with `stellar keys` — see [Deployment](#deployment).

Expected output: a JSON object on stdout (progress lines such as
`vault <id> already initialized; reusing` go to stderr):

```json
{
  "network": "testnet",
  "vault_id": "C...",
  "token_id": "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC",
  "admin": "G...",
  "oracle": "G...",
  "cycle_id": 1,
  "vesting_contributor": "G...",
  "sweep_pending": true
}
```

Missing required env vars abort before any network call with bash's `set -u`
message, for example
`scripts/testnet_snapshot.sh: line 14: ADMIN_IDENTITY: set ADMIN_IDENTITY (Testnet identity)`
(`ORACLE_IDENTITY` is checked at line 15 and `VAULT_ID` at line 23).
Only `initialize` is guarded against re-runs; the rehearsal calls are not
idempotent, so point it at a fresh vault (or one without cycle 1 posted).
Runs in CI: no — it is a manual tool; `.github/workflows/smoke-test.yml`
deploys its own throwaway vault instead.

## Assembling the unified documentation site

The public docs site is built by `scripts/assemble_docs.py`, which copies
`docs/`, `docs-hub/`, `assets/` and the sibling repos' `docs/` into
`.docs-build/docs` (the `docs_dir` in `mkdocs.yml`). `.github/workflows/docs.yml`
checks out `splitstream-actions` and `splitstream-sdk-cli` at `main`, runs the
assembler, then `mkdocs build --strict` on pull requests and `mkdocs build` +
GitHub Pages deployment on `main` and weekly.

To preview the site locally, run the assembler command above, then install the
docs dependencies and serve from the repo root:

```bash
pip install -r requirements-docs.txt
mkdocs serve
```

The docs workflow triggers on changes to `docs/**`, `docs-hub/**`,
`mkdocs.yml`, `requirements-docs.txt`, `scripts/assemble_docs.py` and
`assets/**`.

## Deployment

Three steps: build, deploy, initialize.

```bash
# 1. Build the artifact
stellar contract build --package splitstream-vault

# 2. Deploy it to Testnet
stellar contract deploy \
  --wasm target/wasm32v1-none/release/splitstream_vault.wasm \
  --source-account <identity> \
  --network testnet

# 3. Initialize with the admin, the oracle key, and the settlement token
stellar contract invoke \
  --id <VAULT_CONTRACT_ID> \
  --source-account <admin identity> \
  --network testnet \
  -- initialize \
    --admin <ADMIN_ADDRESS> \
    --oracle <ORACLE_ADDRESS> \
    --token CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC
    # optional: --challenge_window_secs 43200   (default 86400; 3600–2592000)
```

Flag names in `stellar contract deploy`/`invoke` have moved between CLI majors —
verify them with `--help` against your pinned `stellar-cli`.

`initialize` requires the admin's authorization, so the source account must be
the admin identity. Two separate addresses are expected: `--admin` (maintainer
key, gates disputes, splits, vesting and sweeps) and `--oracle` (the CI relay
key, gates root posting and automated distributions). The token cannot be
changed after `initialize`, but the admin and oracle keys can: rotate the
oracle with `set_oracle`, and hand over the admin with the two-step
`transfer_admin` / `accept_admin` pair. `initialize` is one-shot:
a second call fails with `AlreadyInitialized`. The challenge window is also
fixed at `initialize`: leave `--challenge_window_secs` out for the 24h default.

Each deployment holds one SEP-41 token, chosen at `initialize`; a second vault
can point at a different token.

### Worked example: the current Testnet deployment

This is the record of that sequence for the live Testnet vault:

| Step | Value |
|---|---|
| Built artifact | `target/wasm32v1-none/release/splitstream_vault.wasm` (22,606 bytes) |
| Built with | `stellar-cli` 28.1.0, `soroban-sdk` 28.0.0 |
| Deployed vault | `CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT` |
| Admin passed to `initialize` | `GDTEFWNE6KIWYKU4GIVINPIIQ26E2ZMNCHCQOHFUIEFV3E4UJWVROB54` |
| Oracle passed to `initialize` | `GAW3G4BHBS37J2V3TBX4FGTIY3JXUF6YG44AAQDRV7QE2KHBEMROMJVX` |
| Token passed to `initialize` | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` (native XLM SAC) |
| Network | `testnet` — Test SDF Network ; September 2015 |
| Deploy tx | https://stellar.expert/explorer/testnet/tx/05486762036ebad10fb488e657fe4efaa625a5a1438b397e86ee09727a937592 |
| `initialize` tx | https://stellar.expert/explorer/testnet/tx/fcf562b961ff3c6c240687eaf6d3546ae1c830d28abc60fa4d08f9af43262483 |
| Explorer | https://stellar.expert/explorer/testnet/contract/CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT |

Post-deploy smoke test (all against the address above):

| Call | Result |
|---|---|
| `deposit(wave-admin, 10_000_000)` | success, `deposit` event emitted |
| `get_available_funds` | `10_000_000` |
| `get_total_credited` | `0` |
| `get_vesting_reserved` | `0` |
| `get_fixed_shares` | `[]` |
| `has_claimed(1, wave-admin)` | `false` |

The earlier revision is still visible at
`CCC2LP2LOYZOLA2JW4C4K7JMR3TRJZIKHDSQYSFJ3R3MCDJLVBT3PZOC`; it predates the
solvency and TTL fixes and should not be used.

Check that the contract responds before using it:

```bash
stellar contract invoke --id <VAULT_CONTRACT_ID> --network testnet -- get_fixed_shares
```

On a fresh, initialized vault that returns an empty list. `get_admin` and
`get_oracle` read back the stored keys (returning `NotInitialized`, code 1,
before `initialize`); there is still no view for the token address. If
`initialize` never ran, the first state-changing call returns `NotInitialized`
(code 1).

```bash
stellar contract invoke --id <VAULT_CONTRACT_ID> --network testnet -- get_admin
stellar contract invoke --id <VAULT_CONTRACT_ID> --network testnet -- get_oracle
stellar contract invoke --id <VAULT_CONTRACT_ID> --network testnet -- get_vesting_remaining --contributor <ADDRESS>
stellar contract invoke --id <VAULT_CONTRACT_ID> --network testnet -- get_fixed_share --recipient <ADDRESS>
```

### SDK examples for the read-only views

`get_vesting_remaining` is the canonical way to read what is still owed under
a vesting schedule — it returns `total - claimed` floored at zero, and `0` when
the contributor has no schedule, so clients never need to subtract the two
fields themselves or guard against underflow:

```ts
// SDK (splitstream-sdk-cli) style: remaining vesting in one simulation
const remaining: bigint = await vault.get_vesting_remaining(contributor);
// Equivalent to the old client-side recomputation, without the underflow trap:
// const v = await vault.get_vesting(contributor);
// const remaining = v ? v.total - v.claimed : 0n;
```

The same pattern applies to the other new views: `get_fixed_share(recipient)`
returns the recipient's basis points as `Option<u32>` (`null`/`None` when the
split list is unconfigured or the address is absent) instead of scanning
`get_fixed_shares()`; `get_admin()` and `get_oracle()` return the stored
addresses for operational checks after deployment. None of these views emit
events or extend any TTL.

### After deploying

- Fund the vault with `deposit` before any distribution or vesting claim, or the
  token transfers in `withdraw` and `claim_vested` will fail.
- Post the first cycle root from the oracle key with `post_cycle_root`, then run
  the manifest off-chain (splitstream-actions) so contributors can claim.
- Bookkeeping is per-entry with a persistent TTL of `535_680` ledgers (~31 days
  at 5s). Entries are only refreshed when written — see the storage layout in the
  [contract reference](contract-reference.md#storage-layout).

## Storage layout

The [contract reference storage table](contract-reference.md#storage-layout-table)
lists every `DataKey` variant, its instance or persistent storage type, its
writers and its TTL constant. Treat the keys as frozen ABI.

## Authorization

Every state-changing entry point calls `require_auth()` on a specific address,
and read-only views never require auth. The
[authorization table](contract-reference.md#authorization) lists the exact
required signer for each of the 25 public functions and why each role gates
the call.

## Event schema

Indexers should read the [event schema table](contract-reference.md#event-schema-for-indexers).
Topic names are frozen ABI; payload fields and order are documented there.

## Documentation checks

Two stdlib scripts guard the unified documentation site; both run in
`.github/workflows/docs.yml` and are covered by
`python3 -m unittest discover -s scripts -v`.

- `scripts/check_docs_nav.py` — checks that every markdown page under `docs/`
  (other than `SUMMARY.md`) appears in both `mkdocs.yml` `nav:` and
  `docs/SUMMARY.md`, that every `docs-hub/` page appears in `mkdocs.yml`, and
  that every nav entry points at an existing file. Sibling `actions/` and
  `sdk-cli/` entries are verified when the sibling repositories are checked
  out under `siblings/` (as in the docs workflow). Run:
  `python3 scripts/check_docs_nav.py`.
- `scripts/check_docs_links.py` — vendored, dependency-free link checker over
  the built `site/` directory. It checks relative file links and internal
  `#anchors` (same-page anchors included), resolves root-relative links against
  the `site_url` base path, and with `--external` checks external `http(s)`
  links with retries, exponential backoff, `Retry-After` handling and a HEAD to
  GET fallback; a persistent `429` is reported as a warning, not a failure.
  Failures name the source page and the broken target. Run:

  ```bash
  python3 scripts/check_docs_links.py --site site
  python3 scripts/check_docs_links.py --site site --external
  ```

Known false positives are allowlisted in `.docs-link-allowlist` as
`<source-html-relative-to-site> <target>  # reason`; keep entries specific and
always include a reason.

## Contract version

`get_version() -> u32` is a read-only view of the compiled contract version,
encoded as one integer:

```text
(major << 16) | (minor << 8) | patch
```

The components come from the public constants `CONTRACT_VERSION_MAJOR`,
`CONTRACT_VERSION_MINOR` and `CONTRACT_VERSION_PATCH` in
`contracts/vault/src/lib.rs`, and must match `contracts/vault/Cargo.toml`.
For version `0.1.0` the packed value is `0x0000_0100` (`256`). The test
`test::version::get_version_matches_cargo_manifest` reads the manifest version
at compile time and asserts both the constants and the packed formula agree.

`get_version` performs no storage read or write, emits no event and does not
bump TTLs, so it is safe to call as a liveness probe. Bump the constants and
the Cargo manifest version in the same commit as any ABI or behaviour change;
indexers and deploy scripts can compare `get_version()` before and after an
upgrade.
