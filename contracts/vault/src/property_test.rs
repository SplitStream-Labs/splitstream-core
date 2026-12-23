//! Property-based tests for the two pieces of arithmetic the protocol trusts
//! most: Merkle proof verification and linear vesting.
//!
//! These are deterministic and dependency-free — a seeded xorshift generator
//! produces the cases, so a failure is reproducible from the seed printed in the
//! assertion message. They complement the example-based tests in `test.rs`:
//! those pin exact behaviour at specific boundaries, these sweep many random
//! shapes looking for an input class nobody thought to write down.

#![cfg(test)]

use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    token, Address, BytesN, Env, Vec,
};

use crate::merkle::{hash_pair, leaf_hash, verify_proof, MAX_PROOF_LEN};
use crate::test::build_manifest;
use crate::{SplitStreamError, SplitStreamVault, SplitStreamVaultClient};

/// Small deterministic PRNG (xorshift64). Not cryptographic — it only needs to
/// spread test inputs around reproducibly.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        // A zero state is a fixed point for xorshift, so never allow it.
        Rng(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// Uniform in `[lo, hi]`; panics if the range is empty.
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        assert!(lo <= hi);
        lo + self.next_u64() % (hi - lo + 1)
    }

    fn i128_range(&mut self, lo: i128, hi: i128) -> i128 {
        assert!(lo <= hi);
        let span = (hi - lo) as u128;
        lo + (u128::from(self.next_u64()) % (span + 1)) as i128
    }

    fn bytes32(&mut self, env: &Env) -> BytesN<32> {
        let mut out = [0u8; 32];
        for chunk in out.chunks_mut(8) {
            chunk.copy_from_slice(&self.next_u64().to_be_bytes());
        }
        BytesN::from_array(env, &out)
    }
}

/// Every leaf of a randomly shaped manifest must verify, and any perturbation
/// of the leaf or the proof must be rejected.
#[test]
fn merkle_proofs_hold_for_random_manifests() {
    let env = Env::default();
    let mut rng = Rng::new(0xC0FF_EE00_1234_5678);

    for case in 0..48u64 {
        // 1, 2, 4, 8, 16 or 32 leaves — the tree builder needs a power of two.
        let n = 1usize << rng.range(0, 5);
        let mut entries: std::vec::Vec<(Address, i128)> = std::vec::Vec::with_capacity(n);
        for _ in 0..n {
            entries.push((Address::generate(&env), rng.i128_range(1, 1_000_000_000)));
        }

        let (root, claims) = build_manifest(&env, &entries);
        assert_eq!(claims.len(), n, "case {case}");

        for (addr, amount, proof) in &claims {
            let leaf = leaf_hash(&env, addr, *amount);
            assert!(
                verify_proof(&env, &leaf, proof, &root),
                "case {case}: valid proof rejected for {addr:?}"
            );

            // A different amount must not verify against the same proof.
            let tampered = leaf_hash(&env, addr, amount + 1);
            assert!(
                !verify_proof(&env, &tampered, proof, &root),
                "case {case}: tampered amount accepted for {addr:?}"
            );

            // A proof whose sibling is replaced must not verify. Regenerate
            // until the substitute actually differs, since a 32-byte collision
            // would make the assertion meaningful in the wrong direction.
            if !proof.is_empty() {
                let mut bad: Vec<BytesN<32>> = Vec::new(&env);
                for (i, sibling) in proof.iter().enumerate() {
                    if i == 0 {
                        let mut replacement = rng.bytes32(&env);
                        while replacement == sibling {
                            replacement = rng.bytes32(&env);
                        }
                        bad.push_back(replacement);
                    } else {
                        bad.push_back(sibling);
                    }
                }
                assert!(
                    !verify_proof(&env, &leaf, &bad, &root),
                    "case {case}: tampered proof accepted for {addr:?}"
                );
            } else {
                // A single-leaf tree's root is the leaf itself.
                assert_eq!(root, leaf, "case {case}: single leaf root mismatch");
            }
        }
    }
}

