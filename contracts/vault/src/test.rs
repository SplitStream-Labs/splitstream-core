//! Test suites for SplitStreamVault.
//!
//! One module per feature: deposit/pull-payment claims, Merkle verification,
//! challenge-window semantics, fixed-split/vesting/sweep timelocks, and
//! per-address authorization.

#![cfg(test)]

use soroban_sdk::{
    testutils::{
        storage::Instance as _, Address as _, Events as _, Ledger as _, MockAuth, MockAuthInvoke,
    },
    token, vec, Address, BytesN, Env, IntoVal, Symbol, Val, Vec,
};

use crate::errors::SplitStreamError;
use crate::merkle::{hash_pair, leaf_hash, verify_proof};
use crate::sweep::SWEEP_TIMELOCK_SECS;
use crate::types::{CHALLENGE_WINDOW_SECS, EVENT_DEPOSIT};
use crate::{SplitStreamVault, SplitStreamVaultClient};

/// Test fixture: an initialized vault backed by a mintable SAC.
///
/// Clients are constructed on demand (they borrow the `Env`), so the fixture
/// only holds addresses.
struct TestEnv {
    env: Env,
    admin: Address,
    oracle: Address,
    token: Address,
    contract_id: Address,
}

fn setup() -> TestEnv {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let oracle = Address::generate(&env);
    let token_contract = env.register_stellar_asset_contract_v2(admin.clone());
    let token = token_contract.address();
    let contract_id = env.register(SplitStreamVault, ());
    SplitStreamVaultClient::new(&env, &contract_id).initialize(&admin, &oracle, &token);
    TestEnv {
        env,
        admin,
        oracle,
        token,
        contract_id,
    }
}

impl TestEnv {
    fn client(&self) -> SplitStreamVaultClient<'_> {
        SplitStreamVaultClient::new(&self.env, &self.contract_id)
    }

    fn sac(&self) -> token::StellarAssetClient<'_> {
        token::StellarAssetClient::new(&self.env, &self.token)
    }

    fn token_balance(&self, addr: &Address) -> i128 {
        token::TokenClient::new(&self.env, &self.token).balance(addr)
    }
}

/// Build a balanced Merkle tree over manifest entries using the same
/// sorted-pair convention as the verifier, returning the root and per-entry
/// bottom-up proofs. `entries` must be a power-of-two count.
pub(crate) fn build_manifest(
    env: &Env,
    entries: &[(Address, i128)],
) -> (BytesN<32>, std::vec::Vec<(Address, i128, Vec<BytesN<32>>)>) {
    let mut leaves: std::vec::Vec<(Address, i128, BytesN<32>)> = entries
        .iter()
        .map(|(addr, amt)| (addr.clone(), *amt, leaf_hash(env, addr, *amt)))
        .collect();
    leaves.sort_by(|a, b| a.2.cmp(&b.2));
    let n = leaves.len();
    assert!(
        n.is_power_of_two(),
        "test manifests use power-of-two leaves"
    );

    // Heap-style tree array: unused index 0, internal nodes at [1, n),
    // leaves at [n, 2n).
    let mut tree: std::vec::Vec<BytesN<32>> = std::vec::Vec::with_capacity(2 * n);
    tree.push(leaf_hash(env, &Address::generate(env), 0)); // unused index 0
    for _ in 1..n {
        tree.push(leaf_hash(env, &Address::generate(env), 0)); // internal [1, n)
    }
    for leaf in &leaves {
        tree.push(leaf.2.clone());
    }
    for i in (1..n).rev() {
        let (a, b) = (tree[2 * i].clone(), tree[2 * i + 1].clone());
        tree[i] = hash_pair(env, &a, &b);
    }
    let root = tree[1].clone();

    let mut result = std::vec::Vec::new();
    for (idx, (addr, amt, _)) in leaves.iter().enumerate() {
        let mut proof = std::vec::Vec::new();
        let mut node = n + idx;
        while node > 1 {
            let sibling = if node.is_multiple_of(2) {
                tree[node + 1].clone()
            } else {
                tree[node - 1].clone()
            };
            proof.push(sibling);
            node /= 2;
        }
        let mut proof_vec = Vec::new(env);
        for p in &proof {
            proof_vec.push_back(p.clone());
        }
        result.push((addr.clone(), *amt, proof_vec));
    }
    (root, result)
}

/// Look up the proof for a specific contributor.
pub(crate) fn proof_for<'a>(
    claims: &'a [(Address, i128, Vec<BytesN<32>>)],
    addr: &Address,
) -> &'a Vec<BytesN<32>> {
    claims
        .iter()
        .find(|(a, _, _)| a == addr)
        .map(|(_, _, p)| p)
        .expect("contributor present in manifest")
}

/// Mint tokens and deposit them into the vault.
fn fund_vault(t: &TestEnv, amount: i128) {
    t.sac().mint(&t.admin, &amount);
    t.client().deposit(&t.admin, &amount);
}
mod deposit_claims {
    use super::*;

