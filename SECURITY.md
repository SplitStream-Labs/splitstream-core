# Security Policy

## Reporting a vulnerability

If you find a security issue in SplitStreamVault — a way to claim funds you are
not entitled to, to bypass an auth check, to grief the dispute window, or to
otherwise move funds unexpectedly — **do not open a public issue**. Report it
privately to the repository maintainers (GitHub security advisories or a direct
maintainer message) and include:

- the affected function(s) and the exact call sequence to reproduce,
- why it matters (impact),
- a suggested fix, if you have one.

We aim to acknowledge reports within 48 hours and to ship a fix (and, where
relevant, a migration path) before any public disclosure.

## Repository malware scan

A compromised checkout can turn a normal `cargo build` into a key-stealer, so
every push and pull request runs `scripts/malware_scan.py` (workflow:
`.github/workflows/malware-scan.yml`). It looks for the content that a
vulnerability scanner does not see:

- committed binaries and executables,
- bidirectional/zero-width Unicode control characters (trojan-source attacks),
- long base64/hex blobs, downloads piped into a shell, and `eval` on decoded data,
- install hooks and `build.rs` code that reaches the network,
- Python import hijacks (`sitecustomize.py`, `.pth`),
- untrusted GitHub event data interpolated into workflow `run:` blocks, and
  actions that are not pinned to a full commit SHA (warning).

Run it locally with `python3 scripts/malware_scan.py`; `--strict` makes
warnings fail too. If a finding is legitimate, add a `path:rule` line with a
reason to [`.malware-scan-allowlist`](.malware-scan-allowlist) and say why in
the PR. The file documents the `path:rule # reason` format and starts empty. Main is re-scanned
weekly by schedule. This scan does not replace `cargo audit` for known
RustSec advisories, and it is not a substitute for the private reporting
process above.