/// A contributor's address must be bound to their amount: the leaf for one
/// contributor must not verify with another contributor's proof.
#[test]
fn merkle_proofs_do_not_transfer_between_contributors() {
    let env = Env::default();
    let mut rng = Rng::new(0xDEAD_BEEF_0BAD_F00D);

    for case in 0..24u64 {
        let n = 1usize << rng.range(1, 4); // at least two leaves
        let mut entries: std::vec::Vec<(Address, i128)> = std::vec::Vec::with_capacity(n);
        for _ in 0..n {
            entries.push((Address::generate(&env), rng.i128_range(1, 10_000)));
        }
        let (root, claims) = build_manifest(&env, &entries);

        let (addr_a, amount_a, _) = &claims[0];
        let (_, _, proof_b) = &claims[1];
        let leaf_a = leaf_hash(&env, addr_a, *amount_a);
        assert!(
            !verify_proof(&env, &leaf_a, proof_b, &root),
            "case {case}: another contributor's proof accepted"
        );
    }
}

/// Arbitrary proof bytes must never panic, and verification may succeed only
/// when the supplied root is exactly the result of folding the proof.
#[test]
fn merkle_verification_is_panic_free_for_seeded_arbitrary_proofs() {
    const SEED: u64 = 0x74_F022_5EED_0001;
    let env = Env::default();
    let mut rng = Rng::new(SEED);

    for case in 0..1_024u64 {
        let leaf = rng.bytes32(&env);
        let random_root = rng.bytes32(&env);
        let proof_len = rng.range(0, 64) as u32;
        let mut proof = Vec::new(&env);
        for index in 0..proof_len {
            let sibling = match case % 4 {
                0 => BytesN::from_array(&env, &[0; 32]),
                1 if index > 0 => proof.get(index - 1),
                _ => rng.bytes32(&env),
            };
            proof.push_back(sibling);
        }

        if proof_len > MAX_PROOF_LEN {
            assert!(
                !verify_proof(&env, &leaf, &proof, &random_root),
                "seed {SEED:#018x}, case {case}: proof length {proof_len} exceeded cap"
            );
            continue;
        }

        let expected_root = proof
            .iter()
            .fold(leaf.clone(), |hash, sibling| hash_pair(&env, &hash, &sibling));
        assert!(
            verify_proof(&env, &leaf, &proof, &expected_root),
            "seed {SEED:#018x}, case {case}: generated valid proof rejected"
        );
        assert_eq!(
            verify_proof(&env, &leaf, &proof, &random_root),
            expected_root == random_root,
            "seed {SEED:#018x}, case {case}: arbitrary root result mismatch"
        );
    }

    let leaf = BytesN::from_array(&env, &[0xA5; 32]);
    let empty_proof = Vec::new(&env);
    assert!(verify_proof(&env, &leaf, &empty_proof, &leaf));
}

/// Randomized timestamp advances must never permit root replacement at or
/// beyond the original post's challenge-window deadline.
#[test]
fn challenge_window_replacement_stays_closed_after_deadline() {
    const SEED: u64 = 0x75_F022_5EED_0001;
    const WINDOW: u64 = 86_400;
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let oracle = Address::generate(&env);
    let token = env.register_stellar_asset_contract_v2(admin.clone());
    let contract_id = env.register(SplitStreamVault, ());
    let client = SplitStreamVaultClient::new(&env, &contract_id);
    client.initialize(&admin, &oracle, &token.address(), &None);

    let mut rng = Rng::new(SEED);
    for case in 0..100u64 {
        let posted_at = 2_000_000 + case * (2 * WINDOW + 1);
        let root = rng.bytes32(&env);
        let replacement = rng.bytes32(&env);
        env.ledger().set_timestamp(posted_at);
        client.post_cycle_root(&case, &root, &100);

        let advance = rng.range(0, 2 * WINDOW);
        env.ledger().set_timestamp(posted_at + advance);
        let result = client.try_challenge_and_replace_root(&case, &replacement, &200);
        let info = client.get_cycle_info(&case).unwrap();
        assert_eq!(
            info.posted_at, posted_at,
            "seed {SEED:#018x}, case {case}: original post time changed"
        );

        if advance >= WINDOW {
            assert_eq!(
                result,
                Err(Ok(SplitStreamError::ChallengeWindowClosed)),
                "seed {SEED:#018x}, case {case}: replacement succeeded {advance}s after post"
            );
            assert!(
                !info.replaced,
                "seed {SEED:#018x}, case {case}: expired cycle was marked replaced"
            );
        } else {
            assert_eq!(
                result,
                Ok(()),
                "seed {SEED:#018x}, case {case}: in-window replacement failed"
            );
            assert!(
                info.replaced,
                "seed {SEED:#018x}, case {case}: successful replacement was not stored"
            );
        }
    }
}