    #[test]
    fn deposit_transfers_tokens_and_emits_event() {
        let t = setup();
        t.sac().mint(&t.admin, &10_000);
        t.client().deposit(&t.admin, &1_000);

        // Read events before any further invocation, since `events().all()`
        // only reports the last contract call, and filter to this contract
        // (the token's inner `transfer` event is also emitted).
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_DEPOSIT),
                        t.admin.clone(),
                        1_000_i128
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );

        assert_eq!(t.token_balance(&t.contract_id), 1_000);
    }

    #[test]
    fn deposit_rejects_zero_or_negative_amounts() {
        let t = setup();
        assert_eq!(
            t.client().try_deposit(&t.admin, &0),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
        assert_eq!(
            t.client().try_deposit(&t.admin, &-5),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
    }

    #[test]
    fn initialize_rejects_second_call() {
        let t = setup();
        assert_eq!(
            t.client().try_initialize(&t.admin, &t.oracle, &t.token),
            Err(Ok(SplitStreamError::AlreadyInitialized))
        );
    }

    #[test]
    fn claim_credits_balance_and_withdraw_pays_out() {
        let t = setup();
        fund_vault(&t, 10_000);

        let (root, claims) =
            build_manifest(&t.env, &[(t.admin.clone(), 400), (t.oracle.clone(), 600)]);
        t.client().post_cycle_root(&1, &root, &1_000);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        t.client()
            .credit_claim(&t.admin, &1, &400, proof_for(&claims, &t.admin));
        assert_eq!(t.client().get_balance(&t.admin), 400);

        t.client().withdraw(&t.admin);
        assert_eq!(t.client().get_balance(&t.admin), 0);
        assert_eq!(t.token_balance(&t.admin), 400);
    }

    #[test]
    fn withdraw_rejects_empty_balance() {
        let t = setup();
        assert_eq!(
            t.client().try_withdraw(&t.admin),
            Err(Ok(SplitStreamError::InsufficientBalance))
        );
    }

    #[test]
    fn claim_rejects_double_claim() {
        let t = setup();
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        t.client().post_cycle_root(&1, &root, &100);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);
        t.client()
            .credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin));
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::AlreadyClaimed))
        );
        assert!(t.client().has_claimed(&1, &t.admin));
    }

    #[test]
    fn claim_rejects_unknown_cycle_and_bad_proof() {
        let t = setup();
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        t.client().post_cycle_root(&1, &root, &100);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &99, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::CycleNotFound))
        );
        let wrong = vec![&t.env, BytesN::from_array(&t.env, &[0xAB; 32])];
        assert_eq!(
            t.client().try_credit_claim(&t.admin, &1, &100, &wrong),
            Err(Ok(SplitStreamError::InvalidProof))
        );
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &101, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::InvalidProof))
        );
    }
}
mod merkle_tests {
    use super::*;

    #[test]
    fn leaf_hash_is_deterministic_and_distinct() {
        let env = Env::default();
        let a = Address::generate(&env);
        let b = Address::generate(&env);
        let h1 = leaf_hash(&env, &a, 100);
        assert_eq!(h1, leaf_hash(&env, &a, 100));
        assert_ne!(h1, leaf_hash(&env, &a, 101));
        assert_ne!(h1, leaf_hash(&env, &b, 100));
    }

    #[test]
    fn proof_verifies_for_every_leaf_including_right_sided() {
        let env = Env::default();
        let a = Address::generate(&env);
        let b = Address::generate(&env);
        let c = Address::generate(&env);
        let d = Address::generate(&env);
        let (root, claims) = build_manifest(&env, &[(a, 100), (b, 200), (c, 300), (d, 400)]);
        for (addr, amt, proof) in &claims {
            let leaf = leaf_hash(&env, addr, *amt);
            assert!(verify_proof(&env, &leaf, proof, &root), "leaf {:?}", addr);
        }
    }

    #[test]
    fn tampered_proofs_are_rejected() {
        let env = Env::default();
        let a = Address::generate(&env);
        let b = Address::generate(&env);
        let (root, claims) = build_manifest(&env, &[(a.clone(), 100), (b.clone(), 200)]);
        let proof_a = proof_for(&claims, &a);

        // Wrong amount produces a leaf that does not verify.
        let wrong_leaf = leaf_hash(&env, &a, 101);
        assert!(!verify_proof(&env, &wrong_leaf, proof_a, &root));

        // Swapping in the sibling of another leaf fails.
        let proof_b = proof_for(&claims, &b);
        let leaf_a = leaf_hash(&env, &a, 100);
        assert!(!verify_proof(&env, &leaf_a, proof_b, &root));

        // An arbitrary root rejects every proof.
        let fake_root = BytesN::from_array(&env, &[0x42; 32]);
        assert!(!verify_proof(&env, &leaf_a, proof_a, &fake_root));
    }

    #[test]
    fn single_leaf_manifest_root_is_the_leaf() {
        let env = Env::default();
        let a = Address::generate(&env);
        let (root, claims) = build_manifest(&env, &[(a.clone(), 100)]);
        assert_eq!(root, leaf_hash(&env, &a, 100));
        assert!(claims[0].2.is_empty());
    }
}
mod challenge_window {
    use super::*;

    #[test]
    fn claim_rejected_until_window_elapses() {
        let t = setup();
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().post_cycle_root(&1, &root, &100);

        // Window boundary is inclusive: 86_399s after posting is still closed.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS - 1);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );

        // Exactly at 86_400s claims open.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS);
        t.client()
            .credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin));
        assert_eq!(t.client().get_balance(&t.admin), 100);
    }

    #[test]
    fn replace_within_window_overrides_root_and_keeps_posted_at() {
        let t = setup();
        let (root1, claims1) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        let (root2, claims2) = build_manifest(&t.env, &[(t.admin.clone(), 200)]);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().post_cycle_root(&1, &root1, &100);

        t.client().challenge_and_replace_root(&1, &root2, &200);

        let info = t.client().get_cycle_info(&1).unwrap();
        assert_eq!(info.root, root2);
        assert_eq!(info.total_amount, 200);
        assert!(info.replaced);
        assert!(!info.claims_started);
        // The dispute window does not restart on replacement.
        assert_eq!(info.posted_at, 1_000_000);

        // Claims must now prove against the NEW root.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims1, &t.admin)),
            Err(Ok(SplitStreamError::InvalidProof))
        );
        t.client()
            .credit_claim(&t.admin, &1, &200, proof_for(&claims2, &t.admin));
        assert_eq!(t.client().get_balance(&t.admin), 200);
    }

    #[test]
    fn replacement_rejected_after_claims_started() {
        let t = setup();
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().post_cycle_root(&1, &root, &100);
        t.env
            .ledger()
            .set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS);
        t.client()
            .credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin));

        let (root2, _) = build_manifest(&t.env, &[(t.admin.clone(), 200)]);
        // claims_started takes precedence even though the window has also closed.
        assert_eq!(
            t.client().try_challenge_and_replace_root(&1, &root2, &200),
            Err(Ok(SplitStreamError::ClaimsAlreadyStarted))
        );
    }

    #[test]
    fn replacement_rejected_after_window_closes() {
        let t = setup();
        let (root, _) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        t.client().post_cycle_root(&1, &root, &100);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);
        let (root2, _) = build_manifest(&t.env, &[(t.admin.clone(), 200)]);
        assert_eq!(
            t.client().try_challenge_and_replace_root(&1, &root2, &200),
            Err(Ok(SplitStreamError::ChallengeWindowClosed))
        );
    }

    #[test]
    fn second_replacement_rejected() {
        let t = setup();
        let (root1, _) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        let (root2, _) = build_manifest(&t.env, &[(t.admin.clone(), 200)]);
        let (root3, _) = build_manifest(&t.env, &[(t.admin.clone(), 300)]);
        t.client().post_cycle_root(&1, &root1, &100);
        t.client().challenge_and_replace_root(&1, &root2, &200);
        assert_eq!(
            t.client().try_challenge_and_replace_root(&1, &root3, &300),
            Err(Ok(SplitStreamError::RootAlreadyReplaced))
        );
    }

    #[test]
    fn replacement_rejected_for_unknown_cycle() {
        let t = setup();
        let (root, _) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        assert_eq!(
            t.client().try_challenge_and_replace_root(&42, &root, &100),
            Err(Ok(SplitStreamError::CycleNotFound))
        );
    }
}
mod fixed_vesting_sweep {
    use super::*;

