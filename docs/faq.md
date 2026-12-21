# FAQ

## Contributors

1. **When can I claim my cycle payout?** After `posted_at` plus the challenge window (`get_challenge_window_secs`, 86,400 seconds by default). Check `is_claims_open` or `get_cycle_info`. See [protocol mechanics](protocol-mechanics.md#the-challenge-window).
2. **Why does `credit_claim` return `ClaimsNotYetOpen` (13)?** The challenge window (24 hours by default) has not elapsed yet. See [errors](contract-reference.md#errors).
3. **Why does `credit_claim` return `InvalidProof` (7)?** The proof does not match the stored root; rebuild it against the current manifest. See [Merkle claim](protocol-mechanics.md#worked-example-a-merkle-claim).
4. **Can I claim twice for one cycle?** No. `CycleClaimed(cycle_id, contributor)` rejects a second claim with `AlreadyClaimed` (6).
5. **How do I receive my payout?** Claim credits your pull-payment balance, then `withdraw(contributor)` transfers the tokens. See [contract functions](contract-reference.md#public-functions).
6. **Why is `withdraw` failing with `InsufficientBalance` (8)?** You have no credited balance. Call `get_balance` first.
7. **Does vesting go to my pull-payment balance?** No. `claim_vested` transfers directly to your address. See [vesting](for-maintainers.md#creating-vesting-schedules).

## Maintainers

8. **When can I replace a posted root?** Within 24 hours of `posted_at`, once, before any claim succeeds. See [disputing a cycle](for-maintainers.md#disputing-a-cycle).
9. **Why does `challenge_and_replace_root` return `ClaimsAlreadyStarted` (16)?** A contributor already claimed; the root is final.
10. **Why does `configure_fixed_shares` return `InvalidShareTotal` (9)?** The bps list must sum to exactly 10,000. If it returns `TooManyFixedShares` (21), the list has more than `MAX_FIXED_SHARES = 32` recipients.
11. **Why does `execute_sweep` return `SweepNotReady` (10)?** Fewer seconds than the request's captured timelock (default 72 hours, configurable down to a 24-hour floor) have elapsed since `requested_at`. Call `get_next_sweep_at()` for the earliest executable timestamp.
12. **Why does `execute_sweep` return `InsufficientFreeFunds` (18)?** The request exceeds `balance - CreditedTotal - VestingReserved`. See [sweep mechanism](for-maintainers.md#the-sweep-mechanism).
13. **Can the admin retire or cancel a cycle?** Not in the current release; a corrected distribution is posted as a new cycle. See [if you miss the window](protocol-mechanics.md#the-challenge-window).
14. **What is the release process?** Contract upgrades follow the [upgrade guide](upgrades.md); the [developer guide](developer-guide.md#deployment) covers building, deploying and verifying the wasm.
15. **Where is the admin key runbook?** The admin and oracle key rules are in [for maintainers](for-maintainers.md); see also [SECURITY.md](../SECURITY.md) for the threat model.

## Integrators

16. **How do I read claim eligibility in one call?** Use the read-only views in the [contract reference](contract-reference.md#public-functions).
17. **Which event topics are frozen?** All event topic names in the [contract reference](contract-reference.md#public-functions). See the [event schema](contract-reference.md#event-schema-for-indexers).
18. **How is a leaf hash built?** `sha256(contributor.to_xdr(env) ++ amount.to_xdr(env))` with sorted-pair siblings. See [CONTRIBUTING.md](../CONTRIBUTING.md#merkle-leaf-format--frozen).
19. **What is the claim deadline?** `posted_at + get_challenge_window_secs()` (86,400 by default). See `get_cycle_info`.
20. **Can I compute payout shares off-chain?** Yes: `share = amount * bps / 10_000`, truncated per recipient. See [fixed splits](protocol-mechanics.md#worked-example-fixed-splits-and-dust).
21. **How much vesting is left?** Call `get_vesting_remaining(contributor)`: it returns `total - claimed`, floored at zero, and `0` when there is no schedule. `get_fixed_share(recipient)` returns a recipient's basis points (`None` when unconfigured or absent), and `get_admin()` / `get_oracle()` return the stored keys. See [contract functions](contract-reference.md#public-functions).