/// Vesting must release monotonically, never exceed the schedule total, and
/// always follow `vested = floor(total * elapsed / duration)`.
#[test]
fn vesting_claims_follow_the_linear_schedule() {
    let mut rng = Rng::new(0x5EED_1234_ABCD_0001);

    for case in 0..24u64 {
        let env = Env::default();
        env.mock_all_auths();
        let admin = Address::generate(&env);
        let oracle = Address::generate(&env);
        let token = env.register_stellar_asset_contract_v2(admin.clone());
        let sac = token::StellarAssetClient::new(&env, &token.address());
        let vault_id = env.register(SplitStreamVault, ());
        let client = SplitStreamVaultClient::new(&env, &vault_id);
        client.initialize(&admin, &oracle, &token.address(), &None);

        let total = rng.i128_range(1, 1_000_000);
        let duration = rng.range(1, 400) as u32;
        let start: u32 = rng.range(1, 5_000) as u32;

        sac.mint(&admin, &total);
        client.deposit(&admin, &total);
        env.ledger().set_sequence_number(start);
        client.create_vesting(&admin, &total, &duration);

        let mut claimed_total: i128 = 0;

        // Walk a random, non-decreasing path through the schedule.
        let mut ledger = start;
        for step in 0..6 {
            ledger += rng.range(0, u64::from(duration) / 5 + 1) as u32;
            env.ledger().set_sequence_number(ledger);

            let claimed_now = client.claim_vested(&admin);
            assert!(claimed_now >= 0, "case {case} step {step}: negative claim");
            claimed_total += claimed_now;

            let elapsed = ledger.saturating_sub(start).min(duration);
            let expected_vested = total * i128::from(elapsed) / i128::from(duration);
            assert_eq!(
                claimed_total, expected_vested,
                "case {case} step {step}: cumulative claim diverged from the schedule \
                 (total={total}, duration={duration}, start={start}, ledger={ledger})"
            );

            let stored = client.get_vesting(&admin).expect("schedule exists");
            assert_eq!(stored.claimed, claimed_total, "case {case}: stored claimed");
            assert_eq!(
                client.get_vesting_reserved(),
                total - claimed_total,
                "case {case}: vesting liability drifted"
            );
        }

        // Jump past the end: the remainder must release exactly once.
        env.ledger().set_sequence_number(start + duration);
        let final_claim = client.claim_vested(&admin);
        claimed_total += final_claim;
        assert_eq!(
            claimed_total, total,
            "case {case}: full schedule not released"
        );
        assert_eq!(client.get_vesting_reserved(), 0);
        assert_eq!(
            client.claim_vested(&admin),
            0,
            "case {case}: double release"
        );
    }
}