    #[test]
    fn fixed_shares_must_sum_to_10000() {
        let t = setup();
        let bad = vec![
            &t.env,
            (t.admin.clone(), 9_998_u32),
            (t.oracle.clone(), 1_u32),
        ];
        assert_eq!(
            t.client().try_configure_fixed_shares(&bad),
            Err(Ok(SplitStreamError::InvalidShareTotal))
        );
        let bad = vec![
            &t.env,
            (t.admin.clone(), 5_000_u32),
            (t.oracle.clone(), 5_001_u32),
        ];
        assert_eq!(
            t.client().try_configure_fixed_shares(&bad),
            Err(Ok(SplitStreamError::InvalidShareTotal))
        );

        let good = vec![
            &t.env,
            (t.admin.clone(), 5_000_u32),
            (t.oracle.clone(), 5_000_u32),
        ];
        t.client().configure_fixed_shares(&good);
        assert_eq!(t.client().get_fixed_shares(), good);
    }

    #[test]
    fn distribute_fixed_credits_basis_point_shares() {
        let t = setup();
        let shares = vec![
            &t.env,
            (t.admin.clone(), 5_000_u32),
            (t.oracle.clone(), 3_000_u32),
            (t.contract_id.clone(), 2_000_u32),
        ];
        t.client().configure_fixed_shares(&shares);
        t.client().distribute_fixed(&1_000);
        assert_eq!(t.client().get_balance(&t.admin), 500);
        assert_eq!(t.client().get_balance(&t.oracle), 300);
        assert_eq!(t.client().get_balance(&t.contract_id), 200);

        // Rounding truncates toward zero per recipient (integer math only).
        t.client().distribute_fixed(&9);
        assert_eq!(t.client().get_balance(&t.admin), 504);
        assert_eq!(t.client().get_balance(&t.oracle), 302);
        assert_eq!(t.client().get_balance(&t.contract_id), 201);
    }

    #[test]
    fn distribute_fixed_rejects_nonpositive_amount() {
        let t = setup();
        assert_eq!(
            t.client().try_distribute_fixed(&0),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
        // The admin twin shares the same validation (same internal body).
        assert_eq!(
            t.client().try_admin_distribute_fixed(&0),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
    }

    #[test]
    fn admin_distribute_fixed_credits_basis_point_shares() {
        let t = setup();
        let shares = vec![
            &t.env,
            (t.admin.clone(), 5_000_u32),
            (t.oracle.clone(), 3_000_u32),
            (t.contract_id.clone(), 2_000_u32),
        ];
        t.client().configure_fixed_shares(&shares);
        t.client().admin_distribute_fixed(&1_000);
        assert_eq!(t.client().get_balance(&t.admin), 500);
        assert_eq!(t.client().get_balance(&t.oracle), 300);
        assert_eq!(t.client().get_balance(&t.contract_id), 200);

        // Rounding truncates toward zero per recipient (integer math only),
        // exactly as on the oracle path.
        t.client().admin_distribute_fixed(&9);
        assert_eq!(t.client().get_balance(&t.admin), 504);
        assert_eq!(t.client().get_balance(&t.oracle), 302);
        assert_eq!(t.client().get_balance(&t.contract_id), 201);
    }

    #[test]
    fn distributed_balances_withdraw_after_funding() {
        let t = setup();
        fund_vault(&t, 10_000); // admin deposits their entire minted balance
        let shares = vec![&t.env, (t.admin.clone(), 10_000_u32)];
        t.client().configure_fixed_shares(&shares);
        t.client().distribute_fixed(&2_000);
        t.client().withdraw(&t.admin);
        // The 10_000 deposit went to the vault; the 2_000 distribution is
        // what comes back out on withdrawal.
        assert_eq!(t.token_balance(&t.admin), 2_000);
        assert_eq!(t.token_balance(&t.contract_id), 8_000);
    }

    #[test]
    fn vesting_releases_linearly_and_transfers_directly() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.env.ledger().set_sequence_number(100);
        t.client().create_vesting(&t.admin, &1_000, &100);

        // No elapsed time yet — legitimate no-op returning 0.
        assert_eq!(t.client().claim_vested(&t.admin), 0);

        t.env.ledger().set_sequence_number(150); // 50% elapsed
        assert_eq!(t.client().claim_vested(&t.admin), 500);
        assert_eq!(t.token_balance(&t.admin), 500);

        // Nothing new until more time passes.
        assert_eq!(t.client().claim_vested(&t.admin), 0);

        t.env.ledger().set_sequence_number(200); // 100% elapsed (capped)
        assert_eq!(t.client().claim_vested(&t.admin), 500);
        assert_eq!(t.client().claim_vested(&t.admin), 0);
        assert_eq!(t.token_balance(&t.admin), 1_000);
    }

    #[test]
    fn vesting_recreate_preserves_claimed() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.env.ledger().set_sequence_number(100);
        t.client().create_vesting(&t.admin, &1_000, &100);
        t.env.ledger().set_sequence_number(150);
        assert_eq!(t.client().claim_vested(&t.admin), 500);

        // Admin re-creates the schedule with a larger total — claimed survives.
        t.env.ledger().set_sequence_number(200);
        t.client().create_vesting(&t.admin, &2_000, &100);
        // 2_000 * 0 / 100 = 0 vested so far in the new schedule; 0 < 500 claimed.
        assert_eq!(t.client().claim_vested(&t.admin), 0);
        t.env.ledger().set_sequence_number(225); // 25% of new schedule = 500
        assert_eq!(t.client().claim_vested(&t.admin), 0);
        t.env.ledger().set_sequence_number(300); // fully vested = 2_000
        assert_eq!(t.client().claim_vested(&t.admin), 1_500);
    }

