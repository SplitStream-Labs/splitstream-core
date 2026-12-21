# Protocol mechanics

## The cycle lifecycle

A cycle runs through six steps. Steps 3, 5 and 6 happen in this contract; the
rest happen elsewhere.

1. **Contributors open and merge PRs.** *(elsewhere — the project's code repo.)*
2. **The manifest is built.** *(elsewhere — splitstream-actions scores the
   merged PRs and computes the Merkle root over the `(contributor, amount)`
   leaves.)*
3. **`post_cycle_root(cycle_id, root, total_amount)`** — the oracle posts the
   root. Oracle auth. One post per cycle. The cycle enters the challenge window.
4. **The challenge window runs.** `get_challenge_window_secs()` seconds from
   `posted_at` — 86,400 (24h) unless the vault was initialized with another
   value. Claims are rejected until it elapses; the admin may
   replace the root once (see below).
5. **`credit_claim(contributor, cycle_id, amount, proof)`** — the contributor
   proves their `(address, amount)` against the stored root. Contributor auth.
   On success the amount is credited to a pull-payment balance and the root is
   locked forever.
6. **`withdraw(contributor)`** — the contributor's full balance is transferred
   to them. Contributor auth.

The contract is pull-payment throughout. Steps 5 and 6 are separate calls: a
claim never pushes tokens to a contributor, and the contract never iterates a
contributor list.

## Worked example: a Merkle claim

The leaf format is frozen:

```
leaf = sha256(contributor.to_xdr(env) ++ amount.to_xdr(env))
```

Siblings are hashed in sorted-pair order, so proof order never matters. Both
conventions are computed in `merkle.rs` and must match splitstream-actions
byte-for-byte. See
[building a proof from a payout manifest](#building-a-proof-from-a-payout-manifest)
for the full byte-level derivation from a manifest to a proof.

A manifest for cycle `1` with two contributors:

| Contributor | Amount |
|---|---|
| A | 400 |
| B | 600 |
| | **1 000 total** |

1. The oracle calls `post_cycle_root(1, root, 1_000)` at timestamp `t`:
   `CycleInfo { root, total_amount: 1_000, posted_at: t, claims_started: false,
   replaced: false }`.
2. At `t + 86_399` — one second short of the window — A calls
   `credit_claim(A, 1, 400, proof)`. Rejected with `ClaimsNotYetOpen`. The window
   is inclusive: claims open at exactly `t + 86_400`.
3. At `t + 86_400`, A claims 400 with proof `[leaf_hash(B, 600)]`. A's leaf
   hashes with that sibling to the stored root, so A is credited 400 and
   `claims_started` is set to `true` for cycle `1`.
4. B claims 600 with proof `[leaf_hash(A, 400)]`. Credited 600.
5. A calls `withdraw(A)`: balance 400 is zeroed, then 400 tokens are
   transferred. B calls `withdraw(B)`: 600 tokens. Total outflow 1 000, equal to
   `total_amount`.

Note that this contract verifies the proof and pays. It does not compute the
points behind 400 and 600 — that arithmetic lives in splitstream-actions. The
contract does, however, track the cumulative amount claimed per cycle and reject
any claim that would push it above the posted `total_amount`
(`CycleTotalExceeded`, 19), so a root whose leaves sum higher than the total it
was posted with cannot over-pay.

## Building a proof from a payout manifest

This is the full path from a manifest to a proof, matching
`contracts/vault/src/merkle.rs` byte-for-byte:

1. **Leaf preimage:** for every `(contributor, amount)` entry in the manifest,
   concatenate `contributor.to_xdr(env)` and `amount.to_xdr(env)`.
2. **Leaf hash:** `leaf = sha256(preimage)`.
3. **Sort leaves** by their 32-byte hash in ascending byte order.
4. **Build the tree:** pair adjacent sorted leaves; hash each pair with the
   sorted-pair rule `sha256(min(a, b) ++ max(a, b))`; repeat on the resulting
   level until one node remains — that is the root.
5. **Emit the proof:** the proof is the list of sibling hashes from the leaf's
   level up to the root, bottom-up. Verification starts at the leaf and folds
   each sibling with `hash_pair` in order; the final fold must equal the root.

The worked example below uses 4 leaves (a power-of-two count, like the tree
helper in `contracts/vault/src/test.rs`), so every level pairs cleanly.

### Worked example: four leaves

Manifest for cycle `1` (amounts in stroops, total `1 000`):

| Contributor | Address (StrKey) | Amount |
|---|---|---|
| Alice | `GAIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCF6M` | 400 |
| Bob | `GARCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCFRVX` | 300 |
| Carol | `GAZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTHCM6` | 200 |
| Dave | `GBCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIZCA` | 100 |

These are illustrative account addresses (the public key bytes are `0x11`,
`0x22`, `0x33`, `0x44` repeated 32 times); never send real funds to them.

**Step 1 — XDR encodings.** Each account `Address` encodes to 44 bytes and each
`i128` to 20 bytes:

| Contributor | `address.to_xdr(env)` | `amount.to_xdr(env)` |
|---|---|---|
| Alice | `00000012 00000000 00000000 1111…1111` | `0000000a 0000000000000000 0000000000000190` (400) |
| Bob | `00000012 00000000 00000000 2222…2222` | `0000000a 0000000000000000 000000000000012c` (300) |
| Carol | `00000012 00000000 00000000 3333…3333` | `0000000a 0000000000000000 00000000000000c8` (200) |
| Dave | `00000012 00000000 00000000 4444…4444` | `0000000a 0000000000000000 0000000000000064` (100) |

The first four bytes `00000012` are `ScVal::ADDRESS` (18), followed by
`ScAddress::ACCOUNT` (`00000000`) and `PublicKey::ED25519` (`00000000`) plus
the raw 32-byte public key. `amount.to_xdr` is `ScVal::I128` (10) followed by
the 16-byte `Int128Parts` (`hi` as signed big-endian, `lo` as unsigned
big-endian), so small amounts have a zero `hi` half.

**Step 2 — leaf hashes.** `sha256(address.to_xdr(env) ++ amount.to_xdr(env))`:

| Contributor | Amount | Leaf hash |
|---|---|---|
| Alice | 400 | `a96bb274879ae5352098059309f5eb340f22124246338958b6933e2f07161d72` |
| Bob | 300 | `ff6ce8a9b9b6da0ff2892b635f784ad0d8e5afb6ff7660c67864285c37c28d14` |
| Carol | 200 | `7fe7615f2591700ab4b9f0e1c19b77c0f2c6e485856b80e42a43cdd9a0f87679` |
| Dave | 100 | `8b2bb2708d8241b030ccf89b178137dd40c24b96ca64903cea9ad41c8f9490fb` |

**Step 3 — sort leaves.** Ascending by hash:

1. Carol — `7fe7615f2591700ab4b9f0e1c19b77c0f2c6e485856b80e42a43cdd9a0f87679`
2. Dave — `8b2bb2708d8241b030ccf89b178137dd40c24b96ca64903cea9ad41c8f9490fb`
3. Alice — `a96bb274879ae5352098059309f5eb340f22124246338958b6933e2f07161d72`
4. Bob — `ff6ce8a9b9b6da0ff2892b635f784ad0d8e5afb6ff7660c67864285c37c28d14`

**Step 4 — build the tree.**

- `n1 = hash_pair(Carol, Dave) = sha256(7fe7…7679 ++ 8b2b…90fb) = 2ef864e5e0a585fcc75991e0ccf1eab8794ecd51fddebf2108b4b2d60521a412`
- `n2 = hash_pair(Alice, Bob) = sha256(a96b…1d72 ++ ff6c…8d14) = cf2eb486628647d926383cfe7aabf72b0822a6029ff2c8044c271b3ad25c2a0b`
- `root = hash_pair(n1, n2) = sha256(2ef8…a412 ++ cf2e…2a0b) = d96aad4e66388eac0bcf3c5f911ead4aafb817503be17dafc03e9a5b3acb0058`

**Step 5 — proofs.** Each proof is the sibling list from the leaf upward:

| Contributor | Proof (bottom-up) | Fold |
|---|---|---|
| Carol | `[leaf(Dave), n2]` | `hash_pair(hash_pair(Carol, Dave), n2) = root` |
| Dave | `[leaf(Carol), n2]` | `hash_pair(hash_pair(Dave, Carol), n2) = root` |
| Alice | `[leaf(Bob), n1]` | `hash_pair(hash_pair(Alice, Bob), n1) = root` |
| Bob | `[leaf(Alice), n1]` | `hash_pair(hash_pair(Bob, Alice), n1) = root` |

The post goes on-chain as `post_cycle_root(1, root, 1_000)`. After the
challenge window, Carol calls `credit_claim(Carol, 1, 200, [leaf(Dave), n2])`.

### Why manifest order does not matter (sorted pairs)

Leaves are sorted by hash before pairing, and each pair is hashed in ascending
byte order. Reordering the manifest rows changes nothing: putting Alice and Bob
before Carol and Dave still sorts to `[Carol, Dave, Alice, Bob]` and yields the
same `n1`, `n2` and root `d96aad…0058`. At the pair level,
`hash_pair(Carol, Dave)` and `hash_pair(Dave, Carol)` are the same call —
the verifier swaps the operands if `a > b` — so a proof does not need to know
whether its leaf sits on the left or right of a sibling. What *does* matter is
the level order of the proof list (bottom-up) and the leaf preimage bytes.

### Why naive SHA-256 of strings fails

The contract hashes XDR bytes, not text:

```
sha256(contributor.to_xdr(env) ++ amount.to_xdr(env))
```

A naive implementation such as `sha256("GAIRCE...F6M:400")`,
`sha256("GAIRCE...F6M" + "400")`, or hashing the decoded 32-byte public key
followed by `str(400)` produces completely different bytes, so every proof
built that way fails on-chain with `InvalidProof` (7). Three encoding details
are easy to miss:

- The contributor is a full `ScVal::Address` (StrKey is *not* hashed; its
  decoded address is wrapped in the XDR `ScAddress` union). Contract addresses
  use `ScAddress::Contract` (`00000001` + 32-byte hash), not the account form
  shown above.
- The amount is a 20-byte `ScVal::I128`, big-endian with a 16-byte hi/lo
  split, not a decimal string and not a little-endian integer.
- Pair hashing concatenates two 32-byte hashes in ascending byte order before
  SHA-256; it is not `sha256(a ++ b)` with arbitrary sides.

### Reference snippet (Python)

Standard library only; reproduces the contract's `leaf_hash`, `hash_pair` and
the root above byte-for-byte:

```python
import base64
import hashlib
import struct

def crc16_xmodem(data: bytes) -> int:
    crc = 0
    for byte in data:
        crc ^= byte << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) & 0xFFFF if crc & 0x8000 else (crc << 1) & 0xFFFF
    return crc

def address_to_xdr(strkey: str) -> bytes:
    raw = base64.b32decode(strkey + "=" * (-len(strkey) % 8))
    payload, checksum = raw[:-2], raw[-2:]
    assert checksum == struct.pack("<H", crc16_xmodem(payload)), "bad strkey checksum"
    assert payload[0] == 6 << 3, "expected an account (G...) address"
    pubkey = payload[1:]
    assert len(pubkey) == 32
    # ScVal::Address(ScAddress::Account(AccountId(PublicKey::Ed25519(pubkey))))
    return struct.pack(">I", 18) + struct.pack(">I", 0) + struct.pack(">I", 0) + pubkey

def i128_to_xdr(amount: int) -> bytes:
    # ScVal::I128(Int128Parts { hi: i64, lo: u64 })
    return (
        struct.pack(">I", 10)
        + struct.pack(">q", amount >> 64)
        + struct.pack(">Q", amount & ((1 << 64) - 1))
    )

def leaf_hash(strkey: str, amount: int) -> bytes:
    return hashlib.sha256(address_to_xdr(strkey) + i128_to_xdr(amount)).digest()

def hash_pair(a: bytes, b: bytes) -> bytes:
    first, second = (a, b) if a <= b else (b, a)
    return hashlib.sha256(first + second).digest()

manifest = [
    ("GAIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCF6M", 400),  # Alice
    ("GARCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCFRVX", 300),  # Bob
    ("GAZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTGMZTHCM6", 200),  # Carol
    ("GBCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIZCA", 100),  # Dave
]
leaves = sorted(leaf_hash(addr, amount) for addr, amount in manifest)
level1 = [hash_pair(leaves[0], leaves[1]), hash_pair(leaves[2], leaves[3])]
root = hash_pair(level1[0], level1[1])
assert root.hex() == "d96aad4e66388eac0bcf3c5f911ead4aafb817503be17dafc03e9a5b3acb0058"

# Carol is leaves[0]; proof = [leaf(Dave) = leaves[1], n2 = level1[1]].
cur = leaves[0]
for sibling in [leaves[1], level1[1]]:
    cur = hash_pair(cur, sibling)
assert cur == root
```

The contract-side equivalent is `merkle::leaf_hash`, `merkle::hash_pair` and
`merkle::verify_proof` in `contracts/vault/src/merkle.rs`. The Rust contract
test suite exercises the same convention through `verify_proof`; a committed
cross-repo golden fixture with these exact bytes is tracked in issue #35 (not
yet in the repository), and the contract-side `leaf_hash`/`hash_pair` were
used to check every value in the tables above.

## Worked example: fixed splits and dust

The fixed-split formula is integer basis-point math with truncation toward zero,
applied per recipient and never to a running remainder:

```
share_i = amount * bps_i / 10_000
```

**Two recipients, exact split.** Shares `6_000` and `4_000` bps, amount
`1_000_000` stroops. Each payout is exact: `1_000_000 * 6_000 / 10_000 = 600_000`
and `1_000_000 * 4_000 / 10_000 = 400_000`. Credited total is `1_000_000`, dust
is `0`, and the vault keeps whatever it held before. If the vault held exactly
`1_000_000` and nothing was reserved, `get_available_funds` returns `0` because
both balances are credited liabilities.

**Three recipients with truncation.** Shares `3_333`, `3_333` and `3_334` bps,
amount `100` stroops. Payouts are `100 * 3_333 / 10_000 = 33`, `33` and
`100 * 3_334 / 10_000 = 33`. Credited total is `99`; dust is `1` stroop. If no
dust sink is configured the dust stays in the vault and is not credited to
anyone: if the vault held `100` and had no other liabilities,
`get_available_funds` is `100 - 99 = 1` — the dust is sweepable free funds.

**Optional dust sink.** `set_dust_sink(Some(sink))` (admin auth; clears with
`None`; rejects the vault's own address with `InvalidAmount`) makes the next
`distribute_fixed` or `admin_distribute_fixed` credit the integer-division
remainder to the sink's pull-payment `Balance` instead of leaving it free in
the vault. The remainder is credited through the same `add_balance` path as
recipients and emits `fixed_distributed(sink, remainder)`, so **because the dust
is credited, `get_total_credited` increases by the dust sent to the sink** (and
the liability reserved against sweeps grows by the same amount). The sink then
withdraws it with `withdraw`. Setting `None` restores the original behaviour:
dust stays free in the vault and `get_total_credited` is unaffected.

In both examples the formula is applied independently to each recipient. The
earlier `50/30/20` example with amount `9` credits `4`, `2` and `1` (dust `2` in
the vault). Dust is never redistributed among the share recipients; without a
sink the remainder accumulates in the vault as free funds, so either distribute
larger amounts, configure a dust sink, or accept that the remainder stays in
the vault.

## Vesting math

Vesting is linear in ledger sequence numbers, not timestamps:

```
elapsed   = min(max(current_ledger - start_ledger, 0), duration_ledgers)
vested    = total * elapsed / duration_ledgers        (integer truncation toward zero)
claimable = max(vested - claimed, 0)
```

`claim_vested` transfers `claimable` directly to the contributor, not into the
pull-payment `Balance`; it does not credit a pull-payment balance and does not
touch `get_balance`. `credit_claim` likewise returns the amount it credited
(the `amount` argument) on success, so a claim does not need a follow-up
`get_balance` call.

The canonical remaining-vesting view is:

```
get_vesting_remaining(contributor) = max(total - claimed, 0)
```

It returns `0` when the contributor has no schedule and never returns a
negative number; `get_vesting_remaining(contributor)` equals `total - claimed`
from `get_vesting(contributor)` whenever a schedule exists.

Worked example: `total = 1_000`, `duration_ledgers = 100`, created at ledger
`100`. At 0% (ledger 100) vested is `0`; at 25% (ledger 125) vested is
`250`; at 50% (ledger 150) vested is `500`; at 100% (ledger 200) vested is
`1_000`. Each claim pays the difference from the prior claim.

Re-creating a schedule preserves `claimed` and resets `start_ledger` to the
current ledger; `total` can never shrink below `claimed` (rejected with
`InvalidAmount`). Example: after claiming `500`, an admin recreates a schedule
with `total = 800`, `duration = 100`. The new schedule remembers `claimed =
500`, starts at zero elapsed, and vests only `800 - 500 = 300` new stroops over
its life; a `total` of `400` is rejected. A zero-duration schedule is rejected
with `InvalidAmount`; an elapsed value above the duration is capped at the
duration, so a schedule never vests more than `total`. Behaviour is proven by
`vesting_releases_linearly_and_transfers_directly`,
`vesting_recreate_preserves_claimed`, `vesting_recreate_below_claimed_is_rejected`
and `vesting_rejects_invalid_params_and_missing_schedule` in
`contracts/vault/src/test.rs`.

## Sweep lifecycle (72-hour default timeline)

`request_sweep` records `{to, amount, requested_at, timelock_secs}` and starts
a clock of `timelock_secs` seconds — the configured sweep timelock captured at
request time. The default is `SWEEP_TIMELOCK_SECS = 259_200` (72 hours) from
`contracts/vault/src/sweep.rs`; the admin can raise or lower it with
`set_sweep_timelock` down to a 24-hour floor (`MIN_SWEEP_TIMELOCK_SECS =
86_400`), but a pending request always keeps the value it was requested with.

```
t=0 request_sweep -> pending, unlock_at = t + timelock (snapshot)
  |-- request_sweep again: overwrite, timelock restarts at the new requested_at
  |-- cancel_sweep: clear request (idempotent), emit sweep_cancelled(to, amount)
  |-- set_sweep_timelock: changes future requests only, emits sweep_timelock_changed(old, new)
  `-- t >= requested_at + timelock_secs execute_sweep:
        amount <= balance(vault) - CreditedTotal - VestingReserved
        else InsufficientFreeFunds (18)
        transfer, clear request, emit sweep_executed
```

Lowering the timelock never makes a pending request executable earlier: the
snapshot captured at request time still applies. Raising it extends the wait,
because the current configured timelock is always checked too. `cancel_sweep`
reports the discarded recipient and amount in `sweep_cancelled(to, amount)`
only after the request has been cleared.

`InsufficientFreeFunds` is the liability cap: `CreditedTotal` (all pull-payment
balances) plus `VestingReserved` (`sum(total - claimed)`) are reserved, so a
sweep can only move free funds. Storage TTL matters here: the pending request is
persistent (`SweepRequest`) because temporary storage's ~1-day Mainnet maximum
TTL is shorter than the default 72-hour timelock (and matches the 24-hour
floor). The state diagram complements the
[sequence diagram](#sequence-diagrams); see the
[maintainer runbook](for-maintainers.md#the-sweep-mechanism).

## The challenge window

A posted root is **not** immediately claimable. It is provisional for the
challenge window: 24 hours by default.

**Configuring the window.** `initialize` takes
`challenge_window_secs: Option<u64>`. `None` keeps
`DEFAULT_CHALLENGE_WINDOW_SECS = 86_400`; an explicit value must lie between
`MIN_CHALLENGE_WINDOW_SECS = 3_600` (1h) and `MAX_CHALLENGE_WINDOW_SECS =
2_592_000` (30d), or `initialize` fails with `InvalidChallengeWindow` (28). The
value is fixed for the life of the vault; `get_challenge_window_secs()` reads
it, and a vault initialized before the setting existed reads 86,400. The
examples on this page use the 24h default — substitute the configured value
for `86_400`. For the operational response to a bad root, see the
[disputed root runbook](../SECURITY.md#incident-response-disputed-root).

**What a dispute looks like.** The oracle posts a root, and maintainers see
something wrong in the cycle it encodes: a merged PR missing, a duplicate
address, a weight that does not match the agreed scoring. No contributor can
have claimed yet, because claims are still closed.

**Who can act.** The admin, and only the admin, via:

```rust
challenge_and_replace_root(cycle_id, new_root, new_total_amount)
```

This is deliberately not oracle-gated. The automated relay posts roots; it cannot
override its own dispute window.

**The checks, in order.** `ClaimsAlreadyStarted` if any claim has succeeded;
`ChallengeWindowClosed` if 24 hours have elapsed since `posted_at`;
`RootAlreadyReplaced` on a second replacement; `CycleNotFound` for an unknown
cycle. Exactly one replacement is allowed.

**The window does not restart.** `posted_at` is preserved through a replacement,
so total dispute time is bounded to 24 hours from the original post. A
replacement at hour 23 leaves one hour.

**After a replacement.** The stored root is the new one, so every claim must
prove against the new manifest. Proofs built for the old root fail with
`InvalidProof`.

**The permanent lock.** The first successful `credit_claim` sets
`claims_started = true`. From that moment `challenge_and_replace_root` is
rejected with `ClaimsAlreadyStarted` — permanently. The check runs before the
window check, so once any claim has succeeded the admin sees
`ClaimsAlreadyStarted` rather than `ChallengeWindowClosed`. One contributor
claiming is enough to finalize the root for everyone.

**Views: `is_claims_open(cycle_id)` returns the same boolean `credit_claim`
enforces, and `get_challenge_deadline(cycle_id)` returns
`posted_at + get_challenge_window_secs()` (or `None` before posting). Example: a root posted at
timestamp 1,000 has deadline `87_400`; `is_claims_open` is `false` at
`87_399` and `true` at `87_400`.

**The boundary.** The two paths cross cleanly at exactly `t + 86_400`:
replacement requires `elapsed < 86_400`, and claims require
`elapsed >= 86_400`. At that instant replacement is closed and claims are open.

**If you miss the window.** The root is final and no admin call can change it.
There is no per-cycle cancel or re-post — `post_cycle_root` rejects an
already-posted cycle with `CycleAlreadyPosted`. A corrected distribution has to
be posted as a new cycle root, subject to a new 24-hour window. The only other
admin lever over pooled funds is the sweep (configurable timelock, 72-hour
default, below).

## Dispute-window edge cases for SDK authors

The rules below are what a client can rely on between `post_cycle_root` and a
successful `credit_claim`. The deadline is
`deadline = posted_at + window`, where `window` is `get_challenge_window_secs()`
(86,400 by default, used in the examples below); the contract compares `elapsed =
ledger_timestamp.saturating_sub(posted_at)` against it. Claims require
`elapsed >= 86_400`; replacement requires `elapsed < 86_400`.

### Rules and the tests that pin them

| Rule | Pinned by |
|---|---|
| Claims are rejected while `elapsed < 86_400` with `ClaimsNotYetOpen` (13); the boundary is inclusive — at exactly `posted_at + 86_400` a claim succeeds. | [`challenge_window::claim_rejected_until_window_elapses`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L324) |
| A root can be replaced **once** per cycle; a second replacement fails with `RootAlreadyReplaced` (15). | [`challenge_window::second_replacement_rejected`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L415) |
| Replacement **never restarts the window**: `posted_at` is preserved, so a replacement at hour 23 leaves one hour, not a fresh 24 hours. | [`challenge_window::replace_within_window_overrides_root_and_keeps_posted_at`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L350) |
| At and after the deadline replacement fails with `ChallengeWindowClosed` (14) — `challenge_and_replace_root` requires `elapsed < 86_400`. | [`challenge_window::replacement_rejected_after_window_closes`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L402) |
| The first successful `credit_claim` sets `claims_started = true` and locks the root permanently. `claims_started` is checked before the window, so after a claim the admin gets `ClaimsAlreadyStarted` (16) even though the window has also closed. | [`challenge_window::replacement_rejected_after_claims_started`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L382) |
| A replaced root invalidates every proof built from the old manifest: the old proof fails with `InvalidProof` (7), while a proof built for the new root succeeds. | [`challenge_window::replace_within_window_overrides_root_and_keeps_posted_at`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L350) |
| An unknown `cycle_id` fails with `CycleNotFound` (5) for both claims and replacement. | [`challenge_window::replacement_rejected_for_unknown_cycle`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L429), [`deposit_claims::claim_rejects_unknown_cycle_and_bad_proof`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L238) |
| A contributor can claim only once per cycle; a second claim after the window fails with `AlreadyClaimed` (6). | [`deposit_claims::claim_rejects_double_claim`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L222) |
| Cumulative claims are capped at the posted `total_amount`; a claim that would exceed it fails with `CycleTotalExceeded` (19). | [`solvency::claims_are_capped_at_the_posted_cycle_total`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L772) |
| Only the contributor's own signature authorizes `credit_claim`; an oracle-signed attempt fails. Authorization is enforced by `require_auth`, which aborts the invocation rather than returning `Unauthorized` (3). | [`auth::credit_claim_requires_the_contributor`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L957) |
| `get_cycle_root` tracks the current root: `None` before posting and the replacement root after a replacement, matching `get_cycle_info().root`. | [`cycle_root_and_ttl::get_cycle_root_returns_none_unposted_and_matches_info`](https://github.com/SplitStream-Labs/splitstream-core/blob/main/contracts/vault/src/test.rs#L1003) |

### Errors by phase

`challenge_and_replace_root` checks `CycleNotFound` → `ClaimsAlreadyStarted` →
`ChallengeWindowClosed` → `RootAlreadyReplaced` in that order; `credit_claim`
checks `CycleNotFound` → `InvalidAmount` → `ClaimsNotYetOpen` →
`AlreadyClaimed` → `InvalidProof` → `CycleTotalExceeded` (after
`contributor.require_auth()`, which aborts rather than returning an error).

| Phase | `credit_claim(contributor, ...)` | `challenge_and_replace_root(...)` (admin) |
|---|---|---|
| Before the deadline (`elapsed < 86_400`) | `ClaimsNotYetOpen` (13) — or `CycleNotFound` (5) / `InvalidAmount` (12) when those fail first. `AlreadyClaimed`, `InvalidProof` and `CycleTotalExceeded` are unreachable in this phase because no claim can have succeeded yet. | Allowed once: success replaces the root and sets `replaced = true`; a second call returns `RootAlreadyReplaced` (15); unknown cycle returns `CycleNotFound` (5). `ClaimsAlreadyStarted` is unreachable before the deadline. |
| At the deadline (`elapsed == 86_400`) | Claims open at exactly this timestamp: `ClaimsNotYetOpen` is no longer returned. Success, or `AlreadyClaimed` (6), `InvalidProof` (7), `CycleTotalExceeded` (19) (plus `CycleNotFound` (5), `InvalidAmount` (12)). | `ChallengeWindowClosed` (14) — replacement requires strictly `elapsed < 86_400`. If a claim landed at the same timestamp, `ClaimsAlreadyStarted` (16) is returned instead, because it is checked first. |
| After the deadline (`elapsed > 86_400`) | Same as at the deadline. Once the first claim succeeds the root is final forever. | `ChallengeWindowClosed` (14) if no claim has succeeded; `ClaimsAlreadyStarted` (16) if any claim has succeeded (checked first). Replacement is impossible. |

For all phases, `post_cycle_root` for an already-posted `cycle_id` returns
`CycleAlreadyPosted` (4); there is one post per cycle and no per-cycle cancel
or re-post.

### Cached proofs and simulations

- **Cached proofs.** A proof is valid only against the root it was built from.
  A replacement (`get_cycle_info(cycle_id).replaced == true`) changes the
  stored root, so every proof and manifest built for the old root is stale and
  fails with `InvalidProof` (7). Cache the root alongside the proof and reuse
  the proof only while the root read from `get_claim_context().root` (or
  `get_cycle_root`) matches it. `get_claim_context` returns `root` but not
  `replaced`; compare the root bytes, or call `get_cycle_info` when you need
  `replaced` and `claims_started`.
- **Simulations.** A simulation is a dry run against current ledger state; it
  reserves nothing and cannot lock the root. It can be invalidated in three
  ways:
  - **Before the window.** Simulating `credit_claim` with `elapsed < 86_400`
    deterministically returns `ClaimsNotYetOpen` (13) even if the real
    submission would succeed later. Only simulate once `claims_open` is `true`.
  - **Root replaced inside the window.** A successful simulation against the
    old root can be invalidated by `challenge_and_replace_root` before you
    submit; the real call then returns `InvalidProof` (7).
  - **State moved under you.** Another contributor's claim can consume the
    remaining `total_amount` (`CycleTotalExceeded`, 19), or your own earlier
    submission can land first (`AlreadyClaimed`, 6). Re-read the claim context
    after any of these errors and only retry if `claimed` is still `false` and
    the root has not changed.
- **`claims_open` is derived, not stored.** `get_claim_context().claims_open`
  is computed from the current ledger timestamp (`elapsed >= 86_400`) and is
  `false` for an unposted cycle (`root` is `None`, `posted_at` is `0`).

### Safe client sequence

1. **Read cycle info.** Call `get_claim_context(cycle_id, contributor)` (or
   `get_cycle_info`, `has_claimed` and `get_balance` separately). Snapshot
   `root`, `total_amount`, `posted_at`, `claims_open`, `claimed` and `balance`;
   compute `deadline = posted_at + 86_400`.
2. **Check the deadline.** If `root` is `None`, the cycle is not posted — wait.
   If `claims_open` is `false`, the dispute window is still running — wait
   until the ledger timestamp is at least `deadline`; do not simulate or submit
   yet. If `claims_open` is `true`, the window is over and the root can no
   longer be replaced (a replacement after the deadline is rejected with
   `ChallengeWindowClosed`, or `ClaimsAlreadyStarted` once anyone has claimed).
3. **Check claim state.** If `claimed` is `true`, stop — nothing to claim.
   Otherwise fetch the manifest whose root equals the snapshot `root`, rebuild
   the proof for `(contributor, amount)`, and discard any cached proof whose
   root differs.
4. **Simulate.** Simulate `credit_claim(contributor, cycle_id, amount, proof)`
   (read-only simulation via Soroban RPC or the SDK's simulate path) at or
   after the deadline. If it returns `ClaimsNotYetOpen` (13), wait for the
   deadline; if `InvalidProof` (7), re-read the context — the root may have
   been replaced — and rebuild against the new root; if `AlreadyClaimed` (6)
   or `CycleTotalExceeded` (19), stop; do not submit. A successful simulation
   is not a guarantee: re-check after any error.
5. **Submit.** Submit `credit_claim(contributor, cycle_id, amount, proof)`
   signed by the contributor (the `contributor.require_auth()` check requires
   that address's signature). Treat `InvalidProof` (7) as "re-read and
   rebuild", `AlreadyClaimed` (6) as success-on-retry only after confirming
   `claimed == true`, and `CycleTotalExceeded` (19) as terminal for this cycle.
6. **Confirm and withdraw.** Re-read `has_claimed(cycle_id, contributor)` or
   `get_claim_context` to confirm `claimed == true` and the credited
   `balance`, then call `withdraw(contributor)` signed by the contributor. An
   empty balance returns `InsufficientBalance` (8).

The window never restarts on replacement: `posted_at` is not touched by
`challenge_and_replace_root`, so step 2's `deadline` computed from the
original post stays valid across a replacement.

## The three settlement strategies

The vault settles funds three ways. The table compares them on the questions an
integrator asks first: who triggers a payout, what authorization is needed, when
funds can move, whether tokens are pulled or pushed, which liability counter is
affected and what can go wrong. Each strategy links to its deep-dive section.

### Side-by-side comparison

| Strategy | Trigger | Auth | Timing | Pull vs push | Liability counter | Failure modes |
|---|---|---|---|---|---|---|
| [Merkle-proof claims](#worked-example-a-merkle-claim) | `post_cycle_root` starts a cycle; each contributor calls `credit_claim`, then `withdraw` | Oracle posts the root; admin may replace it once inside the [challenge window](#the-challenge-window); contributor auth for `credit_claim` and `withdraw` | 24h `CHALLENGE_WINDOW_SECS` (86 400s) from `posted_at` before any claim; no deadline afterwards | **Pull** — `credit_claim` only credits the `Balance` ledger; `withdraw` moves tokens | `CreditedTotal` (up on credit, down on withdraw), plus the per-cycle `CycleClaimedTotal(cycle_id)` cap | Bad root: admin replaces once inside the 24h window, else it is final and a new cycle is required (`ChallengeWindowClosed`, `ClaimsAlreadyStarted`, `RootAlreadyReplaced`); wrong or overlong proof `InvalidProof`; early claim `ClaimsNotYetOpen`; double claim `AlreadyClaimed`; over-total claims `CycleTotalExceeded`; unclaimed balance stays reserved until withdrawn |
| [Fixed basis-point waterfalls](#worked-example-fixed-splits-and-dust) | `distribute_fixed` (oracle) or `admin_distribute_fixed` (admin), after `configure_fixed_shares` | Admin configures shares and the optional dust sink; oracle or admin triggers distributions; contributor auth for `withdraw` | Immediate — no challenge window or timelock; recipients withdraw whenever | **Pull** for recipients — distributions credit `Balance`; `withdraw` moves tokens. Rounded-down remainder is credited to the dust sink's `Balance` when one is configured | `CreditedTotal` (each credited share, plus the dust when a sink is configured; unset sink leaves dust as free vault funds) | Shares not summing to 10 000 bps `InvalidShareTotal`; non-positive amount `InvalidAmount`; empty share list is a no-op; per-recipient truncation leaves dust (free in the vault or credited to the sink, never redistributed to recipients); vault address rejected as sink `InvalidAmount` |
| [Linear vesting streams](#vesting-math) | `claim_vested` by the contributor; schedule created or re-created by admin via `create_vesting` | Admin creates/re-creates the schedule; contributor auth for `claim_vested` | Linear in ledger sequence numbers from `start_ledger` over `duration_ledgers`; no challenge window or timelock, claim any time | **Push** on claim — `claim_vested` transfers newly vested tokens directly to the contributor; no `Balance`/`withdraw` step | `VestingReserved` (`sum(total - claimed)`), adjusted on create/re-create and claim and reserved against sweeps | No schedule `NoVestingSchedule`; zero total/duration or total below already-claimed `InvalidAmount`; re-creation resets `start_ledger` (vesting restarts, `claimed` is preserved); relies on the vault holding tokens — sweeps cannot touch `VestingReserved`, but an underfunded vault cannot pay |

The liability counters are the security boundary from
[SECURITY.md](https://github.com/SplitStream-Labs/splitstream-core/blob/main/SECURITY.md#threat-model): `execute_sweep` may only move
`balance(vault) - CreditedTotal - VestingReserved`, and is itself behind the
72-hour timelock. A compromised admin key therefore cannot instantly drain
funds backing a Merkle credit, fixed share or vesting schedule; a malicious
oracle root is challengeable by the admin for 24h before any claim can extract
funds.

### Choose this when

**Merkle-proof claims — choose this when** each cycle's payouts are computed
off-chain from contributions (splitstream-actions) and the recipient set or
amounts change every cycle. It gives you a 24h dispute window, a one-replacement
correction path and a per-cycle `total_amount` ceiling. It is a poor fit when
the split is fixed and recurring, or when you need a payout without waiting out
the challenge window.

**Fixed basis-point waterfalls — choose this when** the split is recurring and
known up front — team, community and reserve shares summing to exactly 10 000
bps — and you want one trigger call to credit everyone with no manifest to
generate. Because it is immediate, it has no dispute window: the share list and
dust sink are admin configuration and must be reviewed before use. It is a poor
fit when per-recipient amounts must be exact (truncation dust is left over) or
when the recipients change every cycle.

**Linear vesting streams — choose this when** you are granting retention
rewards that should unlock gradually over many ledgers to a known contributor,
and the admin may need to adjust the terms later (`claimed` survives
re-creation). It pays directly from the vault's token balance, so deposit funds
before creating a schedule and watch `get_available_funds`. It is a poor fit
for discretionary per-cycle payouts or for recipients without a stable address.

### Strategy details

**Merkle-proof claims** — Cycle-based points payouts. The oracle posts a
manifest root with `post_cycle_root` (oracle auth). After the challenge window,
contributors call `credit_claim` (contributor auth) to prove a
`(contributor, amount)` leaf against the stored root and are credited a
pull-payment balance, which they then pull with `withdraw` (contributor auth).
The root is locked by the first successful claim.

**Fixed basis-point waterfalls** — recurring team/community/reserve splits. The
admin calls `configure_fixed_shares` (admin auth) with a share list whose basis
points sum to exactly 10 000, or it is rejected with `InvalidShareTotal`. The
list may hold at most `MAX_FIXED_SHARES = 32` recipients; a longer list is
rejected with `TooManyFixedShares` (21), which bounds the `distribute_fixed`
loop to 32 iterations inside one transaction.
Distributions are triggered by the oracle via `distribute_fixed` (oracle auth)
or manually by the admin via `admin_distribute_fixed` (admin auth). Both credit
each recipient `amount * bps / 10_000` to their pull-payment balance and emit
one event per recipient; they share one internal body and cannot drift. An
empty share list makes a distribution a no-op.

**Linear vesting streams** — maintainer retention rewards. The admin calls
`create_vesting(contributor, total, duration_ledgers)` (admin auth) to create or
re-create a schedule. The contributor calls `claim_vested` (contributor auth) to
claim whatever has newly vested, which is transferred directly rather than
credited to a pull-payment balance. Re-creating a schedule preserves the
already-claimed amount, so a replaced schedule can never pay twice.

## Sequence diagrams

Happy path: deposit, post, wait for the challenge window, claim, withdraw.

```mermaid
sequenceDiagram
    participant Funder
    participant Oracle
    participant Vault
    participant Contributor
    Funder->>Vault: deposit(from, amount)
    Oracle->>Vault: post_cycle_root(cycle_id, root, total)
    Note over Vault: 24h challenge window
    Contributor->>Vault: credit_claim(contributor, cycle_id, amount, proof)
    Vault-->>Contributor: balance credited, claims_started=true
    Contributor->>Vault: withdraw(contributor)
    Vault-->>Contributor: tokens transferred
```
Caption: see the [contract reference](contract-reference.md#public-functions).

Challenge path, including a failed second replacement:

```mermaid
sequenceDiagram
    participant Oracle
    participant Admin
    participant Vault
    Oracle->>Vault: post_cycle_root(cycle_id, old_root, total)
    Admin->>Vault: challenge_and_replace_root(cycle_id, new_root, new_total)
    Vault-->>Admin: root replaced, replaced=true, posted_at unchanged
    Admin->>Vault: challenge_and_replace_root(cycle_id, other_root, other_total)
    Vault-->>Admin: RootAlreadyReplaced (15)
    Note over Vault: first claim sets claims_started=true and locks the root
```
Caption: see the [contract reference](contract-reference.md#errors).

Sweep path with the default 72-hour timelock (configurable down to 24h):

```mermaid
sequenceDiagram
    participant Admin
    participant Vault
    participant Token
    Admin->>Vault: request_sweep(to, amount)
    Note over Vault: timelock_secs = configured value (default 259_200s / 72h, floor 86_400s / 24h)
    Admin->>Vault: execute_sweep()
    Vault->>Vault: check amount <= balance - credited - reserved
    Vault->>Token: transfer(vault, to, amount)
    Vault-->>Admin: sweep_executed, request cleared
```
Caption: see the [contract reference](contract-reference.md#public-functions).