/// Re-creating a schedule must never reduce the outstanding liability below
/// zero, and the vault's accounting identity must hold throughout:
/// `balance(vault) == available_funds + credited_total + vesting_reserved`.
#[test]
fn vesting_recreation_and_vault_accounting_stay_consistent() {
    let mut rng = Rng::new(0xABCD_0000_1111_2222);

    for case in 0..24u64 {
        let env = Env::default();
        env.mock_all_auths();
        let admin = Address::generate(&env);
        let oracle = Address::generate(&env);
        let token = env.register_stellar_asset_contract_v2(admin.clone());
        let sac = token::StellarAssetClient::new(&env, &token.address());
        let token_client = token::TokenClient::new(&env, &token.address());
        let vault_id = env.register(SplitStreamVault, ());
        let client = SplitStreamVaultClient::new(&env, &vault_id);
        client.initialize(&admin, &oracle, &token.address(), &None);

        let deposit = rng.i128_range(10_000, 1_000_000);
        sac.mint(&admin, &deposit);
        client.deposit(&admin, &deposit);

        env.ledger().set_sequence_number(1_000);
        let mut total = rng.i128_range(1, deposit);
        client.create_vesting(&admin, &total, &200);

        for step in 0..4u64 {
            // Advance, then sometimes claim.
            env.ledger()
                .set_sequence_number(1_000 + (step as u32 + 1) * 60);
            if rng.range(0, 1) == 1 {
                client.claim_vested(&admin);
            }

            let schedule = client.get_vesting(&admin).expect("schedule exists");
            assert!(schedule.claimed >= 0, "case {case}: negative claimed");
            assert!(
                schedule.claimed <= schedule.total,
                "case {case} step {step}: claimed {} exceeds total {}",
                schedule.claimed,
                schedule.total
            );

            // Re-create at or above the already-claimed amount. The zero-growth
            // case exercises the `total == claimed` boundary.
            let claimed = schedule.claimed;
            let headroom = deposit - claimed;
            let growth = if headroom == 0 {
                0
            } else {
                rng.i128_range(0, headroom)
            };
            total = claimed + growth;
            if total <= 0 {
                total = 1;
            }
            client.create_vesting(&admin, &total, &150);

            let schedule = client.get_vesting(&admin).expect("schedule exists");
            assert_eq!(schedule.total, total);
            assert_eq!(
                client.get_vesting_reserved(),
                total - schedule.claimed,
                "case {case} step {step}: liability != total - claimed"
            );

            // Accounting identity: what the vault holds equals what is free
            // plus everything it owes.
            let on_hand = token_client.balance(&vault_id);
            assert_eq!(
                on_hand,
                client.get_available_funds()
                    + client.get_total_credited()
                    + client.get_vesting_reserved(),
                "case {case} step {step}: vault accounting identity broken"
            );
        }
    }
}

/// A random fixed split: 1..=32 distinct recipients whose basis points sum to
/// exactly 10_000. Cut points are drawn independently, so zero-bps entries and
/// lopsided splits both occur.
fn random_shares(env: &Env, rng: &mut Rng) -> Vec<(Address, u32)> {
    let n = rng.range(1, u64::from(crate::fixed_split::MAX_FIXED_SHARES)) as usize;
    let mut cuts = std::vec::Vec::with_capacity(n + 1);
    cuts.push(0u32);
    for _ in 1..n {
        cuts.push(rng.range(0, 10_000) as u32);
    }
    cuts.push(10_000);
    cuts.sort_unstable();
    let mut shares = Vec::new(env);
    for w in cuts.windows(2) {
        shares.push_back((Address::generate(env), w[1] - w[0]));
    }
    shares
}

/// An amount from one of three bands, so tiny amounts (where truncation
/// dominates and most recipients get 0) are as common as large ones.
fn random_amount(rng: &mut Rng) -> i128 {
    match rng.range(0, 2) {
        0 => rng.i128_range(1, 100),
        1 => rng.i128_range(101, 1_000_000),
        _ => rng.i128_range(1_000_001, 1_000_000_000_000_000),
    }
}