    #[test]
    fn vesting_rejects_invalid_params_and_missing_schedule() {
        let t = setup();
        assert_eq!(
            t.client().try_create_vesting(&t.admin, &0, &100),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
        assert_eq!(
            t.client().try_create_vesting(&t.admin, &100, &0),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
        assert_eq!(
            t.client().try_claim_vested(&t.admin),
            Err(Ok(SplitStreamError::NoVestingSchedule))
        );
    }

    #[test]
    fn claim_vested_reports_no_vesting_schedule_for_unknown_contributor() {
        let t = setup();
        let stranger = Address::generate(&t.env);
        assert_eq!(
            t.client().try_claim_vested(&stranger),
            Err(Ok(SplitStreamError::NoVestingSchedule))
        );
    }

    #[test]
    fn sweep_timelock_enforced_in_seconds() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().request_sweep(&t.oracle, &2_500);

        // One second before the timelock elapses it is still locked.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS - 1);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );

        // Exactly at 72h the sweep executes and clears.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 2_500);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::NoSweepPending))
        );
    }

    #[test]
    fn sweep_request_overwrite_restarts_timelock() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().request_sweep(&t.oracle, &1_000);
        // Overwrite with a different destination/amount.
        t.env.ledger().set_timestamp(1_000_000 + 10);
        t.client().request_sweep(&t.admin, &2_000);

        // The old request's timelock does not apply to the new one.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );
        t.env
            .ledger()
            .set_timestamp(1_000_000 + 10 + SWEEP_TIMELOCK_SECS);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.admin), 2_000);
    }

    #[test]
    fn sweep_cancel_is_idempotent_and_clears_request() {
        let t = setup();
        t.client().request_sweep(&t.oracle, &100);
        t.client().cancel_sweep();
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::NoSweepPending))
        );
        // Cancelling again with nothing pending is a no-op, not an error.
        t.client().cancel_sweep();
    }

    #[test]
    fn vesting_recreate_below_claimed_is_rejected() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.env.ledger().set_sequence_number(100);
        t.client().create_vesting(&t.admin, &1_000, &100);
        t.env.ledger().set_sequence_number(300); // fully vested
        assert_eq!(t.client().claim_vested(&t.admin), 1_000);

        // Dropping the total below what was already paid out would make
        // `total - claimed` negative and corrupt the liability accounting.
        assert_eq!(
            t.client().try_create_vesting(&t.admin, &500, &100),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
        // Equal to claimed is allowed and leaves nothing outstanding.
        t.env.ledger().set_sequence_number(400);
        t.client().create_vesting(&t.admin, &1_000, &100);
        assert_eq!(t.client().claim_vested(&t.admin), 0);
        assert_eq!(t.client().get_vesting_reserved(), 0);
    }

    #[test]
    fn sweep_rejects_nonpositive_amount() {
        let t = setup();
        assert_eq!(
            t.client().try_request_sweep(&t.oracle, &0),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
    }
}
mod solvency {
    use super::*;

    #[test]
    fn credited_balances_are_reserved_against_sweeps() {
        let t = setup();
        fund_vault(&t, 10_000);
        let shares = vec![&t.env, (t.admin.clone(), 10_000_u32)];
        t.client().configure_fixed_shares(&shares);
        t.client().distribute_fixed(&1_000);

        assert_eq!(t.client().get_total_credited(), 1_000);
        assert_eq!(t.client().get_vesting_reserved(), 0);
        assert_eq!(t.client().get_available_funds(), 9_000);

        t.client().request_sweep(&t.oracle, &9_001);
        t.env.ledger().set_timestamp(SWEEP_TIMELOCK_SECS);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::InsufficientFreeFunds))
        );

        // The contributor's credited balance still withdraws in full.
        t.client().withdraw(&t.admin);
        assert_eq!(t.token_balance(&t.admin), 1_000);
        assert_eq!(t.client().get_total_credited(), 0);

        // Now that nothing is owed, the balance is free again.
        t.client().request_sweep(&t.oracle, &9_000);
        t.env.ledger().set_timestamp(2 * SWEEP_TIMELOCK_SECS);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 9_000);
    }

    #[test]
    fn vesting_liability_is_reserved_against_sweeps() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.env.ledger().set_sequence_number(100);
        t.client().create_vesting(&t.admin, &4_000, &100);

        // Nothing has vested, so the whole schedule is still a liability.
        assert_eq!(t.client().get_vesting_reserved(), 4_000);
        assert_eq!(t.client().get_available_funds(), 6_000);

        t.client().request_sweep(&t.oracle, &6_001);
        t.env.ledger().set_timestamp(SWEEP_TIMELOCK_SECS);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::InsufficientFreeFunds))
        );

        // Half vests: the liability halves and that half becomes free.
        t.env.ledger().set_sequence_number(150);
        assert_eq!(t.client().claim_vested(&t.admin), 2_000);
        assert_eq!(t.client().get_vesting_reserved(), 2_000);
        assert_eq!(t.client().get_available_funds(), 6_000);
    }

    #[test]
    fn claims_are_capped_at_the_posted_cycle_total() {
        let t = setup();
        fund_vault(&t, 10_000);
        let (root, claims) =
            build_manifest(&t.env, &[(t.admin.clone(), 100), (t.oracle.clone(), 200)]);
        // Post a total lower than the sum of the manifest's leaves.
        t.client().post_cycle_root(&1, &root, &250);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        t.client()
            .credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin));
        assert_eq!(
            t.client()
                .try_credit_claim(&t.oracle, &1, &200, proof_for(&claims, &t.oracle)),
            Err(Ok(SplitStreamError::CycleTotalExceeded))
        );
        assert_eq!(t.client().get_total_credited(), 100);
    }
}
mod auth {
    use super::*;