If the contract instance TTL lapses, recover it before any other call. See
[recovering from a lapsed instance TTL](docs/for-maintainers.md#recovering-from-a-lapsed-instance-ttl).

## Failure modes

What the vault does when the oracle stops posting, the admin key is lost, the
token pauses transfers or blacklists an address, an instance or persistent TTL
lapses, or RPC is unavailable is summarised in the
[what happens when table](docs/for-maintainers.md#what-happens-when), with the
user-visible effect and the recovery action for each — including the cases
where no recovery exists in this release.

## Audit status

SplitStreamVault has **not** undergone an independent third-party security
audit. The threat model and invariants below reflect our own analysis and
test coverage, not an external review. Treat this as pre-audit software:
appropriate for Testnet and for controlled Mainnet use with amounts you can
afford to lose, not yet for large unattended treasuries.

## Token trust anchor

The SEP-41 token address is fixed at `initialize`. A malicious or broken token
is a trust anchor: it can revert or return false on `transfer`, report a false
balance, or attempt re-entrancy. The vault uses checks-effects-interactions
(zeroing balances and liabilities before `transfer`), so a reverting or
re-entrant token cannot double-pay or corrupt accounting; a false balance can
still make a sweep attempt fail, but cannot move more than the token's own
`transfer` allows. Deployments must use the official Stellar Asset Contract
(SAC) or a reviewed SEP-41 implementation.

## Threat model

The vault holds pooled funds in a single SEP-41 token. Actors and trust
boundaries:

- **Admin** — governance: initializes the vault, replaces cycle roots within
  the dispute window, configures fixed shares, creates vesting schedules,
  requests/executes/cancels sweeps, rotates the oracle, and hands over the
  admin key via the two-step `transfer_admin` / `accept_admin` handover. A
  compromised admin key cannot instantly drain the pool: sweeps are subject to
  a 72-hour timelock, and the admin cannot override the oracle's dispute window
  (root replacement is admin-only but bounded by the 24h window and
  one-replacement rule). Handover requires the incoming admin's signature, so
  a stolen admin key cannot silently assign a successor; the old admin keeps
  its powers until the successor accepts.
- **Oracle** — the CI relay: posts cycle roots and triggers fixed
  distributions. It cannot withdraw funds itself; a malicious root is
  challengeable by the admin for 24h before any claim can extract funds. See
  the [oracle key operations runbook](docs/for-maintainers.md#oracle-key-operations-runbook)
  for custody, rotation and incident response.
- **Contributors** — can only claim what they can prove against the stored
  root, once per cycle, and can only withdraw their own credited balance.

### Key invariants

1. **A posted root is not claimable until 24h have elapsed** since
   `posted_at` — the dispute window is enforced in `credit_claim`, not just
   advised by the UI.
2. **A root never changes after real funds have moved against it** —
   `challenge_and_replace_root` is unreachable once `claims_started` is true.
3. **The dispute window never restarts** — replacement keeps the original
   `posted_at`, bounding total dispute time to 24h per cycle.
4. **No double claims** — `CycleClaimed(cycle_id, contributor)`.
5. **Withdraw zeroes the balance before transferring** (checks-effects-
   interactions), preventing re-entrant double-withdrawals.
6. **Re-created vesting schedules preserve `claimed`** — no re-claiming
   already-vested funds, and a schedule can never be re-created below the
   amount already paid out.
7. **Liabilities are tracked, not inferred.** `CreditedTotal` and
   `VestingReserved` in instance storage mirror what the vault owes; every
   balance write adjusts them in the same transaction.
8. **A sweep can never strand a claim.** `execute_sweep` is bounded by
   `balance(vault) - CreditedTotal - VestingReserved`, so the admin cannot
   move funds that back credited balances or unvested schedule remaining.
9. **No over-payment per cycle.** Cumulative claims per cycle cannot exceed the
   `total_amount` the oracle committed to, even if the committed root's leaves
   sum higher.
10. **All math is integer basis-points** — no float rounding drift, and no
   unbounded loops over contributor sets.
11. **No entry point can be bricked by a lapsed instance TTL** — every
   state-changing function bumps the instance TTL, since `Admin`, `Oracle` and
   `Token` live there and a lapsed instance is unreachable.
12. **Admin handover requires the incoming key's consent** — `transfer_admin`
   only records `PendingAdmin`; `accept_admin` requires the pending admin's
   authorization, the old admin keeps all powers until acceptance, and a
   second `accept_admin` fails with `NoPendingAdmin` (20).
13. **Oracle rotation is admin-gated and revokes the old oracle immediately** —
   `set_oracle` requires admin auth; afterward the old oracle's
   `post_cycle_root` and `distribute_fixed` authorization fails while the new
   oracle's succeeds, and existing cycle, balance, fixed-share and sweep state
   is unchanged.

### Invariants mapped to code and tests

| # | Invariant | Enforcing code | Test | Status |
|---|---|---|---|---|
| 1 | Root not claimable until 24h | `claims.rs::credit_claim` | `challenge_window::claim_rejected_until_window_elapses` | Tested |
| 2 | Root never changes after claims start | `lib.rs::challenge_and_replace_root` | `challenge_window::replacement_rejected_after_claims_started` | Tested |
| 3 | Dispute window never restarts | `lib.rs::challenge_and_replace_root` | `challenge_window::replace_within_window_overrides_root_and_keeps_posted_at` | Tested |
| 4 | No double claims | `claims.rs::credit_claim`, `storage::CycleClaimed` | `deposit_claims::claim_rejects_double_claim` | Tested |
| 5 | Withdraw zeroes before transfer | `claims.rs::withdraw`, `storage::take_balance` | `deposit_claims::claim_credits_balance_and_withdraw_pays_out` (reentrancy case: gap, see #152) | Partial |
| 6 | Vesting re-creation preserves claimed | `vesting.rs::create_vesting` | `fixed_vesting_sweep::vesting_recreate_preserves_claimed`, `vesting_recreate_below_claimed_is_rejected` | Tested |
| 7 | Liabilities tracked, not inferred | `storage.rs::add_balance`, `take_balance`, `adjust_vesting_reserved` | `solvency::credited_balances_are_reserved_against_sweeps`, `vesting_liability_is_reserved_against_sweeps` | Tested |
| 8 | Sweep never strands a claim | `sweep.rs::execute_sweep` | `solvency::credited_balances_are_reserved_against_sweeps`, `vesting_liability_is_reserved_against_sweeps` | Tested |
| 9 | No over-payment per cycle | `claims.rs::credit_claim` | `solvency::claims_are_capped_at_the_posted_cycle_total` | Tested |
| 10 | Integer basis-point math, no unbounded loops | `fixed_split.rs::internal_distribute_fixed` | `fixed_vesting_sweep::distribute_fixed_credits_basis_point_shares` | Tested |
| 11 | No bricked instance by lapsed TTL | `storage.rs::bump_instance` | Gap: tracked in #86 (long-idle TTL test) | Gap |

## Known considerations

- `distribute_fixed` is oracle-gated only (the SDK has no caller-introspection
  API); see the README design-decisions section. The oracle is an operational
  trust anchor — its key should be held by the CI system with appropriate
  controls. Custody, rotation and leak response are in the
  [oracle key operations runbook](docs/for-maintainers.md#oracle-key-operations-runbook).
- Vesting rewards are paid directly from the vault's token balance rather than
  credited to a pull-payment balance, so a vesting claim relies on the vault
  holding the funds. `get_available_funds` and `get_vesting_reserved` expose the
  position; fund deposits before creating schedules.
- Basis-point splits truncate toward zero per recipient, so a distribution can
  leave dust in the vault; it is swept or re-distributed in later cycles.
- The challenge window and sweep timelock are measured in ledger **timestamps**
  (seconds), not ledger sequence numbers, per the spec. **Timestamps are not
  assumed to be monotonic**: ledger consensus can move timestamps backwards
  between test invocations or between a post and a claim. The window logic
  uses saturating subtraction to handle this safely: a backwards jump results
  in zero elapsed time, keeping windows closed rather than unexpectedly
  reopening them.

## Incident response

If funds may be at risk — a leaked or suspected-compromised admin or oracle
key, an unexpected sweep request, or a suspicious deposit flow — follow this
runbook. The maintainer-facing commands are documented in
[docs/for-maintainers.md](docs/for-maintainers.md).

1. **Pause new deposits.** The admin calls `set_deposits_paused(true)`. The call
   is admin-only, bumps the instance TTL and emits `deposits_paused_changed`.
   While paused, `deposit` returns the `DepositsPaused` (27) error and no new
   tokens enter the vault. Claims, withdrawals, vesting and sweeps continue to
   work, so honest contributors can still exit. The flag lives in instance
   storage and survives TTL bumps.
2. **Cancel any unexpected sweep.** `cancel_sweep()` clears a pending sweep
   request; it is idempotent. `execute_sweep` is already gated by the 72-hour
   timelock and the free-funds cap, so cancellation buys time to investigate.
3. **Contain the keys.** Rotate any off-chain keys or CI secrets that could
   have leaked. Note that the contract stores `Admin` and `Oracle` once in
   `initialize` and has no on-chain rotation function; a compromised key
   requires a redeployment and migration plan.
4. **Review and recover.** Inspect `get_next_sweep_at`, `get_available_funds`
   and `get_total_credited` to confirm no pending sweep or unexpected liability
   remains, then call `set_deposits_paused(false)` to restore deposits once the
   incident is resolved.

See also [recovering from a lapsed instance TTL](docs/for-maintainers.md#recovering-from-a-lapsed-instance-ttl).

## Secret scanning

gitleaks runs on push and pull requests via `.github/workflows/security.yml`.
