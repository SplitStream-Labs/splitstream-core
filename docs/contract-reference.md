# Contract reference

Everything below is read from `contracts/vault/src/` at the current revision.
Numeric error discriminants are part of the on-chain ABI and must not be
renumbered.

## Public functions

28 public functions: 15 state-changing, 13 read-only views. Events are emitted
through `Events::publish` with a topic tuple and a data payload; the payload is
`()` unless noted.

| Function | Auth | Parameters | Behavior | Event |
|---|---|---|---|---|
| `initialize` | admin | `admin: Address, oracle: Address, token: Address` | One-time setup. Stores admin, oracle and the SEP-41 token in instance storage; bumps instance TTL. | `initialized(admin, oracle, token)` |
| `deposit` | `from` | `from: Address, amount: i128` | Pulls `amount` of the token from `from` into the vault. Rejects `amount <= 0` with `InvalidAmount`. | `deposit(from, amount)` |
| `post_cycle_root` | oracle | `cycle_id: u64, root: BytesN<32>, total_amount: i128` | Posts a cycle's manifest root. One post per cycle; rejects a repeat with `CycleAlreadyPosted`. Starts the challenge window at the current ledger timestamp. | `cycle_posted(cycle_id, root, total_amount)` |
| `challenge_and_replace_root` | admin | `cycle_id: u64, new_root: BytesN<32>, new_total_amount: i128` | Replaces a cycle root once, inside the 24h window. Preserves `posted_at`. See [protocol mechanics](protocol-mechanics.md#the-challenge-window). | `cycle_root_replaced(cycle_id, new_root, new_total_amount)` |
| `credit_claim` | contributor | `contributor: Address, cycle_id: u64, amount: i128, proof: Vec<BytesN<32>>` | Verifies the Merkle proof against the current root and credits the pull-payment balance. Rejects claims before the window closes, double claims, bad proofs, and cumulative claims above the cycle's `total_amount` (`CycleTotalExceeded`). Sets `claims_started`, locking the root. Bumps instance TTL. | `claim_credited(contributor, cycle_id, amount)` |
| `withdraw` | contributor | `contributor: Address` | Pays out the full claimable balance. Zeroes the stored balance and drops the `CreditedTotal` liability before the token transfer (checks-effects-interactions). Rejects an empty balance with `InsufficientBalance`. Bumps instance TTL. | `withdrawn(contributor, balance)` |
| `configure_fixed_shares` | admin | `shares: Vec<(Address, u32)>` | Validates and stores the basis-point share list. Accepts at most `MAX_FIXED_SHARES = 32` recipients; a longer list is rejected with `TooManyFixedShares` (21). Rejects a sum other than 10 000 with `InvalidShareTotal` (9). Bumps instance TTL. | `fixed_shares_configured(shares)`; data payload is the share list, topic is the bare symbol |
| `distribute_fixed` | oracle | `amount: i128` | Credits each recipient `amount * bps / 10_000`. Rejects `amount <= 0` with `InvalidAmount`. Empty share list is a no-op. Bumps instance TTL. | `fixed_distributed(address, share)` once per recipient |
| `admin_distribute_fixed` | admin | `amount: i128` | Same body, event and errors as `distribute_fixed`; only the authorization differs. Bumps instance TTL. | `fixed_distributed(address, share)` once per recipient |
| `create_vesting` | admin | `contributor: Address, total: i128, duration_ledgers: u32` | Creates or re-creates a linear schedule, preserving any already-claimed amount. Rejects `total <= 0`, `duration_ledgers == 0`, or a `total` below the already-claimed amount with `InvalidAmount`. Adjusts `VestingReserved` by the change in outstanding liability. Bumps instance TTL. | `vesting_created(contributor, total, duration_ledgers)` |
| `claim_vested` | contributor | `contributor: Address` → `i128` | Transfers the newly vested amount directly, decreasing `VestingReserved` by the same amount. The formula is `vested = total * min(sequence - start_ledger, duration_ledgers) / duration_ledgers` with truncation toward zero; it pays directly, not into the pull-payment balance. Returns the amount claimed; `0` means nothing new has vested and is not an error. Bumps instance TTL. | `vested_claimed(contributor, claimable)`; none when the amount is 0 |
| `request_sweep` | admin | `to: Address, amount: i128` | Registers or overwrites a sweep request, starting the timelock (72h default, configurable via `set_sweep_timelock`). Rejects `amount <= 0` with `InvalidAmount`. Captures the unlock timestamp in force at request time so a later timelock decrease cannot shorten this request's wait. Bumps instance TTL. | `sweep_requested(to, amount)` |
| `execute_sweep` | admin | — | Transfers the requested amount to the destination and clears the request (and its unlock snapshot). Rejects an early call with `SweepNotReady`: the active timelock applies, but never earlier than the unlock time captured at request time. Rejects any amount above the vault's free funds (balance minus credited balances and vesting liability) with `InsufficientFreeFunds`. Bumps instance TTL. | `sweep_executed(to, amount)` |
| `cancel_sweep` | admin | — | Clears any pending request and its unlock snapshot. Idempotent: no error and no event when nothing is pending. Bumps instance TTL. | `sweep_cancelled(to, amount)`; emitted only after the request is cleared |
| `set_sweep_timelock` | admin | `secs: u64` | Updates the sweep timelock. Rejects any value below `MIN_SWEEP_TIMELOCK_SECS = 86_400` (24h) with `SweepTimelockTooShort` (20). The default remains `SWEEP_TIMELOCK_SECS = 259_200` (72h) until first set; lowering it never shortens an already-pending request's remaining time. Bumps instance TTL. | `sweep_timelock_changed(old, new)` |
| `get_balance` | none | `contributor: Address` → `i128` | Claimable pull-payment balance; `0` when never credited. | — |
| `get_cycle_info` | none | `cycle_id: u64` → `Option<CycleInfo>` | `root`, `total_amount`, `posted_at`, `claims_started`, `replaced`. | — |
| `get_cycle_root` | none | `cycle_id: u64` → `Option<BytesN<32>>` | Stored Merkle root, or `None` when unposted. Matches `get_cycle_info().root` before and after replacement. | — |
| `has_claimed` | none | `cycle_id: u64, contributor: Address` → `bool` | Whether this contributor has claimed for this cycle. | — |
| `get_claim_context` | none | `cycle_id: u64, contributor: Address` → `ClaimContext` | Single-snapshot read: `root`, `total_amount`, `posted_at`, `claims_open`, `claimed`, `balance`. No writes and no TTL bump. | — |
| `get_vesting` | none | `contributor: Address` → `Option<VestingData>` | `total`, `claimed`, `start_ledger`, `duration_ledgers`. | — |
| `get_fixed_shares` | none | — → `Vec<(Address, u32)>` | The configured split list; empty when never configured. | — |
| `get_total_credited` | none | — → `i128` | Sum of every contributor's outstanding pull-payment balance. | — |
| `get_vesting_reserved` | none | — → `i128` | Outstanding vesting liability, `sum(total - claimed)`. | — |
| `get_available_funds` | none | — → `i128` | Token balance minus both liabilities, floored at zero. The cap on `execute_sweep`. | — |
| `get_sweep_timelock` | none | — → `u64` | Configured sweep timelock in seconds; `259_200` (72h) until `set_sweep_timelock` is called. | — |
| `get_version` | none | — → `String` | Contract version (`0.1.0`); compile-time constant, matches `get_metadata().version`. | — |
| `get_metadata` | none | — → `ContractMetadata` | `name` (`SplitStreamVault`), `version` (matches `get_version()`) and `author` (repository link). Compile-time constants, no storage writes, no TTL bump. | — |

## Event schema for indexers

Event topic names are frozen ABI and must not change. Unless noted, the data
payload is `()`. The table matches the event snapshot tests in `test.rs`.

| Event topic | Topic fields | Data payload | Emitting function |
|---|---|---|---|
| `initialized` | `admin, oracle, token` | none | `initialize` |
| `deposit` | `from, amount` | none | `deposit` |
| `cycle_posted` | `cycle_id, root, total_amount` | none | `post_cycle_root` |
| `cycle_root_replaced` | `cycle_id, new_root, new_total_amount` | none | `challenge_and_replace_root` |
| `claim_credited` | `contributor, cycle_id, amount` | none | `credit_claim` |
| `withdrawn` | `contributor, balance` | none | `withdraw` |
| `fixed_shares_configured` | none | `shares` (share list) | `configure_fixed_shares` |
| `fixed_distributed` | `address, share` | none | `distribute_fixed`, `admin_distribute_fixed` |
| `vesting_created` | `contributor, total, duration_ledgers` | none | `create_vesting` |
| `vested_claimed` | `contributor, claimable` | none | `claim_vested` (only when amount > 0) |
| `sweep_requested` | `to, amount` | none | `request_sweep` |
| `sweep_executed` | `to, amount` | none | `execute_sweep` |
| `sweep_cancelled` | `to, amount` | none | `cancel_sweep` (only when a request existed; emitted after the request is cleared) |
| `sweep_timelock_changed` | `old, new` | none | `set_sweep_timelock` |

Example: decode `claim_credited` with the SDK by matching the topic tuple and
reading the topic fields:

```rust
if topic == (Symbol::new(&env, "claim_credited"), contributor, cycle_id, amount) {
    // amount was credited to contributor for cycle_id
}
```
See the [developer guide](developer-guide.md#event-schema) for the indexer notes.

Notes:

- `deposit` and `withdraw` call the SEP-41 token contract's `transfer` through
  `MuxedAddress`.
- `credit_claim` verifies the proof against the root **and** tracks
  `CycleClaimedTotal(cycle_id)`: cumulative claims may not exceed
  `total_amount`, so a root whose leaves sum higher than the posted total cannot
  over-pay.
- Instance TTL is bumped by every state-changing function: `initialize`,
  `deposit`, `post_cycle_root`, `challenge_and_replace_root`, `credit_claim`,
  `withdraw`, `configure_fixed_shares`, `distribute_fixed`,
  `admin_distribute_fixed`, `create_vesting`, `claim_vested`, `request_sweep`,
  `execute_sweep`, `cancel_sweep`. A lapsed instance makes every entry point
  unreachable, including reads, so no hot path may skip the bump.
- `get_available_funds` reads the token contract and needs `Token` to be set;
  before `initialize` it returns `0`.
- `get_version` and `get_metadata` read no storage at all: every field is built
  from a compile-time constant (`CONTRACT_NAME = "SplitStreamVault"`,
  `CONTRACT_VERSION = "0.1.0"`, `CONTRACT_AUTHOR =` the repository link), so
  they work even on an uninitialized contract and emit no events.
- `configure_fixed_shares` caps the share list at `MAX_FIXED_SHARES = 32`
  recipients; 33 or more is rejected with `TooManyFixedShares` (21). At the
  maximum, `distribute_fixed` of `1_000_000` measured in the native test host
  (`cargo test --all-targets -- --nocapture`) costs 2,258,748 instructions and
  328,947 memory bytes (budget tracker: 2,621,822 CPU / 715,677 memory) with 34
  write entries, well inside the Soroban transaction budget. A wasm build adds
  VM overhead on top; see
  `fixed_shares_limit::configure_accepts_max_fixed_shares_and_distribution_cost_is_bounded`.
- The sweep timelock defaults to `SWEEP_TIMELOCK_SECS = 259_200` (72h) for
  existing deployments — an absent `SweepTimelock` key reads as the default, so
  no migration is needed. `set_sweep_timelock` can only lower it to
  `MIN_SWEEP_TIMELOCK_SECS = 86_400` (24h). `request_sweep` snapshots the
  unlock timestamp in `SweepRequestUnlockAt`; `execute_sweep` requires the
  current time to be at or past both the configured timelock and that
  snapshot, so lowering the timelock never shortens a pending request.
- `get_total_credited` and `get_vesting_reserved` are the liability ledger the
  sweep cap is derived from. They live in instance storage and are maintained
  transactionally with the balance writes they track.

### Event topic constants

Every topic is a public constant in `contracts/vault/src/types.rs` and an emit
site uses the constant. Topic strings are frozen ABI:
`EVENT_INITIALIZED`, `EVENT_DEPOSIT`, `EVENT_CYCLE_POSTED`,
`EVENT_CYCLE_ROOT_REPLACED`, `EVENT_CLAIM_CREDITED`, `EVENT_WITHDRAWN`,
`EVENT_FIXED_SHARES_CONFIGURED`, `EVENT_FIXED_DISTRIBUTED`,
`EVENT_VESTING_CREATED`, `EVENT_VESTED_CLAIMED`, `EVENT_SWEEP_REQUESTED`,
`EVENT_SWEEP_EXECUTED`, `EVENT_SWEEP_CANCELLED`,
`EVENT_SWEEP_TIMELOCK_CHANGED`.

Example client check: `get_claim_context(1, contributor)` returns `root`,
`claims_open`, `claimed` and `balance` in one simulation. Before this view a
client needed separate calls to `get_cycle_info`, `has_claimed` and
`get_balance`; after, one call returns the same snapshot.

## Errors

`SplitStreamError` has 21 variants. Variants 1–21 are the complete enum.

| Code | Variant | Meaning |
|---|---|---|
| 1 | `NotInitialized` | The contract has not been initialized. |
| 2 | `AlreadyInitialized` | `initialize` was already called. |
| 3 | `Unauthorized` | The caller is not authorized for this action. |
| 4 | `CycleAlreadyPosted` | A root has already been posted for this cycle. |
| 5 | `CycleNotFound` | No cycle exists for this id. |
| 6 | `AlreadyClaimed` | This contributor has already claimed for this cycle. |
| 7 | `InvalidProof` | The submitted Merkle proof does not match the stored root. |
| 8 | `InsufficientBalance` | No claimable balance to withdraw. |
| 9 | `InvalidShareTotal` | The fixed-share basis points do not sum to 10 000. |
| 10 | `SweepNotReady` | The sweep timelock has not elapsed. |
| 11 | `NoSweepPending` | There is no pending sweep request. |
| 12 | `InvalidAmount` | The amount is not valid for this operation. |
| 13 | `ClaimsNotYetOpen` | The challenge window has not elapsed; claims are not open. |
| 14 | `ChallengeWindowClosed` | The 24h window has closed; the root can no longer be replaced. |
| 15 | `RootAlreadyReplaced` | This cycle's root has already been replaced once. |
| 16 | `ClaimsAlreadyStarted` | Claims have started; the root is final. |
| 17 | `NoVestingSchedule` | The contributor has no vesting schedule to claim against. |
| 18 | `InsufficientFreeFunds` | The sweep would take funds reserved for credited balances or vesting. |
| 19 | `CycleTotalExceeded` | Claims for this cycle would exceed the posted `total_amount`. |
| 20 | `SweepTimelockTooShort` | The sweep timelock passed to `set_sweep_timelock` is below 24 hours. |
| 21 | `TooManyFixedShares` | `configure_fixed_shares` received more than `MAX_FIXED_SHARES` (32) recipients. |

`Unauthorized` (3) is declared but no function returns it: authorization is
enforced by `require_auth`, which aborts the invocation rather than returning an
error.

## Deployed — Testnet

| | |
|---|---|
| Vault contract | `CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT` |
| Token contract | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` (native XLM SAC) |
| Admin | `GDTEFWNE6KIWYKU4GIVINPIIQ26E2ZMNCHCQOHFUIEFV3E4UJWVROB54` |
| Oracle | `GAW3G4BHBS37J2V3TBX4FGTIY3JXUF6YG44AAQDRV7QE2KHBEMROMJVX` |
| Explorer | https://stellar.expert/explorer/testnet/contract/CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT |
| Network | Test SDF Network ; September 2015 (Testnet) |
| Deploy tx | https://stellar.expert/explorer/testnet/tx/05486762036ebad10fb488e657fe4efaa625a5a1438b397e86ee09727a937592 |
| `initialize` tx | https://stellar.expert/explorer/testnet/tx/fcf562b961ff3c6c240687eaf6d3546ae1c830d28abc60fa4d08f9af43262483 |

This is the hardened revision. The ABI change is additive: the same 19
functions plus three read-only views (22 total), with no signature or error
renumbering. The earlier deployment at
`CCC2LP2LOYZOLA2JW4C4K7JMR3TRJZIKHDSQYSFJ3R3MCDJLVBT3PZOC` is superseded.

One SEP-41 token per deployment, fixed at `initialize`.

## Storage layout

`DataKey` is the `#[contracttype]` enum addressing every entry:

```rust
pub enum DataKey {
    Admin,                        // instance
    Oracle,                       // instance
    Token,                        // instance
    CycleData(u64),               // persistent
    CycleClaimed(u64, Address),   // persistent
    Balance(Address),             // persistent
    CreditedTotal,                // instance
    VestingReserved,              // instance
    CycleClaimedTotal(u64),       // persistent
    FixedShares,                  // persistent
    Vesting(Address),             // persistent
    SweepRequest,                 // persistent
    SweepTimelock,                // instance
    SweepRequestUnlockAt,         // instance
}
```

**Instance** — `Admin`, `Oracle`, `Token`, `CreditedTotal`, `VestingReserved`,
`SweepTimelock`, `SweepRequestUnlockAt`. Small, always needed, and read by
nearly every call. Bumped to `INSTANCE_TTL_LEDGERS = 6_311_520` (~1 year at 5s
ledgers) via `storage::bump_instance`, from every state-changing function.
`SweepTimelock` is absent until `set_sweep_timelock` is called and reads as the
72h default; `SweepRequestUnlockAt` exists only while a sweep request is
pending.

**Persistent** — everything else. Each write extends the entry to
`PERSISTENT_TTL_LEDGERS = 535_680` (~31 days at 5s) in the same call, via
`storage::bump_persistent`. A missing `extend_ttl` is the classic Soroban bug:
the entry expires and the accounting silently vanishes. No entries use
temporary storage.

`CreditedTotal` and `VestingReserved` are the liability ledger behind the sweep
cap: `execute_sweep` may move at most `balance(vault) - CreditedTotal -
VestingReserved`.

TTL additions:

- Counts are per-entry: `CycleData`, `CycleClaimed`, `Balance`, `Vesting` and
  `SweepRequest` each carry their own clock. `FixedShares` is bumped only when
  `configure_fixed_shares` runs.
- Only writes bump. A read of a 31-day-old `CycleData` does not refresh it, and
  a cycle whose claims have not started within that window can lapse.
- `SweepRequest` is persistent rather than temporary because temporary entries
  have a Mainnet maximum TTL of 17 280 ledgers (~1 day), shorter than the
  default 72-hour sweep timelock. A request in temporary storage would expire
  before it could be executed.

## Error troubleshooting

`SplitStreamError` discriminants 1-21 are frozen ABI.

| Code | Variant | Cause | Action | Owner |
|---|---|---|---|---|
| 1 | `NotInitialized` | Contract has not been initialized. | Deployer must call `initialize` first. | Maintainer |
| 2 | `AlreadyInitialized` | `initialize` was called twice. | Use the existing deployment. | Maintainer |
| 3 | `Unauthorized` | Reserved; auth failures abort via `require_auth`. | Check the signer key. | Client |
| 4 | `CycleAlreadyPosted` | A root already exists for this cycle id. | Use a new cycle id. | Maintainer |
| 5 | `CycleNotFound` | No cycle exists for this id. | Check the cycle id or wait for posting. | Client |
| 6 | `AlreadyClaimed` | Contributor already claimed for this cycle. | Do not claim again. | Client |
| 7 | `InvalidProof` | Proof does not match the stored root or leaf encoding. | Rebuild the proof from the current manifest. | Client |
| 8 | `InsufficientBalance` | No claimable balance to withdraw. | Claim first or check `get_balance`. | Client |
| 9 | `InvalidShareTotal` | Fixed shares do not sum to 10,000 bps. | Fix the share list. | Maintainer |
| 10 | `SweepNotReady` | Sweep timelock has not elapsed. | Wait until `requested_at + max(timelock, captured unlock)`. Default is `259_200` (72h). | Maintainer |
| 11 | `NoSweepPending` | No sweep request exists. | Call `request_sweep` first. | Maintainer |
| 12 | `InvalidAmount` | Amount is zero, negative or otherwise invalid. | Send a positive integer amount. | Client |
| 13 | `ClaimsNotYetOpen` | 24h challenge window has not elapsed. | Wait until `posted_at + 86_400`. | Client |
| 14 | `ChallengeWindowClosed` | 24h window has closed. | Post a new cycle; the root is final. | Maintainer |
| 15 | `RootAlreadyReplaced` | A cycle root was already replaced once. | Use the replacement or a new cycle. | Maintainer |
| 16 | `ClaimsAlreadyStarted` | A claim succeeded; the root is locked. | Use the new cycle path. | Maintainer |
| 17 | `NoVestingSchedule` | Contributor has no vesting schedule. | Admin must call `create_vesting`. | Maintainer |
| 18 | `InsufficientFreeFunds` | Sweep exceeds `balance - credited - reserved`. | Lower the sweep or settle liabilities first. | Maintainer |
| 19 | `CycleTotalExceeded` | Claims exceed the cycle's `total_amount`. | Challenge the root inside the window or post a new cycle. | Maintainer |
| 20 | `SweepTimelockTooShort` | `set_sweep_timelock` was called with fewer than 86 400 seconds (24h). | Pass at least 86 400 seconds. | Maintainer |
| 21 | `TooManyFixedShares` | `configure_fixed_shares` received more than 32 recipients. | Merge recipients so the list has at most 32 entries. | Maintainer |

The script `scripts/check_error_docs.py` checks this table covers every variant
and discriminant in `contracts/vault/src/errors.rs`.

## Storage layout table

| DataKey variant | Storage type | Writer(s) | TTL constant |
|---|---|---|---|
| `Admin` | instance | `initialize` | `INSTANCE_TTL_LEDGERS` |
| `Oracle` | instance | `initialize` | `INSTANCE_TTL_LEDGERS` |
| `Token` | instance | `initialize` | `INSTANCE_TTL_LEDGERS` |
| `CreditedTotal` | instance | balance writes in `storage.rs` | `INSTANCE_TTL_LEDGERS` |
| `VestingReserved` | instance | `create_vesting`, `claim_vested` | `INSTANCE_TTL_LEDGERS` |
| `SweepTimelock` | instance | `set_sweep_timelock` | `INSTANCE_TTL_LEDGERS` |
| `SweepRequestUnlockAt` | instance | `request_sweep` (cleared by `execute_sweep`, `cancel_sweep`) | `INSTANCE_TTL_LEDGERS` |
| `CycleData(u64)` | persistent | `post_cycle_root`, `challenge_and_replace_root`, `credit_claim` | `PERSISTENT_TTL_LEDGERS` |
| `CycleClaimed(u64, Address)` | persistent | `credit_claim` | `PERSISTENT_TTL_LEDGERS` |
| `CycleClaimedTotal(u64)` | persistent | `credit_claim` | `PERSISTENT_TTL_LEDGERS` |
| `Balance(Address)` | persistent | `add_balance`, `take_balance` | `PERSISTENT_TTL_LEDGERS` |
| `FixedShares` | persistent | `configure_fixed_shares` | `PERSISTENT_TTL_LEDGERS` |
| `Vesting(Address)` | persistent | `create_vesting`, `claim_vested` | `PERSISTENT_TTL_LEDGERS` |
| `SweepRequest` | persistent | `request_sweep` | `PERSISTENT_TTL_LEDGERS` |

`SweepRequest` is persistent because the default 72-hour timelock (24-hour
floor) is longer than the temporary-storage maximum TTL (~17,280 ledgers, about
one day on Mainnet). The table is part of the frozen storage/ABI contract: do
not rename or reorder keys; `SweepTimelock` and `SweepRequestUnlockAt` are
appended at the end.
See the [developer guide](developer-guide.md#storage-layout) for the layout
rationale.