    fn auth_env() -> (Env, SplitStreamVaultClient<'static>, Address, Address) {
        let env = Env::default();
        let admin = Address::generate(&env);
        let oracle = Address::generate(&env);
        let token = Address::generate(&env);
        env.mock_all_auths();
        let contract_id = env.register(SplitStreamVault, ());
        let client = SplitStreamVaultClient::new(&env, &contract_id);
        client.initialize(&admin, &oracle, &token);
        (env, client, admin, oracle)
    }

    fn mock_one(
        env: &Env,
        contract_id: &Address,
        address: &Address,
        fn_name: &str,
        args: Vec<Val>,
    ) {
        env.mock_auths(&[MockAuth {
            address,
            invoke: &MockAuthInvoke {
                contract: contract_id,
                fn_name,
                args,
                sub_invokes: &[],
            },
        }]);
    }

    #[test]
    fn post_cycle_root_requires_oracle_not_admin() {
        let (env, client, admin, oracle) = auth_env();
        let root = BytesN::from_array(&env, &[0x11; 32]);
        let args: Vec<Val> = (1_u64, root.clone(), 1_000_i128).into_val(&env);
        let contract_id = client.address.clone();

        // Admin's auth must not authorize the oracle-gated function.
        mock_one(&env, &contract_id, &admin, "post_cycle_root", args.clone());
        assert!(client.try_post_cycle_root(&1, &root, &1_000).is_err());

        // Oracle's auth authorizes it.
        mock_one(&env, &contract_id, &oracle, "post_cycle_root", args);
        client.post_cycle_root(&1, &root, &1_000);
    }

    #[test]
    fn challenge_and_replace_requires_admin_not_oracle() {
        let (env, client, admin, oracle) = auth_env();
        let root = BytesN::from_array(&env, &[0x22; 32]);
        let contract_id = client.address.clone();
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "post_cycle_root",
            (1_u64, root.clone(), 1_000_i128).into_val(&env),
        );
        client.post_cycle_root(&1, &root, &1_000);