/// Basis-point truncation dust (#2). For random splits summing to 10_000 and
/// random amounts, through `distribute_fixed` called by both the oracle and
/// the admin:
///
/// * each recipient is credited exactly `amount * bps / 10_000` (integer
///   math), so never more than that;
/// * `sum(credited) <= amount` and `sum(credited) + dust == amount`, with
///   `dust < recipients` (each truncation drops less than one unit);
/// * `get_total_credited` grows by exactly `sum(credited)` and the dust stays
///   in the vault as available (sweepable, not claimable) funds.
#[test]
fn fixed_split_truncation_dust_is_accounted_exactly() {
    let mut rng = Rng::new(0xD057_0000_B175_0002);

    for case in 0..48u64 {
        let env = Env::default();
        env.mock_all_auths();
        env.cost_estimate().budget().reset_unlimited();
        let admin = Address::generate(&env);
        let oracle = Address::generate(&env);
        let token = env.register_stellar_asset_contract_v2(admin.clone());
        let sac = token::StellarAssetClient::new(&env, &token.address());
        let vault_id = env.register(SplitStreamVault, ());
        let client = SplitStreamVaultClient::new(&env, &vault_id);
        client.initialize(&admin, &oracle, &token.address(), &None);

        let shares = random_shares(&env, &mut rng);
        client.configure_fixed_shares(&shares);
        let n = i128::from(shares.len());

        let mut expected_balances = std::vec![0i128; shares.len() as usize];
        let mut total_dust = 0i128;
        for round in 0..3u64 {
            let amount = random_amount(&mut rng);
            sac.mint(&admin, &amount);
            client.deposit(&admin, &amount);
            let credited_before = client.get_total_credited();
            let available_before = client.get_available_funds();

            let caller = if (case + round) % 2 == 0 {
                &oracle
            } else {
                &admin
            };
            client.distribute_fixed(caller, &amount);

            let mut sum = 0i128;
            for (i, (recipient, bps)) in shares.iter().enumerate() {
                let share = amount * i128::from(bps) / 10_000;
                expected_balances[i] += share;
                let balance = client.get_balance(&recipient);
                assert_eq!(
                    balance, expected_balances[i],
                    "case {case} round {round}: recipient {i} ({bps} bps) of amount {amount}"
                );
                sum += share;
            }
            let dust = amount - sum;
            total_dust += dust;
            let ctx = std::format!("case {case} round {round}: amount {amount}, {n} recipients");
            assert!(sum <= amount, "{ctx}: credited {sum} exceeds amount");
            assert_eq!(sum + dust, amount, "{ctx}");
            assert!((0..n).contains(&dust), "{ctx}: dust {dust} not below {n}");
            assert_eq!(
                client.get_total_credited() - credited_before,
                sum,
                "{ctx}: total credited drifted"
            );
            assert_eq!(
                client.get_available_funds() - available_before,
                dust - amount,
                "{ctx}: dust not retained as available funds"
            );
        }
        assert_eq!(client.get_available_funds(), total_dust, "case {case}");
    }
}

/// Amounts below the smallest share's break-even point credit nothing to that
/// share: with a 1-bps recipient, any amount under 10_000 gives it 0 and the
/// whole amount minus the other shares stays as dust.
#[test]
fn tiny_amounts_truncate_small_shares_to_zero() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let token = env.register_stellar_asset_contract_v2(admin.clone());
    let vault_id = env.register(SplitStreamVault, ());
    let client = SplitStreamVaultClient::new(&env, &vault_id);
    let oracle = Address::generate(&env);
    client.initialize(&admin, &oracle, &token.address(), &None);

    let small = Address::generate(&env);
    let large = Address::generate(&env);
    let mut shares = Vec::new(&env);
    shares.push_back((small.clone(), 1));
    shares.push_back((large.clone(), 9_999));
    client.configure_fixed_shares(&shares);

    for amount in [1i128, 2, 9_999, 10_000] {
        let before_small = client.get_balance(&small);
        let before_large = client.get_balance(&large);
        client.distribute_fixed(&oracle, &amount);
        let got_small = client.get_balance(&small) - before_small;
        let got_large = client.get_balance(&large) - before_large;
        assert_eq!(got_small, amount / 10_000, "amount {amount}");
        assert_eq!(got_large, amount * 9_999 / 10_000, "amount {amount}");
        assert!(amount - got_small - got_large < 2, "amount {amount}");
    }
}