        let new_root = BytesN::from_array(&env, &[0x33; 32]);
        let args: Vec<Val> = (1_u64, new_root.clone(), 2_000_i128).into_val(&env);
        // Oracle cannot replace its own root.
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "challenge_and_replace_root",
            args.clone(),
        );
        assert!(client
            .try_challenge_and_replace_root(&1, &new_root, &2_000)
            .is_err());
        // Admin can.
        mock_one(
            &env,
            &contract_id,
            &admin,
            "challenge_and_replace_root",
            args,
        );
        client.challenge_and_replace_root(&1, &new_root, &2_000);
    }

    #[test]
    fn distribute_fixed_requires_oracle() {
        let (env, client, admin, oracle) = auth_env();
        let contract_id = client.address.clone();
        let shares = vec![&env, (admin.clone(), 10_000_u32)];
        mock_one(
            &env,
            &contract_id,
            &admin,
            "configure_fixed_shares",
            (shares.clone(),).into_val(&env),
        );
        client.configure_fixed_shares(&shares);

        let args: Vec<Val> = (1_000_i128,).into_val(&env);
        mock_one(&env, &contract_id, &admin, "distribute_fixed", args.clone());
        assert!(client.try_distribute_fixed(&1_000).is_err());
        mock_one(&env, &contract_id, &oracle, "distribute_fixed", args);
        client.distribute_fixed(&1_000);
    }

    #[test]
    fn admin_distribute_fixed_requires_admin_not_oracle() {
        let (env, client, admin, oracle) = auth_env();
        let contract_id = client.address.clone();
        let shares = vec![&env, (admin.clone(), 10_000_u32)];
        mock_one(
            &env,
            &contract_id,
            &admin,
            "configure_fixed_shares",
            (shares.clone(),).into_val(&env),
        );
        client.configure_fixed_shares(&shares);

        // Oracle's auth must not authorize the admin-gated function.
        let args: Vec<Val> = (1_000_i128,).into_val(&env);
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "admin_distribute_fixed",
            args.clone(),
        );
        assert!(client.try_admin_distribute_fixed(&1_000).is_err());

        // Admin's auth authorizes it.
        mock_one(&env, &contract_id, &admin, "admin_distribute_fixed", args);
        client.admin_distribute_fixed(&1_000);
        assert_eq!(client.get_balance(&admin), 1_000);
    }

    #[test]
    fn admin_gated_functions_reject_other_callers() {
        let (env, client, admin, oracle) = auth_env();
        let contract_id = client.address.clone();

        // configure_fixed_shares with oracle auth fails.
        let shares = vec![&env, (admin.clone(), 10_000_u32)];
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "configure_fixed_shares",
            (shares.clone(),).into_val(&env),
        );
        assert!(client.try_configure_fixed_shares(&shares).is_err());

        // request_sweep with oracle auth fails.
        let args: Vec<Val> = (admin.clone(), 100_i128).into_val(&env);
        mock_one(&env, &contract_id, &oracle, "request_sweep", args.clone());
        assert!(client.try_request_sweep(&admin, &100).is_err());

        // execute_sweep with oracle auth fails.
        mock_one(&env, &contract_id, &oracle, "execute_sweep", vec![&env]);
        assert!(client.try_execute_sweep().is_err());
    }

    #[test]
    fn credit_claim_requires_the_contributor() {
        let (env, client, admin, oracle) = auth_env();
        let contract_id = client.address.clone();
        let root = BytesN::from_array(&env, &[0x44; 32]);
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "post_cycle_root",
            (1_u64, root.clone(), 100_i128).into_val(&env),
        );
        client.post_cycle_root(&1, &root, &100);
        env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        let proof = vec![&env];
        // Oracle's auth cannot authorize a claim on the admin's behalf.
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "credit_claim",
            (admin.clone(), 1_u64, 100_i128, proof.clone()).into_val(&env),
        );
        assert!(client.try_credit_claim(&admin, &1, &100, &proof).is_err());

        // The contributor's own auth passes, and the empty proof then fails
        // verification — proving auth is checked first.
        mock_one(
            &env,
            &contract_id,
            &admin,
            "credit_claim",
            (admin.clone(), 1_u64, 100_i128, proof.clone()).into_val(&env),
        );
        assert_eq!(
            client.try_credit_claim(&admin, &1, &100, &proof),
            Err(Ok(SplitStreamError::InvalidProof))
        );
    }

    #[test]
    fn set_oracle_requires_admin_and_rotates_auth() {
        let (env, client, admin, old_oracle) = auth_env();
        let contract_id = client.address.clone();
        let new_oracle = Address::generate(&env);

        // The oracle cannot rotate itself: set_oracle is admin-gated.
        let args: Vec<Val> = (new_oracle.clone(),).into_val(&env);
        mock_one(&env, &contract_id, &old_oracle, "set_oracle", args.clone());
        assert!(client.try_set_oracle(&new_oracle).is_err());

        mock_one(&env, &contract_id, &admin, "set_oracle", args);
        client.set_oracle(&new_oracle);

        // Old oracle's post_cycle_root now fails auth.
        let root = BytesN::from_array(&env, &[0x11; 32]);
        let post_args: Vec<Val> = (1_u64, root.clone(), 1_000_i128).into_val(&env);
        mock_one(
            &env,
            &contract_id,
            &old_oracle,
            "post_cycle_root",
            post_args.clone(),
        );
        assert!(client.try_post_cycle_root(&1, &root, &1_000).is_err());

        // New oracle can post for an unposted cycle immediately.
        mock_one(
            &env,
            &contract_id,
            &new_oracle,
            "post_cycle_root",
            post_args,
        );
        client.post_cycle_root(&1, &root, &1_000);

        // distribute_fixed follows the rotated oracle key too.
        let shares = vec![&env, (admin.clone(), 10_000_u32)];
        mock_one(
            &env,
            &contract_id,
            &admin,
            "configure_fixed_shares",
            (shares.clone(),).into_val(&env),
        );
        client.configure_fixed_shares(&shares);

        let dist_args: Vec<Val> = (1_000_i128,).into_val(&env);
        mock_one(
            &env,
            &contract_id,
            &old_oracle,
            "distribute_fixed",
            dist_args.clone(),
        );
        assert!(client.try_distribute_fixed(&1_000).is_err());
        mock_one(
            &env,
            &contract_id,
            &new_oracle,
            "distribute_fixed",
            dist_args,
        );
        client.distribute_fixed(&1_000);
        assert_eq!(client.get_balance(&admin), 1_000);
    }

    #[test]
    fn admin_handover_is_two_step_and_auth_scoped() {
        let (env, client, admin, oracle) = auth_env();
        let contract_id = client.address.clone();
        let new_admin = Address::generate(&env);

        // Oracle cannot start a transfer.
        let args: Vec<Val> = (new_admin.clone(),).into_val(&env);
        mock_one(&env, &contract_id, &oracle, "transfer_admin", args.clone());
        assert!(client.try_transfer_admin(&new_admin).is_err());

        // Current admin starts the transfer.
        mock_one(&env, &contract_id, &admin, "transfer_admin", args);
        client.transfer_admin(&new_admin);

        // The pending admin cannot start a transfer: only the current admin can.
        let other = Address::generate(&env);
        let other_args: Vec<Val> = (other.clone(),).into_val(&env);
        mock_one(
            &env,
            &contract_id,
            &new_admin,
            "transfer_admin",
            other_args,
        );
        assert!(client.try_transfer_admin(&other).is_err());

        // Old admin still has powers until the accept call.
        let shares = vec![&env, (admin.clone(), 10_000_u32)];
        mock_one(
            &env,
            &contract_id,
            &admin,
            "configure_fixed_shares",
            (shares.clone(),).into_val(&env),
        );
        client.configure_fixed_shares(&shares);

        // accept_admin requires the pending admin's signature, not the old
        // admin's.
        mock_one(&env, &contract_id, &admin, "accept_admin", vec![&env]);
        assert!(client.try_accept_admin().is_err());

        mock_one(&env, &contract_id, &new_admin, "accept_admin", vec![&env]);
        client.accept_admin();

        // Pending entry is cleared: a second accept fails before any auth.
        assert_eq!(
            client.try_accept_admin(),
            Err(Ok(SplitStreamError::NoPendingAdmin))
        );

        // Old admin lost its powers; the new admin has them.
        mock_one(
            &env,
            &contract_id,
            &admin,
            "configure_fixed_shares",
            (shares.clone(),).into_val(&env),
        );
        assert!(client.try_configure_fixed_shares(&shares).is_err());
        mock_one(
            &env,
            &contract_id,
            &new_admin,
            "configure_fixed_shares",
            (shares.clone(),).into_val(&env),
        );
        client.configure_fixed_shares(&shares);
    }
}

mod admin_transfer {
    use super::*;
    use crate::storage::PERSISTENT_TTL_LEDGERS;
    use crate::types::{EVENT_ADMIN_TRANSFER_STARTED, EVENT_ADMIN_TRANSFERRED};
    use soroban_sdk::testutils::storage::Persistent as _;

    #[test]
    fn transfer_admin_emits_event_and_accept_swaps_admin() {
        let t = setup();
        let client = t.client();
        let new_admin = Address::generate(&t.env);
        t.env.ledger().set_timestamp(1_000_000);

        client.transfer_admin(&new_admin);

        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_ADMIN_TRANSFER_STARTED),
                        t.admin.clone(),
                        new_admin.clone(),
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );

        // Pending admin is persistent and its TTL is extended.
        let pending_ttl = t.env.as_contract(&t.contract_id, || {
            t.env
                .storage()
                .persistent()
                .get_ttl(&crate::storage::DataKey::PendingAdmin)
        });
        assert!(pending_ttl >= PERSISTENT_TTL_LEDGERS);
        let stored_pending = t.env.as_contract(&t.contract_id, || {
            crate::storage::get_pending_admin(&t.env)
        });
        assert_eq!(stored_pending, Some(new_admin.clone()));

        // Old admin keeps its powers until accept.
        t.env.ledger().set_timestamp(1_000_010);
        client.request_sweep(&t.oracle, &500);
        assert_eq!(client.get_sweep_request().unwrap().to, t.oracle);

        // The pending admin survives a substantial ledger jump.
        t.env.ledger().set_sequence_number(100_000);
        t.env.ledger().set_timestamp(1_000_010 + 100_000);
        client.accept_admin();

        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_ADMIN_TRANSFERRED),
                        t.admin.clone(),
                        new_admin.clone(),
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );

        let stored_admin =
            t.env
                .as_contract(&t.contract_id, || crate::storage::get_admin(&t.env).unwrap());
        assert_eq!(stored_admin, new_admin);
        let stored_pending_after = t.env.as_contract(&t.contract_id, || {
            crate::storage::get_pending_admin(&t.env)
        });
        assert_eq!(stored_pending_after, None);
    }

    #[test]
    fn second_transfer_overwrites_pending_admin() {
        let t = setup();
        let client = t.client();
        let first = Address::generate(&t.env);
        let second = Address::generate(&t.env);

        client.transfer_admin(&first);
        client.transfer_admin(&second);

        let stored = t
            .env
            .as_contract(&t.contract_id, || {
                crate::storage::get_pending_admin(&t.env)
            })
            .unwrap();
        assert_eq!(stored, second);

        client.accept_admin();
        let stored_admin =
            t.env
                .as_contract(&t.contract_id, || crate::storage::get_admin(&t.env).unwrap());
        assert_eq!(stored_admin, second);
        assert_eq!(
            t.client().try_accept_admin(),
            Err(Ok(SplitStreamError::NoPendingAdmin))
        );
    }

    #[test]
    fn accept_admin_without_pending_fails() {
        let t = setup();
        assert_eq!(
            t.client().try_accept_admin(),
            Err(Ok(SplitStreamError::NoPendingAdmin))
        );
    }
}

mod oracle_rotation {
    use super::*;
    use crate::types::EVENT_ORACLE_CHANGED;

    #[test]
    fn set_oracle_emits_event_and_keeps_existing_state() {
        let t = setup();
        fund_vault(&t, 10_000);
        let new_oracle = Address::generate(&t.env);

        // Seed existing cycle, balance and sweep state before rotating.
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 400)]);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().post_cycle_root(&1, &root, &400);
        t.env
            .ledger()
            .set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS);
        t.client()
            .credit_claim(&t.admin, &1, &400, proof_for(&claims, &t.admin));
        t.client().request_sweep(&t.oracle, &1_000);

        t.client().set_oracle(&new_oracle);

        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_ORACLE_CHANGED),
                        t.oracle.clone(),
                        new_oracle.clone(),
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );

        // Existing cycle, balance and sweep request are untouched.
        let cycle = t.client().get_cycle_info(&1).unwrap();
        assert_eq!(cycle.root, root);
        assert_eq!(cycle.total_amount, 400);
        assert!(cycle.claims_started);
        assert_eq!(t.client().get_balance(&t.admin), 400);
        let sweep = t.client().get_sweep_request().unwrap();
        assert_eq!(sweep.to, t.oracle);
        assert_eq!(sweep.amount, 1_000);

        // The new oracle can post an unposted cycle immediately.
        let root2 = BytesN::from_array(&t.env, &[0x55; 32]);
        t.client().post_cycle_root(&2, &root2, &100);
        assert_eq!(t.client().get_cycle_root(&2), Some(root2));
    }
}

mod contract_version {
    use super::*;
    use crate::types::{ContractVersion, CONTRACT_VERSION};

    /// Parse the `version = "x.y.z"` field from the crate's Cargo.toml.
    fn cargo_toml_version() -> ContractVersion {
        let manifest = include_str!("../Cargo.toml");
        let line = manifest
            .lines()
            .find(|l| l.trim_start().starts_with("version ="))
            .expect("Cargo.toml declares a package version");
        let raw = line
            .split('"')
            .nth(1)
            .expect("version is a quoted string");
        let mut parts = raw.split('.');
        ContractVersion {
            major: parts.next().expect("major").parse().expect("numeric major"),
            minor: parts.next().expect("minor").parse().expect("numeric minor"),
            patch: parts.next().expect("patch").parse().expect("numeric patch"),
        }
    }

    #[test]
    fn get_version_returns_the_contract_version_constant() {
        let t = setup();
        assert_eq!(t.client().get_version(), CONTRACT_VERSION);
    }

    #[test]
    fn get_version_matches_cargo_toml() {
        let t = setup();
        let expected = cargo_toml_version();
        // Fails if CONTRACT_VERSION / Cargo.toml drift apart.
        assert_eq!(CONTRACT_VERSION, expected);
        assert_eq!(t.client().get_version(), expected);
        assert_eq!(expected.major, 0);
        assert_eq!(expected.minor, 1);
        assert_eq!(expected.patch, 0);
    }

    #[test]
    fn get_version_is_read_only_and_needs_no_initialization() {
        let env = Env::default();
        let contract_id = env.register(SplitStreamVault, ());
        let fresh = SplitStreamVaultClient::new(&env, &contract_id);

        assert_eq!(fresh.get_version(), CONTRACT_VERSION);
        assert!(env
            .events()
            .all()
            .filter_by_contract(&contract_id)
            .events()
            .is_empty());
        // The view takes no Env, so it cannot read or write storage: the
        // uninitialized contract still has no admin entry.
        let initialized = env.as_contract(&contract_id, || crate::storage::is_initialized(&env));
        assert!(!initialized);
    }
}

mod sweep_request_view {
    use super::*;

    #[test]
    fn get_sweep_request_returns_none_then_pending_then_none() {
        let t = setup();
        let client = t.client();
        assert_eq!(client.get_sweep_request(), None);

        t.env.ledger().set_timestamp(1_000_000);
        client.request_sweep(&t.oracle, &2_500);

        let pending = client.get_sweep_request().unwrap();
        assert_eq!(pending.to, t.oracle);
        assert_eq!(pending.amount, 2_500);
        assert_eq!(pending.requested_at, 1_000_000);
        assert_eq!(pending.ready_at(), 1_000_000 + SWEEP_TIMELOCK_SECS);

        // Overwriting replaces the pending request and restarts the timelock;
        // ready_at is derived from the new requested_at.
        t.env.ledger().set_timestamp(1_000_010);
        client.request_sweep(&t.admin, &1_000);
        let pending = client.get_sweep_request().unwrap();
        assert_eq!(pending.to, t.admin);
        assert_eq!(pending.amount, 1_000);
        assert_eq!(pending.requested_at, 1_000_010);
        assert_eq!(pending.ready_at(), 1_000_010 + SWEEP_TIMELOCK_SECS);

        // Cancel clears the pending request.
        client.cancel_sweep();
        assert_eq!(client.get_sweep_request(), None);
    }

    #[test]
    fn get_sweep_request_is_none_after_execute() {
        let t = setup();
        fund_vault(&t, 10_000);
        let client = t.client();
        t.env.ledger().set_timestamp(1_000_000);
        client.request_sweep(&t.oracle, &2_500);
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS);
        client.execute_sweep();
        assert_eq!(client.get_sweep_request(), None);
    }

    #[test]
    fn get_sweep_request_is_read_only_and_emits_no_event() {
        let t = setup();
        let client = t.client();
        t.env.ledger().set_timestamp(1_000_000);
        client.request_sweep(&t.oracle, &2_500);

        let pending = client.get_sweep_request();
        assert!(pending.is_some());
        assert!(t
            .env
            .events()
            .all()
            .filter_by_contract(&t.contract_id)
            .events()
            .is_empty());
        // Repeated reads are stable and leave the stored request untouched.
        assert_eq!(client.get_sweep_request(), pending);

        // The view works on an uninitialized contract: it only reads storage.
        let env = Env::default();
        let contract_id = env.register(SplitStreamVault, ());
        let fresh = SplitStreamVaultClient::new(&env, &contract_id);
        assert_eq!(fresh.get_sweep_request(), None);
    }
}

mod cycle_root_and_ttl {
    use super::*;
    use crate::storage::INSTANCE_TTL_LEDGERS;

    #[test]
    fn get_cycle_root_returns_none_unposted_and_matches_info() {
        let t = setup();
        let client = t.client();
        assert_eq!(client.get_cycle_root(&1), None);

        let root = BytesN::from_array(&t.env, &[0x11; 32]);
        client.post_cycle_root(&1, &root, &1_000);
        assert_eq!(client.get_cycle_root(&1), Some(root.clone()));
        assert_eq!(client.get_cycle_info(&1).unwrap().root, root);

        let new_root = BytesN::from_array(&t.env, &[0x22; 32]);
        t.env.ledger().set_timestamp(10);
        client.challenge_and_replace_root(&1, &new_root, &2_000);
        assert_eq!(client.get_cycle_root(&1), Some(new_root.clone()));
        assert_eq!(client.get_cycle_info(&1).unwrap().root, new_root);
    }

    #[test]
    fn every_state_change_refreshes_the_instance_ttl() {
        let t = setup();
        let client = t.client();
        let ttl = || {
            t.env
                .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl())
        };
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        let new_oracle = Address::generate(&t.env);
        client.set_oracle(&new_oracle);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        fund_vault(&t, 10_000);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        let root = BytesN::from_array(&t.env, &[0x33; 32]);
        client.post_cycle_root(&7, &root, &100);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
        t.env.ledger().set_timestamp(1);
        client.challenge_and_replace_root(&7, &root, &100);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        let shares = vec![&t.env, (t.admin.clone(), 10_000_u32)];
        client.configure_fixed_shares(&shares);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
        client.distribute_fixed(&100);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        client.create_vesting(&t.admin, &100, &10);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
        client.claim_vested(&t.admin);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        client.request_sweep(&t.admin, &10);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
        client.cancel_sweep();
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        let contributor = Address::generate(&t.env);
        let manifest = [(contributor.clone(), 100_i128)];
        let (root2, entries) = build_manifest(&t.env, &manifest);
        client.post_cycle_root(&8, &root2, &100);
        t.env.ledger().set_timestamp(10 + CHALLENGE_WINDOW_SECS);
        let proof = proof_for(&entries, &contributor);
        client.credit_claim(&contributor, &8, &100, proof);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
        client.withdraw(&contributor);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        let handover = Address::generate(&t.env);
        client.transfer_admin(&handover);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
        client.accept_admin();
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
    }
}
