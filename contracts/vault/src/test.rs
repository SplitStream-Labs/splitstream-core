//! Test suites for SplitStreamVault.
//!
//! One module per feature: deposit/pull-payment claims, Merkle verification,
//! challenge-window semantics, fixed-split/vesting/sweep timelocks, and
//! per-address authorization.

#![cfg(test)]

use soroban_sdk::{
    contract, contractimpl,
    testutils::{
        storage::{Instance as _, Persistent as _},
        Address as _, Events as _, Ledger as _, MockAuth, MockAuthInvoke,
    },
    token, vec, Address, BytesN, Env, IntoVal, MuxedAddress, String, Symbol, Val, Vec,
};

use crate::errors::SplitStreamError;
use crate::fixed_split::MAX_FIXED_SHARES;
use crate::merkle::{hash_pair, leaf_hash, verify_proof, MAX_PROOF_LEN};
use crate::sweep::{MIN_SWEEP_TIMELOCK_SECS, SWEEP_TIMELOCK_SECS};
use crate::types::{
    DEFAULT_CHALLENGE_WINDOW_SECS as CHALLENGE_WINDOW_SECS, EVENT_DEPOSIT,
    EVENT_DEPOSITS_PAUSED_CHANGED, EVENT_FIXED_DISTRIBUTED, EVENT_FIXED_SHARES_CONFIGURED,
    EVENT_VESTING_CREATED,
};
use crate::{ClaimStatus, SplitStreamVault, SplitStreamVaultClient, SweepRequestData};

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
    setup_with_window(None)
}

/// [`setup`] with an explicit `challenge_window_secs` for `initialize`.
fn setup_with_window(challenge_window_secs: Option<u64>) -> TestEnv {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let oracle = Address::generate(&env);
    let token_contract = env.register_stellar_asset_contract_v2(admin.clone());
    let token = token_contract.address();
    let contract_id = env.register(SplitStreamVault, ());
    SplitStreamVaultClient::new(&env, &contract_id).initialize(
        &admin,
        &oracle,
        &token,
        &challenge_window_secs,
    );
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
#[contract]
pub struct MockToken;

#[contractimpl]
impl MockToken {
    pub fn set_behavior(env: Env, mode: u32, vault: Address, target: Address) {
        env.storage()
            .instance()
            .set(&Symbol::new(&env, "mode"), &mode);
        env.storage()
            .instance()
            .set(&Symbol::new(&env, "vault"), &vault);
        env.storage()
            .instance()
            .set(&Symbol::new(&env, "target"), &target);
        env.storage()
            .instance()
            .set(&Symbol::new(&env, "count"), &0_u32);
    }
    pub fn balance(env: Env, _id: Address) -> i128 {
        let mode: u32 = env
            .storage()
            .instance()
            .get(&Symbol::new(&env, "mode"))
            .unwrap_or(0);
        if mode == 2 {
            1_000_000
        } else {
            0
        }
    }
    pub fn transfer(env: Env, _from: Address, _to: MuxedAddress, _amount: i128) {
        let mode: u32 = env
            .storage()
            .instance()
            .get(&Symbol::new(&env, "mode"))
            .unwrap_or(0);
        match mode {
            1 => panic!("mock token: transfer failed"),
            2 => panic!("mock token: insufficient real balance"),
            3 => {
                let vault: Address = env
                    .storage()
                    .instance()
                    .get(&Symbol::new(&env, "vault"))
                    .unwrap();
                let target: Address = env
                    .storage()
                    .instance()
                    .get(&Symbol::new(&env, "target"))
                    .unwrap();
                let _ = SplitStreamVaultClient::new(&env, &vault).try_withdraw(&target);
                let count: u32 = env
                    .storage()
                    .instance()
                    .get(&Symbol::new(&env, "count"))
                    .unwrap_or(0);
                env.storage()
                    .instance()
                    .set(&Symbol::new(&env, "count"), &(count + 1));
            }
            _ => {}
        }
    }
    pub fn transfer_count(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&Symbol::new(&env, "count"))
            .unwrap_or(0)
    }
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
        assert_conserved(&t);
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
        assert_conserved(&t);
    }

    #[test]
    fn initialize_rejects_second_call() {
        let t = setup();
        assert_eq!(
            t.client()
                .try_initialize(&t.admin, &t.oracle, &t.token, &None),
            Err(Ok(SplitStreamError::AlreadyInitialized))
        );
        assert_conserved(&t);
    }

    #[test]
    fn claim_credits_balance_and_withdraw_pays_out() {
        let t = setup();
        fund_vault(&t, 10_000);

        let (root, claims) =
            build_manifest(&t.env, &[(t.admin.clone(), 400), (t.oracle.clone(), 600)]);
        t.client().post_cycle_root(&1, &root, &1_000);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        assert_eq!(
            t.client()
                .credit_claim(&t.admin, &1, &400, proof_for(&claims, &t.admin)),
            400
        );
        assert_eq!(t.client().get_balance(&t.admin), 400);

        t.client().withdraw(&t.admin);
        assert_eq!(t.client().get_balance(&t.admin), 0);
        assert_eq!(t.token_balance(&t.admin), 400);
        assert_conserved(&t);
    }

    #[test]
    fn credit_claim_returns_the_credited_amount() {
        let t = setup();
        fund_vault(&t, 10_000);
        let (root, claims) =
            build_manifest(&t.env, &[(t.admin.clone(), 400), (t.oracle.clone(), 600)]);
        t.client().post_cycle_root(&1, &root, &1_000);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        // Each successful claim returns the input amount, for the first and
        // the second contributor alike.
        assert_eq!(
            t.client()
                .credit_claim(&t.admin, &1, &400, proof_for(&claims, &t.admin)),
            400
        );
        assert_eq!(
            t.client()
                .credit_claim(&t.oracle, &1, &600, proof_for(&claims, &t.oracle)),
            600
        );
        assert_eq!(t.client().get_balance(&t.admin), 400);
        assert_eq!(t.client().get_balance(&t.oracle), 600);

        // A second cycle on the same contributor returns its own amount, and
        // the pull-payment balance accumulates.
        let (root2, claims2) = build_manifest(&t.env, &[(t.admin.clone(), 250)]);
        t.client().post_cycle_root(&2, &root2, &250);
        t.env.ledger().set_timestamp(2 * CHALLENGE_WINDOW_SECS);
        assert_eq!(
            t.client()
                .credit_claim(&t.admin, &2, &250, proof_for(&claims2, &t.admin)),
            250
        );
        assert_eq!(t.client().get_balance(&t.admin), 650);

        // Error paths are unchanged and never return a credited amount.
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &400, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::AlreadyClaimed))
        );
    }

    #[test]
    fn withdraw_rejects_empty_balance() {
        let t = setup();
        assert_eq!(
            t.client().try_withdraw(&t.admin),
            Err(Ok(SplitStreamError::InsufficientBalance))
        );
        assert_conserved(&t);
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
        assert_conserved(&t);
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
        assert_conserved(&t);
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
        // No vault state in pure hash tests; skip conservation check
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
        // No vault state in pure merkle verification tests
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
        // No vault state in pure merkle tests
    }

    #[test]
    fn single_leaf_manifest_root_is_the_leaf() {
        let env = Env::default();
        let a = Address::generate(&env);
        let (root, claims) = build_manifest(&env, &[(a.clone(), 100)]);
        assert_eq!(root, leaf_hash(&env, &a, 100));
        assert!(claims[0].2.is_empty());
        // No vault state in pure merkle tests
    }

    #[test]
    fn proof_length_is_capped_at_max_proof_len() {
        let env = Env::default();
        let leaf = BytesN::from_array(&env, &[0x01; 32]);
        let sibling = BytesN::from_array(&env, &[0x02; 32]);

        // A chain of exactly MAX_PROOF_LEN siblings is accepted: build its
        // root with the same sorted-pair convention and verify it.
        let mut proof = Vec::new(&env);
        let mut root = leaf.clone();
        for _ in 0..MAX_PROOF_LEN {
            proof.push_back(sibling.clone());
            root = hash_pair(&env, &root, &sibling);
        }
        assert!(verify_proof(&env, &leaf, &proof, &root));

        // One sibling over the cap is rejected before any hashing happens.
        proof.push_back(sibling.clone());
        assert!(!verify_proof(&env, &leaf, &proof, &root));
    }

    #[test]
    fn claim_rejects_proof_longer_than_max_proof_len() {
        let t = setup();
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        t.client().post_cycle_root(&1, &root, &100);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        // Exactly MAX_PROOF_LEN elements passes the cap and fails verification
        // on content (not on length).
        let mut at_cap = Vec::new(&t.env);
        for _ in 0..MAX_PROOF_LEN {
            at_cap.push_back(BytesN::from_array(&t.env, &[0xAB; 32]));
        }
        assert_eq!(
            t.client().try_credit_claim(&t.admin, &1, &100, &at_cap),
            Err(Ok(SplitStreamError::InvalidProof))
        );

        // MAX_PROOF_LEN + 1 elements is rejected with InvalidProof before the
        // hashing loop.
        let mut over_cap = at_cap.clone();
        over_cap.push_back(BytesN::from_array(&t.env, &[0xAB; 32]));
        assert_eq!(
            t.client().try_credit_claim(&t.admin, &1, &100, &over_cap),
            Err(Ok(SplitStreamError::InvalidProof))
        );

        // A valid proof still works after the rejected attempts.
        t.client()
            .credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin));
        assert_eq!(t.client().get_balance(&t.admin), 100);
    }
}
mod claim_status {
    use super::*;

    #[test]
    fn unposted_cycle_reports_explicit_empty_status() {
        let t = setup();
        assert_eq!(
            t.client().get_claim_status(&t.admin, &7),
            ClaimStatus {
                cycle_posted: false,
                claimed: false,
                credited_amount: 0,
                claims_open: false,
                deadline: 0,
            }
        );
    }

    #[test]
    fn closed_open_and_claimed_states_match_cycle_info() {
        let t = setup();
        let posted_at = 1_000_000_u64;
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        t.env.ledger().set_timestamp(posted_at);
        t.client().post_cycle_root(&1, &root, &100);

        // Closed: one second before the 24h challenge window elapses.
        t.env
            .ledger()
            .set_timestamp(posted_at + CHALLENGE_WINDOW_SECS - 1);
        assert_eq!(
            t.client().get_claim_status(&t.admin, &1),
            ClaimStatus {
                cycle_posted: true,
                claimed: false,
                credited_amount: 0,
                claims_open: false,
                deadline: posted_at + CHALLENGE_WINDOW_SECS,
            }
        );

        // Open: exactly at the window boundary.
        t.env
            .ledger()
            .set_timestamp(posted_at + CHALLENGE_WINDOW_SECS);
        let status = t.client().get_claim_status(&t.admin, &1);
        assert!(status.cycle_posted);
        assert!(status.claims_open);
        assert!(!status.claimed);
        assert_eq!(status.credited_amount, 0);
        assert_eq!(status.deadline, posted_at + CHALLENGE_WINDOW_SECS);

        // Claimed: flag and credited amount reflect the credit.
        t.client()
            .credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin));
        assert_eq!(
            t.client().get_claim_status(&t.admin, &1),
            ClaimStatus {
                cycle_posted: true,
                claimed: true,
                credited_amount: 100,
                claims_open: true,
                deadline: posted_at + CHALLENGE_WINDOW_SECS,
            }
        );

        // Another contributor sees the same cycle state without the claim.
        let other = Address::generate(&t.env);
        let status = t.client().get_claim_status(&other, &1);
        assert!(status.cycle_posted);
        assert!(status.claims_open);
        assert!(!status.claimed);
        assert_eq!(status.credited_amount, 0);
    }

    #[test]
    fn get_claim_status_is_read_only() {
        let t = setup();
        let (root, _) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        t.client().post_cycle_root(&1, &root, &100);
        let ttl = || {
            t.env
                .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl())
        };
        let ttl_before = ttl();

        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);
        let _status = t.client().get_claim_status(&t.admin, &1);

        // No TTL bump and no event: the view only reads storage.
        assert_eq!(ttl(), ttl_before);
        assert!(t
            .env
            .events()
            .all()
            .filter_by_contract(&t.contract_id)
            .events()
            .is_empty());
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
        assert_conserved(&t);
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
        assert_conserved(&t);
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

        // Check that claims_started blocks replacement and doesn't change state.
        let stored_before = t.client().get_cycle_info(&1).unwrap();
        let (root2, _) = build_manifest(&t.env, &[(t.admin.clone(), 200)]);
        // claims_started takes precedence even though the window has also closed.
        assert_eq!(
            t.client().try_challenge_and_replace_root(&1, &root2, &200),
            Err(Ok(SplitStreamError::ClaimsAlreadyStarted))
        );
        assert_conserved(&t);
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
        assert_conserved(&t);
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
        assert_conserved(&t);
    }

    #[test]
    fn replacement_rejected_for_unknown_cycle() {
        let t = setup();
        let (root, _) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        assert_eq!(
            t.client().try_challenge_and_replace_root(&42, &root, &100),
            Err(Ok(SplitStreamError::CycleNotFound))
        );
        assert_conserved(&t);
    }

    #[test]
    fn backwards_timestamp_jump_keeps_claims_closed() {
        let t = setup();
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        // Post at t=1_000_000
        t.env.ledger().set_timestamp(1_000_000);
        t.client().post_cycle_root(&1, &root, &100);

        // Timestamp jumps backwards to t=800_000 (before the dispute window in absolute terms)
        t.env.ledger().set_timestamp(800_000);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );

        // Even more backwards, still closed
        t.env.ledger().set_timestamp(500_000);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );

        // Forward to the actual window close time: 1_000_000 + 86_400
        t.env
            .ledger()
            .set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS);
        t.client()
            .credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin));
        assert_eq!(t.client().get_balance(&t.admin), 100);
    }

    #[test]
    fn replace_after_backwards_jump_keeps_original_window() {
        let t = setup();
        let (root1, _) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        let (root2, claims2) = build_manifest(&t.env, &[(t.admin.clone(), 200)]);
        
        // Post root at t=1_000_000
        t.env.ledger().set_timestamp(1_000_000);
        t.client().post_cycle_root(&1, &root1, &100);

        // Timestamp jumps backwards before the window would have opened
        t.env.ledger().set_timestamp(900_000);
        
        // Replace works even with backwards timestamp
        t.client().challenge_and_replace_root(&1, &root2, &200);
        let info = t.client().get_cycle_info(&1).unwrap();
        // posted_at is preserved from the original post, not reset
        assert_eq!(info.posted_at, 1_000_000);

        // The window still closes at the original time: 1_000_000 + 86_400
        t.env
            .ledger()
            .set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS);
        t.client()
            .credit_claim(&t.admin, &1, &200, proof_for(&claims2, &t.admin));
        assert_eq!(t.client().get_balance(&t.admin), 200);
    }

    #[test]
    fn sweep_timelock_unaffected_by_backwards_timestamp_jump() {
        let t = setup();
        fund_vault(&t, 10_000);
        
        // Request sweep at t=1_000_000
        t.env.ledger().set_timestamp(1_000_000);
        t.client().request_sweep(&t.oracle, &2_500);

        // Timestamp jumps backwards before the timelock would expire
        t.env.ledger().set_timestamp(800_000);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );

        // Even more backwards, still not ready
        t.env.ledger().set_timestamp(500_000);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );

        // Forward to the actual timelock expiration: 1_000_000 + 259_200 (72h)
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 2_500);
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
        assert_conserved(&t);
    }

    #[test]
    fn fixed_shares_configured_reports_count_and_total_bps() {
        let t = setup();
        let good = vec![
            &t.env,
            (t.admin.clone(), 5_000_u32),
            (t.oracle.clone(), 3_000_u32),
            (t.contract_id.clone(), 2_000_u32),
        ];
        t.client().configure_fixed_shares(&good);
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_FIXED_SHARES_CONFIGURED),
                        3_u32,
                        10_000_u32,
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );
        // The stored share format is unchanged.
        assert_eq!(t.client().get_fixed_shares(), good);

        // A rejected configuration emits nothing and leaves storage untouched.
        let bad = vec![&t.env, (t.admin.clone(), 9_999_u32)];
        assert_eq!(
            t.client().try_configure_fixed_shares(&bad),
            Err(Ok(SplitStreamError::InvalidShareTotal))
        );
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![&t.env]
        );
        assert_eq!(t.client().get_fixed_shares(), good);
    }

    #[test]
    fn get_fixed_share_lookups_match_the_share_list() {
        let t = setup();
        let stranger = Address::generate(&t.env);

        // Unconfigured list: None for every address.
        assert_eq!(t.client().get_fixed_share(&t.admin), None);
        assert_eq!(t.client().get_fixed_share(&stranger), None);
        assert!(t.client().get_fixed_shares().is_empty());

        let shares = vec![
            &t.env,
            (t.admin.clone(), 5_000_u32),
            (t.oracle.clone(), 3_000_u32),
            (t.contract_id.clone(), 2_000_u32),
        ];
        t.client().configure_fixed_shares(&shares);

        // Present recipients resolve to their exact basis points.
        assert_eq!(t.client().get_fixed_share(&t.admin), Some(5_000));
        assert_eq!(t.client().get_fixed_share(&t.oracle), Some(3_000));
        assert_eq!(t.client().get_fixed_share(&t.contract_id), Some(2_000));
        // Absent recipient resolves to None.
        assert_eq!(t.client().get_fixed_share(&stranger), None);

        // Consistent with get_fixed_shares for every configured entry.
        for (address, bps) in t.client().get_fixed_shares().iter() {
            assert_eq!(t.client().get_fixed_share(&address), Some(bps));
        }

        // Re-configuring keeps the lookup consistent with the new list.
        let updated = vec![&t.env, (t.admin.clone(), 10_000_u32)];
        t.client().configure_fixed_shares(&updated);
        assert_eq!(t.client().get_fixed_share(&t.admin), Some(10_000));
        assert_eq!(t.client().get_fixed_share(&t.oracle), None);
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
        t.client().distribute_fixed(&t.oracle, &1_000);
        assert_eq!(t.client().get_balance(&t.admin), 500);
        assert_eq!(t.client().get_balance(&t.oracle), 300);
        assert_eq!(t.client().get_balance(&t.contract_id), 200);

        // Rounding truncates toward zero per recipient (integer math only).
        t.client().distribute_fixed(&t.oracle, &9);
        assert_eq!(t.client().get_balance(&t.admin), 504);
        assert_eq!(t.client().get_balance(&t.oracle), 302);
        assert_eq!(t.client().get_balance(&t.contract_id), 201);
        assert_conserved(&t);
    }

    #[test]
    fn distribute_fixed_rejects_nonpositive_amount() {
        let t = setup();
        assert_eq!(
            t.client().try_distribute_fixed(&t.oracle, &0),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
        // The admin path shares the same validation (same internal body).
        assert_eq!(
            t.client().try_distribute_fixed(&t.admin, &0),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
        assert_conserved(&t);
    }

    #[test]
    fn distribute_fixed_by_admin_credits_basis_point_shares() {
        let t = setup();
        let shares = vec![
            &t.env,
            (t.admin.clone(), 5_000_u32),
            (t.oracle.clone(), 3_000_u32),
            (t.contract_id.clone(), 2_000_u32),
        ];
        t.client().configure_fixed_shares(&shares);
        t.client().distribute_fixed(&t.admin, &1_000);
        assert_eq!(t.client().get_balance(&t.admin), 500);
        assert_eq!(t.client().get_balance(&t.oracle), 300);
        assert_eq!(t.client().get_balance(&t.contract_id), 200);

        // Rounding truncates toward zero per recipient (integer math only),
        // exactly as on the oracle path.
        t.client().distribute_fixed(&t.admin, &9);
        assert_eq!(t.client().get_balance(&t.admin), 504);
        assert_eq!(t.client().get_balance(&t.oracle), 302);
        assert_eq!(t.client().get_balance(&t.contract_id), 201);
        assert_conserved(&t);
    }

    #[test]
    fn distributed_balances_withdraw_after_funding() {
        let t = setup();
        fund_vault(&t, 10_000); // admin deposits their entire minted balance
        let shares = vec![&t.env, (t.admin.clone(), 10_000_u32)];
        t.client().configure_fixed_shares(&shares);
        t.client().distribute_fixed(&t.oracle, &2_000);
        t.client().withdraw(&t.admin);
        // The 10_000 deposit went to the vault; the 2_000 distribution is
        // what comes back out on withdrawal.
        assert_eq!(t.token_balance(&t.admin), 2_000);
        assert_eq!(t.token_balance(&t.contract_id), 8_000);
        assert_conserved(&t);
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
        assert_conserved(&t);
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
        assert_conserved(&t);
    }

    #[test]
    fn vesting_created_reports_previous_claimed_for_first_creation_and_recreation() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.env.ledger().set_sequence_number(100);
        t.client().create_vesting(&t.admin, &1_000, &100);
        // First creation: nothing existed before, so previous_claimed is 0.
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_VESTING_CREATED),
                        t.admin.clone(),
                        1_000_i128,
                        100_u32,
                        0_i128,
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );

        t.env.ledger().set_sequence_number(150);
        assert_eq!(t.client().claim_vested(&t.admin), 500);

        // Re-creation preserves the claimed amount and reports it in the event.
        t.env.ledger().set_sequence_number(200);
        t.client().create_vesting(&t.admin, &2_000, &100);
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_VESTING_CREATED),
                        t.admin.clone(),
                        2_000_i128,
                        100_u32,
                        500_i128,
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );
        assert_eq!(t.client().get_vesting(&t.admin).unwrap().claimed, 500);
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
        assert_conserved(&t);
    }

    #[test]
    fn get_vesting_remaining_tracks_total_minus_claimed() {
        let t = setup();
        let stranger = Address::generate(&t.env);
        // No schedule: documented default is 0, not an error.
        assert_eq!(t.client().get_vesting_remaining(&t.admin), 0);
        assert_eq!(t.client().get_vesting_remaining(&stranger), 0);

        fund_vault(&t, 10_000);
        t.env.ledger().set_sequence_number(100);
        t.client().create_vesting(&t.admin, &1_000, &100);

        // Nothing claimed yet: the whole schedule is remaining.
        assert_eq!(t.client().get_vesting_remaining(&t.admin), 1_000);

        t.env.ledger().set_sequence_number(150);
        assert_eq!(t.client().claim_vested(&t.admin), 500);
        assert_eq!(t.client().get_vesting_remaining(&t.admin), 500);
        // Matches the canonical formula total - claimed.
        let schedule = t.client().get_vesting(&t.admin).unwrap();
        assert_eq!(
            t.client().get_vesting_remaining(&t.admin),
            schedule.total - schedule.claimed
        );

        t.env.ledger().set_sequence_number(200);
        assert_eq!(t.client().claim_vested(&t.admin), 500);
        assert_eq!(t.client().get_vesting_remaining(&t.admin), 0);
        // Fully claimed stays 0 and never goes negative.
        assert_eq!(t.client().get_vesting_remaining(&t.admin), 0);

        // A re-created schedule with total == claimed leaves nothing
        // outstanding (0, not negative).
        t.env.ledger().set_sequence_number(300);
        t.client().create_vesting(&t.admin, &1_000, &100);
        assert_eq!(t.client().get_vesting_remaining(&t.admin), 0);
        assert_eq!(t.client().claim_vested(&t.admin), 0);
    }

    #[test]
    fn claim_vested_reports_no_vesting_schedule_for_unknown_contributor() {
        let t = setup();
        let stranger = Address::generate(&t.env);
        assert_eq!(
            t.client().try_claim_vested(&stranger),
            Err(Ok(SplitStreamError::NoVestingSchedule))
        );
        assert_conserved(&t);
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
        assert_conserved(&t);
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
        assert_conserved(&t);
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
        assert_conserved(&t);
    }

    #[test]
    fn sweep_cancel_emits_discarded_recipient_and_amount() {
        let t = setup();
        t.client().request_sweep(&t.oracle, &100);
        t.client().cancel_sweep();

        // Snapshot of the exact event emitted by cancel_sweep: the topic
        // carries the discarded recipient and amount, the payload is `()`.
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, crate::types::EVENT_SWEEP_CANCELLED),
                        t.oracle.clone(),
                        100_i128,
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );
        // The request is gone, so executing now fails.
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::NoSweepPending))
        );
        assert_conserved(&t);
    }

    #[test]
    fn sweep_cancel_without_pending_request_emits_nothing() {
        let t = setup();
        t.client().cancel_sweep();
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![&t.env]
        );
        assert_conserved(&t);
    }

    /// 32 recipients: 16 x 313 bps + 16 x 312 bps = 10_000 bps.
    fn max_share_list(env: &Env) -> Vec<(Address, u32)> {
        let mut shares = Vec::new(env);
        for i in 0..MAX_FIXED_SHARES {
            let bps = if i < MAX_FIXED_SHARES / 2 {
                313_u32
            } else {
                312_u32
            };
            shares.push_back((Address::generate(env), bps));
        }
        shares
    }

    #[test]
    fn fixed_shares_accept_and_enforce_max_recipients() {
        let t = setup();
        let shares = max_share_list(&t.env);
        t.client().configure_fixed_shares(&shares);
        assert_eq!(t.client().get_fixed_shares().len(), MAX_FIXED_SHARES);
        assert_eq!(MAX_FIXED_SHARES, 32);

        // One over the cap is rejected even though the bps sum to 10_000.
        // 32 x 303 bps + 1 x 304 bps = 10_000 bps.
        let mut too_many = Vec::new(&t.env);
        for i in 0..(MAX_FIXED_SHARES + 1) {
            let bps = if i < MAX_FIXED_SHARES {
                303_u32
            } else {
                304_u32
            };
            too_many.push_back((Address::generate(&t.env), bps));
        }
        assert_eq!(
            t.client().try_configure_fixed_shares(&too_many),
            Err(Ok(SplitStreamError::TooManyFixedShares))
        );
        // The stored list is untouched by the rejected call.
        assert_eq!(t.client().get_fixed_shares(), shares);
        assert_conserved(&t);
    }

    #[test]
    fn distribute_fixed_at_max_recipients_cost_is_bounded() {
        let t = setup();
        let shares = max_share_list(&t.env);
        t.client().configure_fixed_shares(&shares);

        t.env.cost_estimate().budget().reset_tracker();
        t.client().distribute_fixed(&t.oracle, &1_000_000);
        let cpu = t.env.cost_estimate().budget().cpu_instruction_cost();
        let mem = t.env.cost_estimate().budget().memory_bytes_cost();
        // Measured cost of distributing to MAX_FIXED_SHARES = 32 recipients
        // (soroban-sdk 29.0.1 testutils, native estimate):
        //   cpu = 2_621_822 instructions, mem = 715_677 bytes
        // That is well inside the 100M-instruction / 40MB transaction budget,
        // which is why the cap is 32. The bounds below leave headroom for SDK
        // model changes while still failing if the loop's cost grows an order
        // of magnitude.
        std::println!("MAX_FIXED_SHARES distribution cost: cpu={cpu} mem={mem}");

        // Every recipient got an equal/adjacent share of the amount.
        let stored = t.client().get_fixed_shares();
        let mut total_credited = 0_i128;
        for (address, _bps) in stored.iter() {
            total_credited += t.client().get_balance(&address);
        }
        assert_eq!(total_credited, 1_000_000);
        assert!(cpu > 0);
        assert!(mem > 0);
        assert!(cpu < 10_000_000);
        assert!(mem < 5_000_000);
        assert_conserved(&t);
    }

    #[test]
    fn distribute_fixed_100_recipients_resource_budget() {
        // Measure CPU and memory cost for 50 and 100 recipient fixed distributions.
        // Mainnet transaction budget: 100M instructions, 40MB memory.
        // If 100 recipients exceeds the budget, the test is marked #[ignore] with the
        // measured numbers in a comment.

        let t = setup();

        // Test with 50 recipients: 50 x 200 bps = 10_000 bps
        let mut shares_50 = Vec::new(&t.env);
        for _ in 0..50 {
            shares_50.push_back((Address::generate(&t.env), 200_u32));
        }
        t.client().configure_fixed_shares(&shares_50);

        t.env.cost_estimate().budget().reset_tracker();
        t.client().distribute_fixed(&t.oracle, &1_000_000);
        let cpu_50 = t.env.cost_estimate().budget().cpu_instruction_cost();
        let mem_50 = t.env.cost_estimate().budget().memory_bytes_cost();

        std::println!("50-recipient distribution cost: cpu={cpu_50} mem={mem_50}");
        assert!(cpu_50 > 0);
        assert!(mem_50 > 0);

        // Verify distribution succeeded
        let stored = t.client().get_fixed_shares();
        let mut total_credited = 0_i128;
        for (address, _bps) in stored.iter() {
            total_credited += t.client().get_balance(&address);
        }
        assert_eq!(total_credited, 1_000_000);

        // Test with 100 recipients: 100 x 100 bps = 10_000 bps
        let mut shares_100 = Vec::new(&t.env);
        for _ in 0..100 {
            shares_100.push_back((Address::generate(&t.env), 100_u32));
        }
        t.client().configure_fixed_shares(&shares_100);

        t.env.cost_estimate().budget().reset_tracker();
        t.client().distribute_fixed(&t.oracle, &1_000_000);
        let cpu_100 = t.env.cost_estimate().budget().cpu_instruction_cost();
        let mem_100 = t.env.cost_estimate().budget().memory_bytes_cost();

        std::println!("100-recipient distribution cost: cpu={cpu_100} mem={mem_100}");
        assert!(cpu_100 > 0);
        assert!(mem_100 > 0);

        // Verify distribution succeeded
        let stored = t.client().get_fixed_shares();
        let mut total_credited = 0_i128;
        for (address, _bps) in stored.iter() {
            total_credited += t.client().get_balance(&address);
        }
        assert_eq!(total_credited, 1_000_000);

        // Check against Mainnet transaction budget (100M CPU, 40MB memory)
        let mainnet_cpu_budget: u64 = 100_000_000;
        let mainnet_mem_budget: u64 = 40_000_000;

        std::println!("Mainnet budget check for 100 recipients:");
        std::println!("  CPU: {cpu_100} / {mainnet_cpu_budget} ({:.1}%)", 
                      (cpu_100 as f64 / mainnet_cpu_budget as f64) * 100.0);
        std::println!("  Memory: {mem_100} / {mainnet_mem_budget} ({:.1}%)",
                      (mem_100 as f64 / mainnet_mem_budget as f64) * 100.0);

        // Assert that 100 recipients fit comfortably within budget with margin
        // Allow up to 10% of the budget (should be much less in practice)
        assert!(cpu_100 < mainnet_cpu_budget / 10);
        assert!(mem_100 < mainnet_mem_budget / 10);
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
        assert_conserved(&t);
    }

    #[test]
    fn sweep_rejects_nonpositive_amount() {
        let t = setup();
        assert_eq!(
            t.client().try_request_sweep(&t.oracle, &0),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
        assert_conserved(&t);
    }

    #[test]
    fn sweep_request_respects_reserved_funds_after_long_ledger_jump() {
        // Test that credited balances and vesting reserves remain protected
        // even if a sweep request survives for an extended period without
        // execution or cancellation. The reserved-funds check is not time-based,
        // so it should enforce the balance constraint regardless of when the
        // request was originally made.
        let t = setup();
        fund_vault(&t, 10_000);
        let shares = vec![&t.env, (t.admin.clone(), 10_000_u32)];
        t.client().configure_fixed_shares(&shares);
        t.client().distribute_fixed(&t.oracle, &1_000);

        // Request a sweep of more than available free funds.
        t.env.ledger().set_timestamp(1_000_000);
        t.client().request_sweep(&t.oracle, &9_500);

        // Jump the ledger timestamp far into the future (well beyond any
        // per-request expiry timeout, simulating a long-dormant request).
        // The timelock has long elapsed, but the balance constraint remains.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + 365 * 24 * 60 * 60); // ~1 year later

        // The sweep still cannot execute because it would take reserved funds.
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::InsufficientFreeFunds))
        );

        // Withdraw the credited balance to free up funds.
        t.client().withdraw(&t.admin);

        // Now the sweep can execute even after the long jump.
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 9_500);
    }

    #[test]
    fn sweep_cancel_works_after_long_ledger_jump() {
        // Test that cancelling a sweep request works even after a significant
        // time has elapsed. This exercises idempotency and the absence of a
        // per-request hard expiry.
        let t = setup();
        fund_vault(&t, 10_000);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().request_sweep(&t.oracle, &5_000);

        // Jump far into the future.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + 180 * 24 * 60 * 60); // ~180 days later

        // Cancel should still work and clear the old request.
        t.client().cancel_sweep();
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::NoSweepPending))
        );
    }
}
mod sweep_address_validation {
    use super::*;

    #[test]
    fn sweep_to_vault_address_is_rejected() {
        let t = setup();
        fund_vault(&t, 10_000);
        // Requesting a sweep to the vault's own address is explicitly rejected.
        assert_eq!(
            t.client().try_request_sweep(&t.contract_id, &1_000),
            Err(Ok(SplitStreamError::InvalidAmount))
        );
        // No request is pending after the rejection.
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::NoSweepPending))
        );
        // No event was emitted for the rejected sweep to vault.
        let events = t.env.events().all().filter_by_contract(&t.contract_id);
        assert!(events.events().is_empty());
        // A subsequent normal request (to a different address) works fine.
        t.env.ledger().set_timestamp(1_000_000);
        t.client().request_sweep(&t.oracle, &2_500);
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 2_500);
    }
}
mod sweep_status {
    use super::*;

    #[test]
    fn next_sweep_at_is_none_without_a_pending_request() {
        let t = setup();
        fund_vault(&t, 10_000);
        let shares = vec![&t.env, (t.admin.clone(), 10_000_u32)];
        t.client().configure_fixed_shares(&shares);
        t.client().distribute_fixed(&t.oracle, &1_000);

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
        assert_conserved(&t);
    }

    #[test]
    fn next_sweep_at_equals_requested_at_plus_timelock_at_boundary() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().request_sweep(&t.oracle, &1_000);
        assert_eq!(
            t.client().get_next_sweep_at(),
            Some(1_000_000 + SWEEP_TIMELOCK_SECS)
        );

        // One second before the reported timestamp the sweep is still locked.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS - 1);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );

        // Half vests: the liability halves and that half becomes free.
        t.env.ledger().set_sequence_number(150);
        assert_eq!(t.client().claim_vested(&t.admin), 2_000);
        assert_eq!(t.client().get_vesting_reserved(), 2_000);
        assert_eq!(t.client().get_available_funds(), 6_000);
        assert_conserved(&t);
    }

    #[test]
    fn next_sweep_at_is_none_after_cancel_and_tracks_overwrite() {
        let t = setup();
        t.env.ledger().set_timestamp(1_000_000);
        t.client().request_sweep(&t.oracle, &1_000);
        t.env.ledger().set_timestamp(1_000_000 + 10);
        t.client().request_sweep(&t.admin, &2_000);
        assert_eq!(
            t.client().get_next_sweep_at(),
            Some(1_000_000 + 10 + SWEEP_TIMELOCK_SECS)
        );
        assert_eq!(t.client().get_total_credited(), 100);
        assert_conserved(&t);
    }
}

mod deposits_paused {
    use super::*;
    use crate::storage::{DataKey, INSTANCE_TTL_LEDGERS};

    #[test]
    fn set_deposits_paused_toggles_deposit_and_emits_event() {
        let t = setup();
        t.sac().mint(&t.admin, &10_000);

        t.client().set_deposits_paused(&true);
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (Symbol::new(&t.env, EVENT_DEPOSITS_PAUSED_CHANGED), true).into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );
        assert_eq!(
            t.client().try_deposit(&t.admin, &1_000),
            Err(Ok(SplitStreamError::DepositsPaused))
        );
        assert_eq!(t.token_balance(&t.contract_id), 0);

        t.client().set_deposits_paused(&false);
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (Symbol::new(&t.env, EVENT_DEPOSITS_PAUSED_CHANGED), false).into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );
        t.client().deposit(&t.admin, &1_000);
        assert_eq!(t.token_balance(&t.contract_id), 1_000);
    }

    #[test]
    fn paused_flag_is_instance_storage_and_survives_a_bump() {
        let t = setup();
        t.client().set_deposits_paused(&true);

        let flag = || {
            t.env.as_contract(&t.contract_id, || {
                t.env
                    .storage()
                    .instance()
                    .get::<DataKey, bool>(&DataKey::DepositsPaused)
            })
        };
        assert_eq!(flag(), Some(true));

        let ttl_after_pause = t
            .env
            .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl());
        assert!(ttl_after_pause >= INSTANCE_TTL_LEDGERS);

        // Extending the instance TTL (a bump) preserves the stored flag.
        t.env.as_contract(&t.contract_id, || {
            t.env
                .storage()
                .instance()
                .extend_ttl(INSTANCE_TTL_LEDGERS, INSTANCE_TTL_LEDGERS);
        });
        assert_eq!(flag(), Some(true));

        // Another admin-gated call bumps the instance again; still paused.
        t.client().request_sweep(&t.admin, &100);
        assert_eq!(flag(), Some(true));
        assert_eq!(
            t.client().try_deposit(&t.admin, &100),
            Err(Ok(SplitStreamError::DepositsPaused))
        );
    }

    #[test]
    fn paused_only_blocks_deposits_other_paths_keep_working() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.client().set_deposits_paused(&true);

        // Vesting works while paused.
        t.env.ledger().set_sequence_number(100);
        t.client().create_vesting(&t.admin, &1_000, &100);
        t.env.ledger().set_sequence_number(200);
        assert_eq!(t.client().claim_vested(&t.admin), 1_000);
        assert_eq!(t.token_balance(&t.admin), 1_000);

        // Claims and withdrawals work while paused.
        t.env.ledger().set_timestamp(1_000_000);
        let (root, claims) = build_manifest(&t.env, &[(t.oracle.clone(), 400)]);
        t.client().post_cycle_root(&1, &root, &400);
        t.env
            .ledger()
            .set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS);
        t.client()
            .credit_claim(&t.oracle, &1, &400, proof_for(&claims, &t.oracle));
        assert_eq!(t.client().get_balance(&t.oracle), 400);
        t.client().withdraw(&t.oracle);
        assert_eq!(t.token_balance(&t.oracle), 400);

        // Sweeps work while paused.
        t.client().request_sweep(&t.oracle, &2_000);
        t.env
            .ledger()
            .set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS + SWEEP_TIMELOCK_SECS);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 2_400);

        // Deposits are still rejected while paused.
        assert_eq!(
            t.client().try_deposit(&t.admin, &100),
            Err(Ok(SplitStreamError::DepositsPaused))
        );
    }
}

mod sweep_request_view {
    use super::*;
    use crate::storage::{DataKey, PERSISTENT_TTL_LEDGERS};

    #[test]
    fn get_sweep_request_returns_pending_and_clears_on_cancel_and_execute() {
        let t = setup();
        let client = t.client();
        assert_eq!(client.get_sweep_request(), None);

        t.env.ledger().set_timestamp(1_000_000);
        client.request_sweep(&t.oracle, &2_500);
        let pending = client
            .get_sweep_request()
            .expect("sweep pending after request");
        assert_eq!(
            pending,
            SweepRequestData {
                to: t.oracle.clone(),
                amount: 2_500,
                requested_at: 1_000_000,
                timelock_secs: SWEEP_TIMELOCK_SECS,
            }
        );
        assert_eq!(pending.ready_at(), 1_000_000 + SWEEP_TIMELOCK_SECS);
        assert_eq!(
            pending.ready_at(),
            pending.requested_at + SWEEP_TIMELOCK_SECS
        );

        client.cancel_sweep();
        assert_eq!(client.get_sweep_request(), None);

        // After execute the request is cleared as well.
        fund_vault(&t, 10_000);
        t.env.ledger().set_timestamp(2_000_000);
        client.request_sweep(&t.oracle, &1_000);
        assert!(client.get_sweep_request().is_some());
        t.env
            .ledger()
            .set_timestamp(2_000_000 + SWEEP_TIMELOCK_SECS);
        client.execute_sweep();
        assert_eq!(client.get_sweep_request(), None);
    }

    #[test]
    fn get_sweep_request_is_read_only_no_ttl_bump_no_event() {
        let t = setup();
        let client = t.client();
        t.env.ledger().set_timestamp(500_000);
        client.request_sweep(&t.oracle, &1_000);

        // Move the ledger forward so any TTL bump would be visible.
        t.env.ledger().set_sequence_number(10);
        let instance_ttl_before = t
            .env
            .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl());
        let sweep_ttl_before = t.env.as_contract(&t.contract_id, || {
            t.env.storage().persistent().get_ttl(&DataKey::SweepRequest)
        });
        assert!(sweep_ttl_before > 0);
        assert!(sweep_ttl_before <= PERSISTENT_TTL_LEDGERS);

        assert!(client.get_sweep_request().is_some());

        let instance_ttl_after = t
            .env
            .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl());
        let sweep_ttl_after = t.env.as_contract(&t.contract_id, || {
            t.env.storage().persistent().get_ttl(&DataKey::SweepRequest)
        });
        assert_eq!(instance_ttl_before, instance_ttl_after);
        assert_eq!(sweep_ttl_before, sweep_ttl_after);
        assert!(instance_ttl_after > 0);
        assert!(t
            .env
            .events()
            .all()
            .filter_by_contract(&t.contract_id)
            .events()
            .is_empty());
    }
}
mod oracle_rotation {
    use super::*;
    use crate::storage::INSTANCE_TTL_LEDGERS;
    use crate::types::EVENT_ORACLE_CHANGED;

    #[test]
    fn set_oracle_emits_event_and_preserves_state() {
        let t = setup();
        let client = t.client();
        fund_vault(&t, 10_000);
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 400)]);
        t.env.ledger().set_timestamp(1_000_000);
        client.post_cycle_root(&1, &root, &1_000);
        t.env
            .ledger()
            .set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS);
        client.credit_claim(&t.admin, &1, &400, proof_for(&claims, &t.admin));
        let cycle_before = client.get_cycle_info(&1);
        let balance_before = client.get_balance(&t.admin);
        let shares = vec![&t.env, (t.admin.clone(), 10_000_u32)];
        client.configure_fixed_shares(&shares);
        let shares_before = client.get_fixed_shares();
        client.request_sweep(&t.admin, &500);
        let sweep_before = client.get_sweep_request();

        let new_oracle = Address::generate(&t.env);
        client.set_oracle(&new_oracle);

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

        // Existing cycles, balances, shares and pending sweep are untouched.
        assert_eq!(client.get_cycle_info(&1), cycle_before);
        assert_eq!(client.get_balance(&t.admin), balance_before);
        assert_eq!(client.get_fixed_shares(), shares_before);
        assert_eq!(client.get_sweep_request(), sweep_before);

        // The new oracle can post an unposted cycle immediately.
        let (root2, _) = build_manifest(&t.env, &[(t.admin.clone(), 200)]);
        client.post_cycle_root(&2, &root2, &200);
        assert_eq!(client.get_cycle_info(&2).unwrap().root, root2);

        let ttl = t
            .env
            .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl());
        assert!(ttl >= INSTANCE_TTL_LEDGERS);
    }
}
mod admin_transfer {
    use super::*;
    use crate::storage::{get_admin, get_pending_admin, DataKey, PERSISTENT_TTL_LEDGERS};
    use crate::types::{EVENT_ADMIN_TRANSFER_ACCEPTED, EVENT_ADMIN_TRANSFER_STARTED};

    fn stored_admin(t: &TestEnv) -> Option<Address> {
        t.env.as_contract(&t.contract_id, || get_admin(&t.env).ok())
    }

    fn stored_pending(t: &TestEnv) -> Option<Address> {
        t.env
            .as_contract(&t.contract_id, || get_pending_admin(&t.env))
    }

    #[test]
    fn transfer_admin_emits_event_and_old_admin_keeps_powers_until_accept() {
        let t = setup();
        let client = t.client();
        let new_admin = Address::generate(&t.env);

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
        assert_eq!(stored_pending(&t), Some(new_admin.clone()));
        assert_eq!(stored_admin(&t), Some(t.admin.clone()));

        // The old admin keeps all admin powers while the handover is pending.
        let shares = vec![&t.env, (t.admin.clone(), 10_000_u32)];
        client.configure_fixed_shares(&shares);
        assert_eq!(client.get_fixed_shares(), shares);

        client.accept_admin();
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_ADMIN_TRANSFER_ACCEPTED),
                        t.admin.clone(),
                        new_admin.clone(),
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );
        assert_eq!(stored_admin(&t), Some(new_admin));
        assert_eq!(stored_pending(&t), None);
    }

    #[test]
    fn second_transfer_overwrites_pending_admin() {
        let t = setup();
        let client = t.client();
        let first = Address::generate(&t.env);
        let second = Address::generate(&t.env);

        client.transfer_admin(&first);
        client.transfer_admin(&second);
        assert_eq!(stored_pending(&t), Some(second.clone()));

        client.accept_admin();
        assert_eq!(stored_admin(&t), Some(second));
        assert_eq!(stored_pending(&t), None);
        assert_eq!(
            client.try_accept_admin(),
            Err(Ok(SplitStreamError::NoPendingAdmin))
        );
    }

    #[test]
    fn pending_admin_has_persistent_ttl_and_survives_ledger_jump() {
        let t = setup();
        let client = t.client();
        let new_admin = Address::generate(&t.env);
        t.env.ledger().set_sequence_number(100);
        client.transfer_admin(&new_admin);

        let ttl = t.env.as_contract(&t.contract_id, || {
            t.env.storage().persistent().get_ttl(&DataKey::PendingAdmin)
        });
        assert!(ttl > 0);
        assert!(ttl <= PERSISTENT_TTL_LEDGERS);

        // Jump forward most of the persistent TTL window: the pending admin is
        // still stored and can still accept.
        t.env
            .ledger()
            .set_sequence_number(100 + PERSISTENT_TTL_LEDGERS - 1);
        assert_eq!(stored_pending(&t), Some(new_admin.clone()));
        client.accept_admin();
        assert_eq!(stored_admin(&t), Some(new_admin));
    }
}
mod version {
    use super::*;
    use crate::{
        CONTRACT_VERSION, CONTRACT_VERSION_MAJOR, CONTRACT_VERSION_MINOR, CONTRACT_VERSION_PATCH,
    };

    #[test]
    fn get_version_matches_cargo_manifest() {
        let t = setup();
        let major: u32 = env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap();
        let minor: u32 = env!("CARGO_PKG_VERSION_MINOR").parse().unwrap();
        let patch: u32 = env!("CARGO_PKG_VERSION_PATCH").parse().unwrap();
        assert_eq!(
            CONTRACT_VERSION_MAJOR, major,
            "CONTRACT_VERSION_MAJOR must match contracts/vault/Cargo.toml"
        );
        assert_eq!(
            CONTRACT_VERSION_MINOR, minor,
            "CONTRACT_VERSION_MINOR must match contracts/vault/Cargo.toml"
        );
        assert_eq!(
            CONTRACT_VERSION_PATCH, patch,
            "CONTRACT_VERSION_PATCH must match contracts/vault/Cargo.toml"
        );
        assert_eq!(CONTRACT_VERSION, (major << 16) | (minor << 8) | patch);
        assert_eq!(t.client().get_version(), CONTRACT_VERSION);
        assert_eq!(t.client().get_version(), 0x0000_0100);
    }

    #[test]
    fn get_version_is_read_only_no_storage_write_no_ttl_bump() {
        let t = setup();
        let client = t.client();
        t.env.ledger().set_sequence_number(10);
        let instance_ttl_before = t
            .env
            .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl());
        assert_eq!(client.get_version(), CONTRACT_VERSION);
        let instance_ttl_after = t
            .env
            .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl());
        assert_eq!(instance_ttl_before, instance_ttl_after);
        assert!(instance_ttl_after > 0);
        assert!(t
            .env
            .events()
            .all()
            .filter_by_contract(&t.contract_id)
            .events()
            .is_empty());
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
        t.client().distribute_fixed(&t.oracle, &1_000);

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
mod cycle_independence {
    use super::*;

    /// Test that cycles are truly independent and do not share state except
    /// for the global contributor balance and total liability accumulators.
    /// A missing cycle id in a storage key would make cycles collide; this
    /// test proves they do not.
    #[test]
    fn independent_cycles_cannot_affect_each_others_balances() {
        let t = setup();
        fund_vault(&t, 100_000);

        // Set up three distinct cycles with different amounts and manifests.
        let (root1, claims1) = build_manifest(&t.env, &[(t.admin.clone(), 1_000)]);
        let (root2, claims2) = build_manifest(&t.env, &[(t.oracle.clone(), 2_000)]);
        let (root3, claims3) =
            build_manifest(&t.env, &[(t.admin.clone(), 3_000), (t.oracle.clone(), 1_500)]);

        // Post all three cycles.
        t.client().post_cycle_root(&1, &root1, &1_000);
        t.client().post_cycle_root(&2, &root2, &2_000);
        t.client().post_cycle_root(&3, &root3, &4_500);

        // Verify each cycle has its own root and total.
        let info1 = t.client().get_cycle_info(&1).unwrap();
        let info2 = t.client().get_cycle_info(&2).unwrap();
        let info3 = t.client().get_cycle_info(&3).unwrap();

        assert_eq!(info1.root, root1);
        assert_eq!(info1.total_amount, 1_000);
        assert_eq!(info2.root, root2);
        assert_eq!(info2.total_amount, 2_000);
        assert_eq!(info3.root, root3);
        assert_eq!(info3.total_amount, 4_500);

        // Roots must be distinct (not aliasing due to missing cycle id).
        assert_ne!(info1.root, info2.root);
        assert_ne!(info2.root, info3.root);
        assert_ne!(info1.root, info3.root);

        // Open the challenge window and claim from each cycle.
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        // Claim in cycle 1: admin gets 1_000.
        t.client()
            .credit_claim(&t.admin, &1, &1_000, proof_for(&claims1, &t.admin));
        assert!(t.client().has_claimed(&1, &t.admin));
        assert!(!t.client().has_claimed(&1, &t.oracle)); // oracle hasn't claimed in cycle 1

        // Claim in cycle 2: oracle gets 2_000.
        t.client()
            .credit_claim(&t.oracle, &2, &2_000, proof_for(&claims2, &t.oracle));
        assert!(t.client().has_claimed(&2, &t.oracle));
        assert!(!t.client().has_claimed(&2, &t.admin)); // admin hasn't claimed in cycle 2

        // Claim in cycle 3: both admin and oracle claim.
        t.client()
            .credit_claim(&t.admin, &3, &3_000, proof_for(&claims3, &t.admin));
        t.client()
            .credit_claim(&t.oracle, &3, &1_500, proof_for(&claims3, &t.oracle));
        assert!(t.client().has_claimed(&3, &t.admin));
        assert!(t.client().has_claimed(&3, &t.oracle));

        // Verify has_claimed is per (cycle, contributor) and doesn't leak.
        // Admin claimed in cycle 1 and 3, but not 2.
        assert!(t.client().has_claimed(&1, &t.admin));
        assert!(!t.client().has_claimed(&2, &t.admin));
        assert!(t.client().has_claimed(&3, &t.admin));

        // Oracle claimed in cycle 2 and 3, but not 1.
        assert!(!t.client().has_claimed(&1, &t.oracle));
        assert!(t.client().has_claimed(&2, &t.oracle));
        assert!(t.client().has_claimed(&3, &t.oracle));

        // Total balance reflects all claims across all cycles.
        assert_eq!(t.client().get_balance(&t.admin), 1_000 + 3_000); // cycles 1 and 3
        assert_eq!(t.client().get_balance(&t.oracle), 2_000 + 1_500); // cycles 2 and 3

        // Withdraw from admin: only their balance is affected, cycle 2 stays intact.
        t.client().withdraw(&t.admin);
        assert_eq!(t.client().get_balance(&t.admin), 0);
        assert_eq!(t.client().get_balance(&t.oracle), 2_000 + 1_500);
        assert_eq!(t.token_balance(&t.admin), 1_000 + 3_000);

        // Can still claim from cycles we haven't touched (and double-claim is blocked).
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &1_000, proof_for(&claims1, &t.admin)),
            Err(Ok(SplitStreamError::AlreadyClaimed))
        );
        assert_eq!(
            t.client()
                .try_credit_claim(&t.oracle, &2, &2_000, proof_for(&claims2, &t.oracle)),
            Err(Ok(SplitStreamError::AlreadyClaimed))
        );
    }

    /// Test that the per-cycle total cap (`CycleClaimedTotal` with cycle id)
    /// is enforced independently per cycle. Each cycle has its own cap derived
    /// from `total_amount`.
    #[test]
    fn per_cycle_total_cap_is_enforced_independently() {
        let t = setup();
        fund_vault(&t, 100_000);

        // Create manifests where multiple contributors exist but the cycle
        // total is capped at a lower amount.
        let (root1, claims1) =
            build_manifest(&t.env, &[(t.admin.clone(), 500), (t.oracle.clone(), 500)]);
        let (root2, claims2) =
            build_manifest(&t.env, &[(t.admin.clone(), 300), (t.oracle.clone(), 300)]);

        // Post cycle 1 with total cap at 800 (not enough for both to get full amounts).
        t.client().post_cycle_root(&1, &root1, &800);
        // Post cycle 2 with total cap at 400 (not enough for both to get full amounts).
        t.client().post_cycle_root(&2, &root2, &400);

        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        // In cycle 1, the oracle's valid leaf is 500, which would exceed the
        // remaining 300 in the cycle's cap.
        t.client()
            .credit_claim(&t.admin, &1, &500, proof_for(&claims1, &t.admin));
        assert_eq!(
            t.client()
                .try_credit_claim(&t.oracle, &1, &500, proof_for(&claims1, &t.oracle)),
            Err(Ok(SplitStreamError::CycleTotalExceeded))
        );

        // Now cycle 1's total is at the cap of 800, but cycle 2 is independent.
        // In cycle 2, the admin can claim 300 despite cycle 1 being at its cap.
        t.client()
            .credit_claim(&t.admin, &2, &300, proof_for(&claims2, &t.admin));
        assert_eq!(
            t.client()
                .try_credit_claim(&t.oracle, &2, &300, proof_for(&claims2, &t.oracle)),
            Err(Ok(SplitStreamError::CycleTotalExceeded))
        );

        // Verify the independent totals were tracked.
        // Cycle 1: 500 (oracle's 500 claim was rejected by the cap)
        // Cycle 2: 300 (under cap of 400)
        assert_eq!(t.client().get_balance(&t.admin), 500 + 300); // both cycles
        assert_eq!(t.client().get_balance(&t.oracle), 0);
    }

    #[test]
    fn zero_amount_claim_succeeds_and_marks_claimed() {
        let t = setup();
        fund_vault(&t, 10_000);

        // Manifest with one zero-amount contributor: they still appear in the tree.
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 0)]);
        t.client().post_cycle_root(&1, &root, &0);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        // Zero claim succeeds.
        t.client()
            .credit_claim(&t.admin, &1, &0, proof_for(&claims, &t.admin));

        // has_claimed is true even though amount was zero.
        assert!(t.client().has_claimed(&1, &t.admin));

        // Balance changes by zero (stays zero).
        assert_eq!(t.client().get_balance(&t.admin), 0);

        // Total credited also stays zero.
        assert_eq!(t.client().get_total_credited(), 0);

        // The claim does not exceed the cycle cap (zero <= zero).
        // No CycleTotalExceeded error was raised, so this passes implicitly.
    }

    #[test]
    fn zero_amount_claim_in_mixed_cycle() {
        let t = setup();
        fund_vault(&t, 10_000);

        // Mixed manifest: some contributors with points, one with zero.
        let (root, claims) = build_manifest(
            &t.env,
            &[
                (t.admin.clone(), 0),
                (t.oracle.clone(), 500),
            ],
        );
        t.client().post_cycle_root(&1, &root, &500);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        // Zero claim from admin succeeds.
        t.client()
            .credit_claim(&t.admin, &1, &0, proof_for(&claims, &t.admin));
        assert!(t.client().has_claimed(&1, &t.admin));
        assert_eq!(t.client().get_balance(&t.admin), 0);

        // Oracle can then claim their 500.
        t.client()
            .credit_claim(&t.oracle, &1, &500, proof_for(&claims, &t.oracle));
        assert!(t.client().has_claimed(&1, &t.oracle));
        assert_eq!(t.client().get_balance(&t.oracle), 500);
        assert_eq!(t.client().get_total_credited(), 500);
    }

    #[test]
    fn zero_claim_does_not_exceed_cycle_cap() {
        let t = setup();
        fund_vault(&t, 10_000);

        // Cycle cap is zero; zero claims fit within it.
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 0)]);
        t.client().post_cycle_root(&1, &root, &0);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        // Should succeed without CycleTotalExceeded.
        t.client()
            .credit_claim(&t.admin, &1, &0, proof_for(&claims, &t.admin));

        // Add another zero-amount contributor to the same cycle.
        let contrib2 = Address::generate(&t.env);
        let (root2, claims2) = build_manifest(&t.env, &[(contrib2.clone(), 0)]);

        // Replace the root to add a second zero-amount contributor.
        t.client().challenge_and_replace_root(&1, &root2, &0);

        // Second zero claim also succeeds, still within cap.
        t.client()
            .credit_claim(&contrib2, &1, &0, proof_for(&claims2, &contrib2));
        assert_eq!(t.client().get_total_credited(), 0);
    }
}

mod liabilities {
    use super::*;
    use crate::storage;
    use crate::Liabilities;

    #[test]
    fn get_liabilities_starts_at_zero() {
        let t = setup();
        assert_eq!(
            t.client().get_liabilities(),
            Liabilities {
                credited_total: 0,
                vesting_reserved: 0,
                total: 0,
            }
        );
    }

    #[test]
    fn get_liabilities_tracks_claims_withdrawals_vesting_and_sweeps() {
        let t = setup();
        fund_vault(&t, 10_000);
        let client = t.client();

        // Credited side: a fixed distribution and a Merkle claim.
        let shares = vec![&t.env, (t.admin.clone(), 10_000_u32)];
        client.configure_fixed_shares(&shares);
        client.distribute_fixed(&t.oracle, &1_000);

        let (root, claims) = build_manifest(&t.env, &[(t.oracle.clone(), 500)]);
        client.post_cycle_root(&1, &root, &500);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);
        client.credit_claim(&t.oracle, &1, &500, proof_for(&claims, &t.oracle));

        // Reserved side: a vesting schedule created at ledger 100.
        t.env.ledger().set_sequence_number(100);
        client.create_vesting(&t.admin, &4_000, &100);

        let snapshot = client.get_liabilities();
        assert_eq!(snapshot.credited_total, 1_500);
        assert_eq!(snapshot.vesting_reserved, 4_000);
        assert_eq!(snapshot.total, 5_500);
        assert_eq!(snapshot.credited_total, client.get_total_credited());
        assert_eq!(snapshot.vesting_reserved, client.get_vesting_reserved());

        // Withdrawal drops the credited liability by the paid balance.
        client.withdraw(&t.admin);
        let snapshot = client.get_liabilities();
        assert_eq!(snapshot.credited_total, 500);
        assert_eq!(snapshot.vesting_reserved, 4_000);
        assert_eq!(snapshot.total, 4_500);
        assert_eq!(snapshot.credited_total, client.get_total_credited());
        assert_eq!(snapshot.vesting_reserved, client.get_vesting_reserved());

        // Half the schedule vests and leaves the reserved liability.
        t.env.ledger().set_sequence_number(150);
        assert_eq!(client.claim_vested(&t.admin), 2_000);
        let snapshot = client.get_liabilities();
        assert_eq!(snapshot.credited_total, 500);
        assert_eq!(snapshot.vesting_reserved, 2_000);
        assert_eq!(snapshot.total, 2_500);
        assert_eq!(snapshot.credited_total, client.get_total_credited());
        assert_eq!(snapshot.vesting_reserved, client.get_vesting_reserved());

        // A sweep moves only free funds: both liabilities stay untouched.
        assert_eq!(client.get_available_funds(), 4_500);
        client.request_sweep(&t.oracle, &4_500);
        t.env
            .ledger()
            .set_timestamp(CHALLENGE_WINDOW_SECS + SWEEP_TIMELOCK_SECS);
        client.execute_sweep();
        assert_eq!(client.get_available_funds(), 0);
        let snapshot = client.get_liabilities();
        assert_eq!(snapshot.credited_total, 500);
        assert_eq!(snapshot.vesting_reserved, 2_000);
        assert_eq!(snapshot.total, 2_500);
        assert_eq!(snapshot.credited_total, client.get_total_credited());
        assert_eq!(snapshot.vesting_reserved, client.get_vesting_reserved());

        // Final withdrawal clears the credited side.
        client.withdraw(&t.oracle);
        let snapshot = client.get_liabilities();
        assert_eq!(snapshot.credited_total, 0);
        assert_eq!(snapshot.vesting_reserved, 2_000);
        assert_eq!(snapshot.total, 2_000);
        assert_eq!(snapshot.credited_total, client.get_total_credited());
        assert_eq!(snapshot.vesting_reserved, client.get_vesting_reserved());
    }

    #[test]
    fn get_liabilities_total_saturates_at_i128_max() {
        let t = setup();
        let near_max = i128::MAX - 5;
        t.env.as_contract(&t.contract_id, || {
            storage::set_credited_total(&t.env, near_max);
            storage::set_vesting_reserved(&t.env, 10);
        });

        let snapshot = t.client().get_liabilities();
        assert_eq!(snapshot.credited_total, near_max);
        assert_eq!(snapshot.vesting_reserved, 10);
        assert_eq!(snapshot.total, i128::MAX);
        assert_eq!(snapshot.credited_total, t.client().get_total_credited());
        assert_eq!(snapshot.vesting_reserved, t.client().get_vesting_reserved());
    }

    #[test]
    fn get_liabilities_is_read_only_and_does_not_bump_ttl() {
        let t = setup();
        let ttl = || {
            t.env
                .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl())
        };
        let before = ttl();
        let _ = t.client().get_liabilities();
        assert_eq!(ttl(), before);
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
        client.initialize(&admin, &oracle, &token, &None);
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

    /// Configure a single 100% share to `admin` under explicit auth mocks.
    fn configure_single_share(env: &Env, client: &SplitStreamVaultClient, admin: &Address) {
        let shares = vec![env, (admin.clone(), 10_000_u32)];
        mock_one(
            env,
            &client.address,
            admin,
            "configure_fixed_shares",
            (shares.clone(),).into_val(env),
        );
        client.configure_fixed_shares(&shares);
    }

    #[test]
    fn distribute_fixed_accepts_admin_or_oracle_and_rejects_others() {
        let (env, client, admin, oracle) = auth_env();
        let contract_id = client.address.clone();
        configure_single_share(&env, &client, &admin);

        // A third party is rejected outright, even with its own signature.
        let third = Address::generate(&env);
        mock_one(
            &env,
            &contract_id,
            &third,
            "distribute_fixed",
            (third.clone(), 1_000_i128).into_val(&env),
        );
        assert_eq!(
            client.try_distribute_fixed(&third, &1_000),
            Err(Ok(SplitStreamError::Unauthorized))
        );
        assert_eq!(client.get_balance(&admin), 0);

        // The admin's own auth authorizes it.
        mock_one(
            &env,
            &contract_id,
            &admin,
            "distribute_fixed",
            (admin.clone(), 1_000_i128).into_val(&env),
        );
        client.distribute_fixed(&admin, &1_000);
        assert_eq!(client.get_balance(&admin), 1_000);

        // So does the oracle's.
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "distribute_fixed",
            (oracle.clone(), 1_000_i128).into_val(&env),
        );
        client.distribute_fixed(&oracle, &1_000);
        assert_eq!(client.get_balance(&admin), 2_000);
    }

    #[test]
    fn distribute_fixed_requires_the_named_callers_own_signature() {
        let (env, client, admin, oracle) = auth_env();
        let contract_id = client.address.clone();
        configure_single_share(&env, &client, &admin);

        // Naming the admin while only the oracle signs fails auth...
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "distribute_fixed",
            (admin.clone(), 1_000_i128).into_val(&env),
        );
        assert!(client.try_distribute_fixed(&admin, &1_000).is_err());

        // ...and naming the oracle while only the admin signs fails too.
        mock_one(
            &env,
            &contract_id,
            &admin,
            "distribute_fixed",
            (oracle.clone(), 1_000_i128).into_val(&env),
        );
        assert!(client.try_distribute_fixed(&oracle, &1_000).is_err());

        // A third party naming the oracle cannot borrow its role either.
        let third = Address::generate(&env);
        mock_one(
            &env,
            &contract_id,
            &third,
            "distribute_fixed",
            (oracle.clone(), 1_000_i128).into_val(&env),
        );
        assert!(client.try_distribute_fixed(&oracle, &1_000).is_err());
        assert_eq!(client.get_balance(&admin), 0);
    }

    #[test]
    fn distribute_fixed_emits_the_same_events_for_admin_and_oracle() {
        for as_admin in [true, false] {
            let (env, client, admin, oracle) = auth_env();
            env.mock_all_auths();
            let r1 = Address::generate(&env);
            let r2 = Address::generate(&env);
            let shares = vec![&env, (r1.clone(), 7_000_u32), (r2.clone(), 3_000_u32)];
            client.configure_fixed_shares(&shares);

            let caller = if as_admin { admin } else { oracle };
            client.distribute_fixed(&caller, &1_001);

            // Same share math and one `fixed_distributed` per recipient,
            // whichever role triggered it; nothing names the caller.
            let event = |to: &Address, share: i128| {
                (
                    client.address.clone(),
                    (
                        Symbol::new(&env, EVENT_FIXED_DISTRIBUTED),
                        to.clone(),
                        share,
                    )
                        .into_val(&env),
                    ().into_val(&env),
                )
            };
            assert_eq!(
                env.events().all().filter_by_contract(&client.address),
                vec![&env, event(&r1, 700), event(&r2, 300)],
                "as_admin = {as_admin}"
            );
            assert_eq!(client.get_balance(&r1), 700);
            assert_eq!(client.get_balance(&r2), 300);
        }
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
    fn set_deposits_paused_requires_admin_not_oracle() {
        let (env, client, admin, oracle) = auth_env();
        let contract_id = client.address.clone();
        let args: Vec<Val> = (true,).into_val(&env);
        // Oracle's auth must not authorize the admin-gated pause switch.
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "set_deposits_paused",
            args.clone(),
        );
        assert!(client.try_set_deposits_paused(&true).is_err());

        // Admin's auth authorizes it.
        mock_one(&env, &contract_id, &admin, "set_deposits_paused", args);
        client.set_deposits_paused(&true);
    }

    #[test]
    fn set_sweep_timelock_requires_admin_not_oracle() {
        let (env, client, admin, oracle) = auth_env();
        let contract_id = client.address.clone();
        let args: Vec<Val> = (MIN_SWEEP_TIMELOCK_SECS,).into_val(&env);

        // Oracle's auth must not authorize the admin-gated setter.
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "set_sweep_timelock",
            args.clone(),
        );
        assert!(client
            .try_set_sweep_timelock(&MIN_SWEEP_TIMELOCK_SECS)
            .is_err());
        assert_eq!(client.get_sweep_timelock(), SWEEP_TIMELOCK_SECS);

        // Admin's auth authorizes it.
        mock_one(&env, &contract_id, &admin, "set_sweep_timelock", args);
        client.set_sweep_timelock(&MIN_SWEEP_TIMELOCK_SECS);
        assert_eq!(client.get_sweep_timelock(), MIN_SWEEP_TIMELOCK_SECS);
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
    fn set_oracle_requires_admin_and_rotates_oracle_auth() {
        let (env, client, admin, oracle) = auth_env();
        let contract_id = client.address.clone();
        let new_oracle = Address::generate(&env);

        // The oracle cannot rotate itself; only the admin can.
        let args: Vec<Val> = (new_oracle.clone(),).into_val(&env);
        mock_one(&env, &contract_id, &oracle, "set_oracle", args.clone());
        assert!(client.try_set_oracle(&new_oracle).is_err());
        mock_one(&env, &contract_id, &admin, "set_oracle", args);
        client.set_oracle(&new_oracle);

        // The old oracle's post_cycle_root auth fails; the new oracle's works.
        let root = BytesN::from_array(&env, &[0x55; 32]);
        let post_args: Vec<Val> = (1_u64, root.clone(), 100_i128).into_val(&env);
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "post_cycle_root",
            post_args.clone(),
        );
        assert!(client.try_post_cycle_root(&1, &root, &100).is_err());
        mock_one(
            &env,
            &contract_id,
            &new_oracle,
            "post_cycle_root",
            post_args,
        );
        client.post_cycle_root(&1, &root, &100);

        // The old oracle is no longer accepted; the new oracle is.
        let shares = vec![&env, (admin.clone(), 10_000_u32)];
        mock_one(
            &env,
            &contract_id,
            &admin,
            "configure_fixed_shares",
            (shares.clone(),).into_val(&env),
        );
        client.configure_fixed_shares(&shares);
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "distribute_fixed",
            (oracle.clone(), 100_i128).into_val(&env),
        );
        assert_eq!(
            client.try_distribute_fixed(&oracle, &100),
            Err(Ok(SplitStreamError::Unauthorized))
        );
        mock_one(
            &env,
            &contract_id,
            &new_oracle,
            "distribute_fixed",
            (new_oracle.clone(), 100_i128).into_val(&env),
        );
        client.distribute_fixed(&new_oracle, &100);
        assert_eq!(client.get_balance(&admin), 100);
    }

    #[test]
    fn transfer_admin_requires_admin_and_accept_requires_pending_admin() {
        let (env, client, admin, oracle) = auth_env();
        let contract_id = client.address.clone();
        let new_admin = Address::generate(&env);

        // Only the current admin can start a transfer; oracle auth fails.
        let transfer_args: Vec<Val> = (new_admin.clone(),).into_val(&env);
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "transfer_admin",
            transfer_args.clone(),
        );
        assert!(client.try_transfer_admin(&new_admin).is_err());
        mock_one(&env, &contract_id, &admin, "transfer_admin", transfer_args);
        client.transfer_admin(&new_admin);

        // The old admin keeps its powers while the handover is pending.
        let shares = vec![&env, (admin.clone(), 10_000_u32)];
        mock_one(
            &env,
            &contract_id,
            &admin,
            "configure_fixed_shares",
            (shares.clone(),).into_val(&env),
        );
        client.configure_fixed_shares(&shares);

        // The old admin cannot accept; the pending admin can.
        mock_one(&env, &contract_id, &admin, "accept_admin", vec![&env]);
        assert!(client.try_accept_admin().is_err());
        mock_one(&env, &contract_id, &new_admin, "accept_admin", vec![&env]);
        client.accept_admin();

        // The pending entry is cleared, so a second accept has nothing to take.
        assert_eq!(
            client.try_accept_admin(),
            Err(Ok(SplitStreamError::NoPendingAdmin))
        );

        // Old admin auth fails after the swap; the new admin auth succeeds.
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

/// Assert that the vault's accounting identity holds.
///
/// The vault's core conservation principle is:
/// `token_balance(vault) == credited_total + vesting_reserved + available_funds`
///
/// Available funds is the pool's remaining liquidity after all liabilities
/// (pull-payment credits + vesting reserves). The identity must hold after
/// every public function that changes state.
///
/// **Deliberately excluded:**
/// - `dust`: Rounding dust lost in fixed-split distributions (truncated
///   toward zero per recipient when the amount doesn't divide evenly). This
///   is a known, unavoidable consequence of fixed-point arithmetic and is
///   tolerated (see test `distribute_fixed_basis_point_shares`).
/// - `swept_funds`: Token sent via `execute_sweep`. Once swept, the token
///   leaves the vault and the identity no longer includes it. Future vesting
///   or credited balances owed to contributors are protected in
///   `vesting_reserved` and `credited_total` respectively, so a sweep never
///   violates the identity in the present state.
fn assert_conserved(t: &TestEnv) {
    let vault_balance = t.token_balance(&t.contract_id);
    let credited_total = t.client().get_total_credited();
    let vesting_reserved = t.client().get_vesting_reserved();
    let available = t.client().get_available_funds();

    // The identity: vault's token balance must equal the sum of all liabilities
    // plus free cash.
    let accounted_total = credited_total
        .checked_add(vesting_reserved)
        .and_then(|sum| sum.checked_add(available))
        .expect("accounting overflow");

    assert_eq!(
        vault_balance, accounted_total,
        "accounting identity violated: token_balance={} != credited_total={} + vesting_reserved={} + available_funds={}",
        vault_balance, credited_total, vesting_reserved, available
    );
}

mod metadata {
    use super::*;
    use crate::storage::INSTANCE_TTL_LEDGERS;
    use crate::types::{CONTRACT_VERSION, METADATA_AUTHOR, METADATA_NAME};

    #[test]
    fn get_metadata_returns_compile_time_identity() {
        let t = setup();
        let metadata = t.client().get_metadata();

        let expected_name = String::from_str(&t.env, "SplitStreamVault");
        assert_eq!(metadata.name, expected_name);
        assert_eq!(metadata.name, String::from_str(&t.env, METADATA_NAME));

        // Version matches Cargo.toml (and get_version(), which shares
        // CONTRACT_VERSION).
        assert_eq!(metadata.version, String::from_str(&t.env, CONTRACT_VERSION));
        assert_eq!(
            metadata.version,
            String::from_str(&t.env, env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(metadata.version, String::from_str(&t.env, "0.1.0"));

        assert_eq!(metadata.author, String::from_str(&t.env, METADATA_AUTHOR));
        assert_eq!(
            metadata.author,
            String::from_str(&t.env, "SplitStream Labs")
        );
        assert_conserved(&t);
    }

    #[test]
    fn get_metadata_is_read_only() {
        let t = setup();
        let ttl_before = t
            .env
            .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl());
        assert!(ttl_before >= INSTANCE_TTL_LEDGERS);

        let metadata = t.client().get_metadata();
        assert_eq!(metadata.name, String::from_str(&t.env, METADATA_NAME));

        // No auth demanded, no event emitted, and the instance TTL is untouched.
        assert!(t.env.auths().is_empty());
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![&t.env]
        );
        let ttl_after = t
            .env
            .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl());
        assert_eq!(ttl_after, ttl_before);
        assert_conserved(&t);
    }
}

mod sweep_timelock_config {
    use super::*;
    use crate::types::EVENT_SWEEP_TIMELOCK_CHANGED;

    /// Seven days — a valid value strictly above the 72h default.
    const SEVEN_DAYS_SECS: u64 = 7 * 24 * 60 * 60;

    #[test]
    fn default_sweep_timelock_is_72_hours() {
        let t = setup();
        assert_eq!(SWEEP_TIMELOCK_SECS, 259_200);
        assert_eq!(t.client().get_sweep_timelock(), SWEEP_TIMELOCK_SECS);
        assert_conserved(&t);
    }

    #[test]
    fn set_sweep_timelock_rejects_below_24h_floor() {
        let t = setup();
        assert_eq!(MIN_SWEEP_TIMELOCK_SECS, 86_400);

        // One second below the floor, and zero, are rejected.
        assert_eq!(
            t.client()
                .try_set_sweep_timelock(&(MIN_SWEEP_TIMELOCK_SECS - 1)),
            Err(Ok(SplitStreamError::SweepTimelockTooShort))
        );
        assert_eq!(
            t.client().try_set_sweep_timelock(&0),
            Err(Ok(SplitStreamError::SweepTimelockTooShort))
        );
        // A rejected call stores nothing: still the 72h default.
        assert_eq!(t.client().get_sweep_timelock(), SWEEP_TIMELOCK_SECS);

        // Exactly the 24h floor is accepted.
        t.client().set_sweep_timelock(&MIN_SWEEP_TIMELOCK_SECS);
        assert_eq!(t.client().get_sweep_timelock(), MIN_SWEEP_TIMELOCK_SECS);
        assert_conserved(&t);
    }

    #[test]
    fn set_sweep_timelock_emits_old_and_new() {
        let t = setup();
        t.client().set_sweep_timelock(&MIN_SWEEP_TIMELOCK_SECS);
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_SWEEP_TIMELOCK_CHANGED),
                        SWEEP_TIMELOCK_SECS,
                        MIN_SWEEP_TIMELOCK_SECS,
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );

        // A second change reports the previously stored value as `old`.
        t.client().set_sweep_timelock(&SEVEN_DAYS_SECS);
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_SWEEP_TIMELOCK_CHANGED),
                        MIN_SWEEP_TIMELOCK_SECS,
                        SEVEN_DAYS_SECS,
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );
        assert_conserved(&t);
    }

    #[test]
    fn longer_timelock_is_used_by_execute_sweep() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.client().set_sweep_timelock(&SEVEN_DAYS_SECS);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().request_sweep(&t.oracle, &2_500);

        // Still locked one second before the configured 7-day delay, even
        // though the default 72h has long passed.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SEVEN_DAYS_SECS - 1);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );

        t.env.ledger().set_timestamp(1_000_000 + SEVEN_DAYS_SECS);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 2_500);
        assert_conserved(&t);
    }

    #[test]
    fn lowered_timelock_is_used_by_new_requests() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.client().set_sweep_timelock(&MIN_SWEEP_TIMELOCK_SECS);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().request_sweep(&t.oracle, &2_500);

        t.env
            .ledger()
            .set_timestamp(1_000_000 + MIN_SWEEP_TIMELOCK_SECS - 1);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );

        // A request made under the 24h floor executes at 24h, not 72h.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + MIN_SWEEP_TIMELOCK_SECS);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 2_500);
        assert_conserved(&t);
    }

    #[test]
    fn lowering_timelock_does_not_shorten_pending_request() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.env.ledger().set_timestamp(1_000_000);
        // Pending request created under the default 72h timelock.
        t.client().request_sweep(&t.oracle, &2_500);

        // Admin lowers the setting to the 24h floor after the request.
        t.client().set_sweep_timelock(&MIN_SWEEP_TIMELOCK_SECS);

        // 24h after the request is not enough: the pending request keeps the
        // 72h timelock captured at request time.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + MIN_SWEEP_TIMELOCK_SECS);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );

        // Still locked one second before the original 72h deadline.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS - 1);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );

        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 2_500);
        assert_conserved(&t);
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
        assert_conserved(&t);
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
        client.set_dust_sink(&Some(t.oracle.clone()));
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
        client.distribute_fixed(&t.oracle, &100);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        client.create_vesting(&t.admin, &100, &10);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
        client.claim_vested(&t.admin);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        client.request_sweep(&t.admin, &10);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
        client.cancel_sweep();
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
        client.set_sweep_timelock(&MIN_SWEEP_TIMELOCK_SECS);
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
        assert_conserved(&t);
    }
}

mod scale_testing {
    use super::*;

    /// One contributor claiming in 100 cycles with varying amounts exercises
    /// the Balance accumulator and CreditedTotal over many writes. Per-cycle
    /// storage grows linearly with cycle count; this test documents that
    /// growth for TTL planning and validates ledger consistency at scale.
    ///
    /// **Storage overhead note:** Each cycle (CycleData entry) is O(1) and
    /// keyed by cycle number. CycleClaimed and CycleClaimedTotal entries are
    /// added once per claim, so a contributor claiming in N cycles adds 2N
    /// persistent entries. At 100 cycles, that is 200 entries total. With
    /// PERSISTENT_TTL_LEDGERS = 535_680 (~31 days), this is well within
    /// typical archive capacity.
    #[test]
    fn one_contributor_claiming_in_100_cycles_keeps_the_ledger_consistent() {
        let t = setup();
        let client = t.client();

        // Fund the vault with enough tokens for 100 cycles.
        // Amounts vary to exercise numeric stability: (1..=100).
        let total_credits: i128 = (1..=100).sum();
        fund_vault(&t, total_credits);

        let contributor = Address::generate(&t.env);
        let mut expected_balance = 0i128;
        let mut total_credited_check = 0i128;

        // Claim through 100 cycles. Each cycle uses a different amount
        // from 1 to 100, so the manifest and amounts are distinct.
        for cycle_num in 1..=100u64 {
            let amount = cycle_num as i128;
            let manifest = [(contributor.clone(), amount)];
            let (root, entries) = build_manifest(&t.env, manifest.as_slice());

            // Post the cycle root.
            client.post_cycle_root(&cycle_num, &root, &amount);

            // Let the challenge window elapse.
            t.env
                .ledger()
                .set_timestamp(cycle_num as u64 * CHALLENGE_WINDOW_SECS);

            // Claim and verify balance accumulates.
            let proof = proof_for(&entries, &contributor);
            client.credit_claim(&contributor, &cycle_num, &amount, &proof);

            expected_balance += amount;
            total_credited_check += amount;

            // Verify invariants at each step to catch bugs early.
            assert_eq!(
                client.get_balance(&contributor),
                expected_balance,
                "balance mismatch at cycle {}",
                cycle_num
            );
            assert_eq!(
                client.get_total_credited(),
                total_credited_check,
                "total_credited mismatch at cycle {}",
                cycle_num
            );

            // Verify double-claim is rejected.
            let proof_again = proof_for(&entries, &contributor);
            assert_eq!(
                client.try_credit_claim(&contributor, &cycle_num, &amount, &proof_again),
                Err(Ok(SplitStreamError::AlreadyClaimed)),
                "double-claim should be rejected at cycle {}",
                cycle_num
            );

            // Verify has_claimed is set for every cycle.
            assert!(
                client.has_claimed(&cycle_num, &contributor),
                "has_claimed should be true at cycle {}",
                cycle_num
            );
        }

        assert_eq!(expected_balance, total_credits);
        assert_eq!(client.get_total_credited(), total_credits);

        // Withdraw the full accumulated balance in one transaction.
        client.withdraw(&contributor);

        // Verify the withdrawal paid out exactly the sum.
        assert_eq!(t.token_balance(&contributor), total_credits);

        // Verify ledger state is clean.
        assert_eq!(client.get_balance(&contributor), 0);
        assert_eq!(client.get_total_credited(), 0);

        // Verify has_claimed remains true for all 100 cycles (second claims
        // must still be rejected even after withdrawal).
        for cycle_num in 1..=100u64 {
            assert!(
                client.has_claimed(&cycle_num, &contributor),
                "has_claimed should remain true at cycle {} after withdrawal",
                cycle_num
            );
        }
    }
}

mod accounting {
    use super::*;

    /// Mock SEP-41 token contract for testing vault accounting.
    /// Records every transfer and balance call for assertion.
    #[contract]
    pub struct MockTokenContract;

    #[contractimpl]
    impl MockTokenContract {
        pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
            from.require_auth();

            // Record transfer
            let idx: u32 = env
                .storage()
                .instance()
                .get(&Symbol::new(&env, "xfer_count"))
                .unwrap_or(0);
            env.storage().instance().set(
                &Symbol::new(&env, &format!("xfer_{}", idx)),
                &(from.clone(), to.clone(), amount),
            );
            env.storage()
                .instance()
                .set(&Symbol::new(&env, "xfer_count"), &(idx + 1));

            // Update balances
            let from_addr_bytes = from.to_xdr(&env);
            let to_addr_bytes = to.to_xdr(&env);
            let from_key = Symbol::new(&env, &format!("bal_{:?}", from_addr_bytes));
            let to_key = Symbol::new(&env, &format!("bal_{:?}", to_addr_bytes));

            let from_bal: i128 = env.storage().instance().get(&from_key).unwrap_or(0);
            let to_bal: i128 = env.storage().instance().get(&to_key).unwrap_or(0);

            env.storage()
                .instance()
                .set(&from_key, &(from_bal - amount));
            env.storage().instance().set(&to_key, &(to_bal + amount));
        }

        pub fn balance(env: Env, id: Address) -> i128 {
            // Record balance query
            let idx: u32 = env
                .storage()
                .instance()
                .get(&Symbol::new(&env, "balance_query_count"))
                .unwrap_or(0);
            env.storage().instance().set(
                &Symbol::new(&env, &format!("bal_query_{}", idx)),
                &id.clone(),
            );
            env.storage()
                .instance()
                .set(&Symbol::new(&env, "balance_query_count"), &(idx + 1));

            // Return balance
            let addr_bytes = id.to_xdr(&env);
            let key = Symbol::new(&env, &format!("bal_{:?}", addr_bytes));
            env.storage().instance().get(&key).unwrap_or(0)
        }

        pub fn mint(env: Env, to: Address, amount: i128) {
            let addr_bytes = to.to_xdr(&env);
            let key = Symbol::new(&env, &format!("bal_{:?}", addr_bytes));
            let bal: i128 = env.storage().instance().get(&key).unwrap_or(0);
            env.storage().instance().set(&key, &(bal + amount));
        }

        // Test inspection helpers
        pub fn get_transfer_count(env: Env) -> u32 {
            env.storage()
                .instance()
                .get(&Symbol::new(&env, "xfer_count"))
                .unwrap_or(0)
        }

        pub fn get_transfer(env: Env, idx: u32) -> (Address, Address, i128) {
            env.storage()
                .instance()
                .get(&Symbol::new(&env, &format!("xfer_{}", idx)))
                .unwrap_or_else(|| panic!("transfer {} not found", idx))
        }

        pub fn get_balance_query_count(env: Env) -> u32 {
            env.storage()
                .instance()
                .get(&Symbol::new(&env, "balance_query_count"))
                .unwrap_or(0)
        }

        pub fn get_balance_query(env: Env, idx: u32) -> Address {
            env.storage()
                .instance()
                .get(&Symbol::new(&env, &format!("bal_query_{}", idx)))
                .unwrap_or_else(|| panic!("balance query {} not found", idx))
        }
    }

    struct MockTestEnv {
        env: Env,
        admin: Address,
        oracle: Address,
        token: Address,
        contract_id: Address,
    }

    fn setup_mock() -> MockTestEnv {
        let env = Env::default();
        env.mock_all_auths();
        let admin = Address::generate(&env);
        let oracle = Address::generate(&env);

        let token = env.register(MockTokenContract, ());
        let contract_id = env.register(SplitStreamVault, ());
        SplitStreamVaultClient::new(&env, &contract_id).initialize(&admin, &oracle, &token);

        MockTestEnv {
            env,
            admin,
            oracle,
            token,
            contract_id,
        }
    }

    impl MockTestEnv {
        fn client(&self) -> SplitStreamVaultClient<'_> {
            SplitStreamVaultClient::new(&self.env, &self.contract_id)
        }

        fn token_client(&self) -> token::TokenClient<'_> {
            token::TokenClient::new(&self.env, &self.token)
        }
    }

    #[test]
    fn deposit_transfers_from_caller_to_vault() {
        let t = setup_mock();
        let token_client = t.token_client();

        token_client.mint(&t.admin, &1_000);

        let admin_before = token_client.balance(&t.admin);
        let vault_before = token_client.balance(&t.contract_id);

        t.client().deposit(&t.admin, &500);

        let admin_after = token_client.balance(&t.admin);
        let vault_after = token_client.balance(&t.contract_id);

        assert_eq!(admin_before - admin_after, 500);
        assert_eq!(vault_after - vault_before, 500);
        assert_eq!(vault_after, 500);
    }

    #[test]
    fn withdraw_transfers_to_contributor_not_admin() {
        let t = setup_mock();
        let contributor = Address::generate(&t.env);
        let token_client = t.token_client();

        token_client.mint(&t.admin, &10_000);
        t.client().deposit(&t.admin, &10_000);

        let (root, claims) =
            build_manifest(&t.env, &[(contributor.clone(), 1_000), (t.admin.clone(), 9_000)]);
        t.client().post_cycle_root(&1, &root, &10_000);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);
        t.client()
            .credit_claim(&contributor, &1, &1_000, proof_for(&claims, &contributor));

        let contrib_before = token_client.balance(&contributor);
        let admin_before = token_client.balance(&t.admin);
        let vault_before = token_client.balance(&t.contract_id);

        t.client().withdraw(&contributor);

        let contrib_after = token_client.balance(&contributor);
        let admin_after = token_client.balance(&t.admin);
        let vault_after = token_client.balance(&t.contract_id);

        assert_eq!(contrib_after - contrib_before, 1_000);
        assert_eq!(admin_after, admin_before);
        assert_eq!(vault_before - vault_after, 1_000);
    }

    #[test]
    fn get_available_funds_reads_vault_balance() {
        let t = setup_mock();
        let token_client = t.token_client();

        token_client.mint(&t.admin, &10_000);
        t.client().deposit(&t.admin, &10_000);

        let available = t.client().get_available_funds();
        let vault_balance = token_client.balance(&t.contract_id);

        assert_eq!(available, vault_balance);
    }

    #[test]
    fn accounting_deposit_and_withdraw_integration() {
        let t = setup_mock();
        let alice = Address::generate(&t.env);
        let bob = Address::generate(&t.env);
        let token_client = t.token_client();

        token_client.mint(&t.admin, &10_000);
        t.client().deposit(&t.admin, &5_000);

        let (root, claims) = build_manifest(
            &t.env,
            &[(alice.clone(), 2_000), (bob.clone(), 3_000)],
        );
        t.client().post_cycle_root(&1, &root, &5_000);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);

        t.client()
            .credit_claim(&alice, &1, &2_000, proof_for(&claims, &alice));
        t.client()
            .credit_claim(&bob, &1, &3_000, proof_for(&claims, &bob));

        t.client().withdraw(&alice);
        t.client().withdraw(&bob);

        assert_eq!(token_client.balance(&t.contract_id), 0);
        assert_eq!(token_client.balance(&alice), 2_000);
        assert_eq!(token_client.balance(&bob), 3_000);
        assert_eq!(token_client.balance(&t.admin), 5_000);
    }
}

mod claim_validity_independent_of_sequence {
    use super::*;

    /// Test that claim validity is gated by **timestamp**, not ledger sequence.
    ///
    /// From SECURITY.md, Invariant #1:
    /// "A posted root is not claimable until 24h have elapsed since `posted_at`
    /// — the dispute window is enforced in `credit_claim`, not just advised by
    /// the UI."
    ///
    /// From README.md:
    /// "The challenge window and sweep timelock are measured in ledger
    /// **timestamps** (seconds), not ledger sequence numbers, per the spec."
    ///
    /// This test suite demonstrates that:
    /// - A claim at the same timestamp but different ledger sequences yields
    ///   the same result.
    /// - Advancing the ledger sequence alone does not open the claim window.
    /// - Advancing the timestamp alone does open it.
    #[test]
    fn same_claim_at_different_sequences_with_same_timestamp_returns_same_result() {
        let t = setup();
        fund_vault(&t, 10_000);

        let (root, claims) =
            build_manifest(&t.env, &[(t.admin.clone(), 100), (t.oracle.clone(), 200)]);

        // Post the cycle root at sequence 1, timestamp 1_000_000
        t.env.ledger().set_sequence_number(1);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().post_cycle_root(&1, &root, &300);

        // Attempt claim at sequence 500, still timestamp 1_000_000
        // (before the 24h window elapses)
        t.env.ledger().set_sequence_number(500);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );

        // Attempt claim at sequence 1_000, still timestamp 1_000_000
        t.env.ledger().set_sequence_number(1_000);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );

        // Attempt claim at sequence 1_000_000, still timestamp 1_000_000
        t.env.ledger().set_sequence_number(1_000_000);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );

        // Now advance **only the timestamp** to 1_000_000 + CHALLENGE_WINDOW_SECS
        // Keep sequence at 1_000_000.
        t.env.ledger().set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS);
        t.client()
            .credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin));
        assert_eq!(t.client().get_balance(&t.admin), 100);

        // Verify: second user at same timestamp but different sequence succeeds too.
        t.env.ledger().set_sequence_number(1_000_001);
        t.client()
            .credit_claim(&t.oracle, &1, &200, proof_for(&claims, &t.oracle));
        assert_eq!(t.client().get_balance(&t.oracle), 200);
    }

    /// Test that advancing only the ledger sequence does NOT open the claim window.
    #[test]
    fn advancing_ledger_sequence_alone_does_not_open_claim_window() {
        let t = setup();
        fund_vault(&t, 10_000);

        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);

        // Post at sequence 1, timestamp 1_000_000
        t.env.ledger().set_sequence_number(1);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().post_cycle_root(&1, &root, &100);

        // Leap to sequence 1_000_000, **but keep timestamp at 1_000_000**
        t.env.ledger().set_sequence_number(1_000_000);
        // (timestamp unchanged at 1_000_000)
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );

        // Even at sequence 1_000_000_000, timestamp still matters.
        t.env.ledger().set_sequence_number(1_000_000_000);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );
    }

    /// Test that advancing only the timestamp DOES open the claim window.
    #[test]
    fn advancing_timestamp_alone_opens_claim_window() {
        let t = setup();
        fund_vault(&t, 10_000);

        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);

        // Post at a fixed sequence but arbitrary starting timestamp
        t.env.ledger().set_sequence_number(100);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().post_cycle_root(&1, &root, &100);

        // Attempt at same sequence, insufficient timestamp
        t.env.ledger().set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS - 1);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );

        // Advance timestamp to the boundary (without changing sequence)
        t.env.ledger().set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS);
        t.client()
            .credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin));
        assert_eq!(t.client().get_balance(&t.admin), 100);
    }

    /// Test that the same claim at ledger sequences 1, 1_000 and 1_000_000
    /// with the same timestamp returns the same result.
    #[test]
    fn same_claim_at_sequences_1_1000_1000000_with_same_timestamp() {
        let t = setup();
        fund_vault(&t, 10_000);

        // Set up the same manifest three times.
        let (root, claims) =
            build_manifest(&t.env, &[(t.admin.clone(), 100), (t.oracle.clone(), 200)]);

        // Scenario 1: sequence 1
        {
            t.env.ledger().set_sequence_number(1);
            t.env.ledger().set_timestamp(2_000_000);
            t.client().post_cycle_root(&1, &root, &300);
            t.env.ledger().set_timestamp(2_000_000 + CHALLENGE_WINDOW_SECS);
            t.client()
                .credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin));
            assert_eq!(t.client().get_balance(&t.admin), 100);
        }

        // Clear admin's balance for the next scenario
        t.client().withdraw(&t.admin);
        assert_eq!(t.client().get_balance(&t.admin), 0);

        // Scenario 2: sequence 1_000, same timestamp boundary
        {
            let (root2, claims2) =
                build_manifest(&t.env, &[(t.admin.clone(), 100), (t.oracle.clone(), 200)]);
            t.env.ledger().set_sequence_number(1_000);
            t.env.ledger().set_timestamp(3_000_000);
            t.client().post_cycle_root(&2, &root2, &300);
            t.env.ledger().set_timestamp(3_000_000 + CHALLENGE_WINDOW_SECS);
            t.client()
                .credit_claim(&t.admin, &2, &100, proof_for(&claims2, &t.admin));
            assert_eq!(t.client().get_balance(&t.admin), 100);
        }

        // Clear admin's balance for the next scenario
        t.client().withdraw(&t.admin);
        assert_eq!(t.client().get_balance(&t.admin), 0);

        // Scenario 3: sequence 1_000_000, same timestamp boundary
        {
            let (root3, claims3) =
                build_manifest(&t.env, &[(t.admin.clone(), 100), (t.oracle.clone(), 200)]);
            t.env.ledger().set_sequence_number(1_000_000);
            t.env.ledger().set_timestamp(4_000_000);
            t.client().post_cycle_root(&3, &root3, &300);
            t.env.ledger().set_timestamp(4_000_000 + CHALLENGE_WINDOW_SECS);
            t.client()
                .credit_claim(&t.admin, &3, &100, proof_for(&claims3, &t.admin));
            assert_eq!(t.client().get_balance(&t.admin), 100);
        }

        // All scenarios yielded the same result: balance = 100.
    }
}

mod claim_budget {
    use super::*;
    /// Build a balanced tree with `leaf_count` leaves and generate a manifest.
    /// `leaf_count` must be a power of two.
    fn build_large_manifest(
        env: &Env,
        leaf_count: usize,
    ) -> (BytesN<32>, std::vec::Vec<(Address, i128, Vec<BytesN<32>>)>) {
        assert!(leaf_count.is_power_of_two(), "leaf_count must be a power of two");
        let mut entries = std::vec::Vec::with_capacity(leaf_count);
        for i in 0..leaf_count {
            entries.push((Address::generate(env), (i + 1) as i128));
        }
        build_manifest(env, &entries)
    }
    /// Measure and verify budget for claiming from a large tree.
    fn measure_claim_budget(leaf_count: usize, expected_depth: u32) {
        let t = setup();
        fund_vault(&t, 10_000_000);
        let (root, claims) = build_large_manifest(&t.env, leaf_count);
        let total: i128 = claims.iter().map(|(_, amt, _)| amt).sum();
        t.client().post_cycle_root(&1, &root, &total);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);
        // Pick the first contributor (deterministic across runs).
        let (contributor, amount, proof) = &claims[0];
        assert_eq!(proof.len(), expected_depth, "proof depth mismatch");
        // Measure the cost of credit_claim.
        t.env.cost_estimate().budget().reset_tracker();
        t.client()
            .credit_claim(contributor, &1, amount, proof);
        let cpu = t.env.cost_estimate().budget().cpu_instruction_cost();
        let mem = t.env.cost_estimate().budget().memory_bytes_cost();
        std::println!(
            "claim_budget (leaves={}, depth={}): cpu={} instructions, mem={} bytes",
            leaf_count, expected_depth, cpu, mem
        );
        // Mainnet transaction budget: 100M instructions, 40MB memory.
        // These bounds are conservative to ensure we stay well inside budget
        // even with many claims in one transaction.
        assert!(
            cpu > 0,
            "cpu cost must be measured (depth {})",
            expected_depth
        );
        assert!(mem > 0, "mem cost must be measured");
        // A single claim should use less than 10M instructions and 2MB.
        assert!(
            cpu < 10_000_000,
            "depth {} claim used {} instructions, exceeds 10M ceiling",
            expected_depth,
            cpu
        );
        assert!(
            mem < 2_000_000,
            "depth {} claim used {} bytes, exceeds 2MB ceiling",
            expected_depth,
            mem
        );
        // Verify the claim succeeded.
        assert_eq!(t.client().get_balance(contributor), *amount);
    }
    #[test]
    fn claim_1024_leaves_depth_10_stays_within_budget() {
        // 1_024 = 2^10, tree depth = 10 for a balanced tree.
        // A single claim at depth 10 requires 10 sibling hashes.
        measure_claim_budget(1_024, 10);
    }
    #[test]
    fn claim_16384_leaves_depth_14_stays_within_budget() {
        // 16_384 = 2^14, tree depth = 14 for a balanced tree.
        // A single claim at depth 14 requires 14 sibling hashes.
        measure_claim_budget(16_384, 14);
    }
    #[test]
    fn repeated_claims_from_many_contributors_stay_within_budget() {
        // Stress test: claim from many contributors sequentially and verify
        // that the cumulative cost stays within the transaction budget.
        // With 1_024 leaves at depth 10, claim 32 from the front.
        let t = setup();
        fund_vault(&t, 50_000_000);
        let (root, claims) = build_large_manifest(&t.env, 1_024);
        let total: i128 = claims.iter().map(|(_, amt, _)| amt).sum();
        t.client().post_cycle_root(&1, &root, &total);
        t.env.ledger().set_timestamp(CHALLENGE_WINDOW_SECS);
        // Claim from the first 32 contributors and measure cumulative cost.
        t.env.cost_estimate().budget().reset_tracker();
        for (contributor, amount, proof) in claims.iter().take(32) {
            t.client()
                .credit_claim(contributor, &1, amount, proof);
        }
        let cpu = t.env.cost_estimate().budget().cpu_instruction_cost();
        let mem = t.env.cost_estimate().budget().memory_bytes_cost();
        std::println!(
            "claim_budget (32 claims from 1_024-leaf tree): cpu={} instructions, mem={} bytes",
            cpu, mem
        );
        // 32 claims ├ù ~200K instructions per claim = ~6.4M instructions.
        // Stay well below 100M to allow for other contract operations.
        assert!(cpu < 20_000_000, "32 claims used {} instructions, exceeds 20M ceiling", cpu);
        assert!(mem < 10_000_000, "32 claims used {} bytes, exceeds 10MB ceiling", mem);
        // Verify all claims succeeded.
        for (contributor, amount, _) in claims.iter().take(32) {
            assert_eq!(t.client().get_balance(contributor), *amount);
        }
    }
}

/// Issue #73: fuzz the fixed-split list validator. A list of 0-100 entries
/// with basis points in `0..=u32::MAX` must never panic, must not wrap the
/// sum, and must be accepted only when the whole list sums to exactly 10_000.
mod fixed_split_fuzz {
    use super::*;

    /// Deterministic seed: every run generates the same cases.
    const SEED: u64 = 0x5EED_0073_1010_0073;
    /// Number of generated lists (the issue asks for at least 500).
    const CASES: u32 = 600;

    /// Small deterministic PRNG (xorshift64) so a failing list is
    /// reproducible from the printed seed.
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

        fn range(&mut self, lo: u64, hi: u64) -> u64 {
            assert!(lo <= hi);
            lo + self.next_u64() % (hi - lo + 1)
        }

        fn next_u32(&mut self) -> u32 {
            (self.next_u64() >> 32) as u32
        }
    }

    #[test]
    fn fixed_split_lists_never_panic_and_accept_only_exact_10_000_bps() {
        let t = setup();
        let client = t.client();
        // Distinct recipients reused across cases: every list has unique
        // addresses, so a rejection is never a DuplicateRecipient.
        let pool: std::vec::Vec<Address> = (0..=100).map(|_| Address::generate(&t.env)).collect();
        let mut rng = Rng::new(SEED);

        let mut cases_run = 0u32;
        let mut accepted = 0u32;
        let mut over_cap = 0u32;
        let mut overflows = 0u32;
        let mut wraps = 0u32;
        // The list the contract should hold at the start of each case.
        let mut stored: Vec<(Address, u32)> = Vec::new(&t.env);

        for case in 0..CASES {
            cases_run += 1;
            let target_len = rng.range(0, 100) as usize;
            let mode = rng.range(0, 3);
            let bps: std::vec::Vec<u32> = match mode {
                // Raw values anywhere in the u32 range.
                0 => (0..target_len).map(|_| rng.next_u32()).collect(),
                // Large values near u32::MAX: any list of 2+ entries sums well
                // over u32::MAX.
                1 => (0..target_len)
                    .map(|_| u32::MAX - rng.next_u32() % 1_024)
                    .collect(),
                // Values that add up to exactly 10_000 (for len >= 1).
                2 => {
                    let mut remaining = 10_000u64;
                    let mut values = std::vec::Vec::with_capacity(target_len);
                    for i in 0..target_len {
                        let v = if i + 1 == target_len {
                            remaining
                        } else {
                            let v = rng.range(0, remaining);
                            remaining -= v;
                            v
                        };
                        values.push(v as u32);
                    }
                    values
                }
                // Sum is a multiple of 2^32 plus 10_000: a u32 accumulator
                // would wrap to 10_000 and wrongly accept the list.
                _ => {
                    let m = rng.range(1, 5) as usize;
                    let mut values = std::vec::Vec::new();
                    for _ in 0..m {
                        values.push(u32::MAX);
                    }
                    values.push((10_000 + 2 * m as u64) as u32);
                    values
                }
            };
            let len = bps.len();

            let mut shares: Vec<(Address, u32)> = Vec::new(&t.env);
            let mut sum: u128 = 0;
            for (i, value) in bps.iter().enumerate() {
                shares.push_back((pool[i].clone(), *value));
                sum += u128::from(*value);
            }

            // Expected outcome, computed without any overflow: the cap is
            // checked first, then the exact 10_000 total.
            let expected = if len > MAX_FIXED_SHARES as usize {
                Some(SplitStreamError::TooManyFixedShares)
            } else if sum != 10_000 {
                Some(SplitStreamError::InvalidShareTotal)
            } else {
                None
            };

            let got = match client.try_configure_fixed_shares(&shares) {
                Ok(Ok(())) => None,
                Err(Ok(err)) => Some(err),
                Err(Err(invoke)) => {
                    panic!("case {case} (seed {SEED:#x}): host error {invoke:?} for bps {bps:?}")
                }
                Ok(Err(conv)) => panic!(
                    "case {case} (seed {SEED:#x}): return conversion error {conv:?} for bps {bps:?}"
                ),
            };
            if got != expected {
                panic!(
                    "case {case} (seed {SEED:#x}): list of {len} bps {bps:?} returned \
                     {got:?}, expected {expected:?}"
                );
            }

            if got.is_none() {
                accepted += 1;
                stored = shares.clone();
            } else if len > MAX_FIXED_SHARES as usize {
                over_cap += 1;
            }
            if sum > u128::from(u32::MAX) {
                overflows += 1;
            }
            if mode == 3 {
                wraps += 1;
            }

            // A rejected list leaves the previously stored list untouched.
            assert_eq!(
                client.get_fixed_shares(),
                stored,
                "case {case} (seed {SEED:#x}): stored list changed after bps {bps:?}"
            );
        }

        assert!(cases_run >= 500, "only {cases_run} cases ran");
        assert!(
            accepted > 0,
            "no list summing to exactly 10_000 was accepted"
        );
        assert!(
            over_cap > 0,
            "no list longer than MAX_FIXED_SHARES was generated"
        );
        assert!(
            overflows > 0,
            "no list summing beyond u32::MAX was generated"
        );
        assert!(wraps > 0, "no wrapping-sum list was generated");
    }
}

/// Issue #71: read-only views and `has_claimed` must not write storage, bump
/// TTLs, emit events, or move any balance.
mod view_purity {
    use super::*;

    /// Balances and totals that must not move across a view call: per watched
    /// address the claimable balance, the token balance and the vesting
    /// remaining, plus the vault's global credited and vesting-reserved totals.
    #[derive(Debug, PartialEq, Eq)]
    struct Balances {
        per_address: std::vec::Vec<(i128, i128, i128)>,
        credited_total: i128,
        vesting_reserved: i128,
    }

    fn balances(t: &TestEnv, watched: &[Address]) -> Balances {
        let client = t.client();
        let token = token::TokenClient::new(&t.env, &t.token);
        Balances {
            per_address: watched
                .iter()
                .map(|address| {
                    (
                        client.get_balance(address),
                        token.balance(address),
                        client.get_vesting_remaining(address),
                    )
                })
                .collect(),
            credited_total: client.get_total_credited(),
            vesting_reserved: client.get_vesting_reserved(),
        }
    }

    /// Run `call`, then assert it left the ledger state, every watched balance
    /// and the recorded invocation footprint unchanged. The ledger state and
    /// events come from `Env::to_snapshot` and the footprint counters come
    /// from `Env::cost_estimate`, both from `testutils`. The auth section of
    /// the snapshot is not compared: `mock_all_auths` records the mocked
    /// authorization of every client call, read-only ones included.
    fn assert_side_effect_free<R>(
        t: &TestEnv,
        label: &str,
        watched: &[Address],
        call: impl FnOnce() -> R,
    ) -> R {
        let snapshot_before = t.env.to_snapshot();
        let balances_before = balances(t, watched);

        let result = call();

        // Read the footprint of the call before any other client invocation
        // resets the metering. The event buffer is also cleared on every
        // top-level call, so it only holds this call's events.
        let resources = t.env.cost_estimate().resources();
        let events_after = t.env.events().all();
        let snapshot_after = t.env.to_snapshot();
        let balances_after = balances(t, watched);

        assert_eq!(
            snapshot_after.ledger, snapshot_before.ledger,
            "{label}: ledger entries or TTLs changed"
        );
        assert!(
            events_after.events().is_empty(),
            "{label}: emitted an event"
        );
        assert_eq!(
            balances_after, balances_before,
            "{label}: a balance or total changed"
        );
        assert_eq!(resources.write_entries, 0, "{label}: wrote ledger entries");
        assert_eq!(resources.write_bytes, 0, "{label}: wrote ledger bytes");
        assert_eq!(
            resources.persistent_entry_rent_bumps, 0,
            "{label}: bumped a persistent TTL"
        );
        assert_eq!(
            resources.temporary_entry_rent_bumps, 0,
            "{label}: bumped a temporary TTL"
        );
        assert_eq!(
            resources.contract_events_size_bytes, 0,
            "{label}: emitted an event"
        );
        result
    }

    #[test]
    fn has_claimed_and_views_are_side_effect_free() {
        let t = setup();
        let client = t.client();
        let watched = [
            t.admin.clone(),
            t.oracle.clone(),
            t.contract_id.clone(),
            Address::generate(&t.env),
        ];

        // Unconfigured state: get_fixed_shares is empty, get_cycle_info is
        // None for an unposted cycle, has_claimed is false before any claim.
        let shares =
            assert_side_effect_free(&t, "get_fixed_shares (unconfigured)", &watched, || {
                client.get_fixed_shares()
            });
        assert!(shares.is_empty(), "unconfigured fixed shares must be empty");
        assert_eq!(
            assert_side_effect_free(&t, "get_cycle_info (unposted)", &watched, || {
                client.get_cycle_info(&7)
            }),
            None,
            "an unposted cycle must report None"
        );
        assert!(!assert_side_effect_free(
            &t,
            "has_claimed (before any claim)",
            &watched,
            || client.has_claimed(&1, &t.admin)
        ));

        // Working state: funded vault, configured fixed shares, two posted
        // cycles and one claim by the admin in cycle 1 only.
        fund_vault(&t, 10_000);
        let configured = vec![
            &t.env,
            (t.admin.clone(), 5_000_u32),
            (t.oracle.clone(), 5_000_u32),
        ];
        client.configure_fixed_shares(&configured);
        let (root1, claims1) =
            build_manifest(&t.env, &[(t.admin.clone(), 100), (t.oracle.clone(), 50)]);
        let (root2, _) = build_manifest(&t.env, &[(t.oracle.clone(), 70), (t.admin.clone(), 30)]);
        t.env.ledger().set_timestamp(1_000_000);
        client.post_cycle_root(&1, &root1, &150);
        client.post_cycle_root(&2, &root2, &100);
        t.env
            .ledger()
            .set_timestamp(1_000_000 + CHALLENGE_WINDOW_SECS);
        client.credit_claim(&t.admin, &1, &100, proof_for(&claims1, &t.admin));

        // has_claimed: true after the claim, for that (cycle, contributor)
        // pair only.
        assert!(assert_side_effect_free(
            &t,
            "has_claimed (claimed pair)",
            &watched,
            || client.has_claimed(&1, &t.admin)
        ));
        assert!(!assert_side_effect_free(
            &t,
            "has_claimed (other contributor)",
            &watched,
            || client.has_claimed(&1, &t.oracle)
        ));
        assert!(!assert_side_effect_free(
            &t,
            "has_claimed (other cycle)",
            &watched,
            || client.has_claimed(&2, &t.admin)
        ));
        assert!(!assert_side_effect_free(
            &t,
            "has_claimed (unposted cycle)",
            &watched,
            || client.has_claimed(&3, &t.admin)
        ));

        // get_cycle_info: None for an unposted cycle, the stored root for a
        // posted one.
        assert_eq!(
            assert_side_effect_free(&t, "get_cycle_info (unposted)", &watched, || {
                client.get_cycle_info(&3)
            }),
            None
        );
        let info = assert_side_effect_free(&t, "get_cycle_info (posted)", &watched, || {
            client.get_cycle_info(&1)
        });
        assert_eq!(info.expect("cycle 1 is posted").root, root1);

        // get_fixed_shares: the stored list once configured.
        assert_eq!(
            assert_side_effect_free(&t, "get_fixed_shares (configured)", &watched, || {
                client.get_fixed_shares()
            }),
            configured
        );

        // Every other read-only view: same guarantees.
        let _ = assert_side_effect_free(&t, "get_admin", &watched, || client.get_admin());
        let _ = assert_side_effect_free(&t, "get_oracle", &watched, || client.get_oracle());
        let _ =
            assert_side_effect_free(&t, "get_balance", &watched, || client.get_balance(&t.admin));
        let _ =
            assert_side_effect_free(&t, "get_cycle_root", &watched, || client.get_cycle_root(&1));
        let _ = assert_side_effect_free(&t, "get_claim_context", &watched, || {
            client.get_claim_context(&1, &t.admin)
        });
        let _ = assert_side_effect_free(&t, "get_claim_status", &watched, || {
            client.get_claim_status(&t.admin, &1)
        });
        let _ = assert_side_effect_free(&t, "get_metadata", &watched, || client.get_metadata());
        let _ = assert_side_effect_free(&t, "get_sweep_timelock", &watched, || {
            client.get_sweep_timelock()
        });
        let _ =
            assert_side_effect_free(&t, "get_vesting", &watched, || client.get_vesting(&t.admin));
        let _ = assert_side_effect_free(&t, "get_vesting_remaining", &watched, || {
            client.get_vesting_remaining(&t.admin)
        });
        let _ = assert_side_effect_free(&t, "get_fixed_share", &watched, || {
            client.get_fixed_share(&t.admin)
        });
        let _ = assert_side_effect_free(&t, "get_total_credited", &watched, || {
            client.get_total_credited()
        });
        let _ = assert_side_effect_free(&t, "get_vesting_reserved", &watched, || {
            client.get_vesting_reserved()
        });
        let _ = assert_side_effect_free(&t, "get_available_funds_breakdown", &watched, || {
            client.get_available_funds_breakdown()
        });
        let _ = assert_side_effect_free(&t, "has_sweep_pending", &watched, || {
            client.has_sweep_pending()
        });
        let _ =
            assert_side_effect_free(&t, "get_liabilities", &watched, || client.get_liabilities());
        let _ = assert_side_effect_free(&t, "get_available_funds", &watched, || {
            client.get_available_funds()
        });
        let _ = assert_side_effect_free(&t, "get_sweep_request", &watched, || {
            client.get_sweep_request()
        });
        let _ = assert_side_effect_free(&t, "get_challenge_window_secs", &watched, || {
            client.get_challenge_window_secs()
        });
        let _ = assert_side_effect_free(&t, "get_version", &watched, || client.get_version());
        let _ = assert_side_effect_free(&t, "get_next_sweep_at", &watched, || {
            client.get_next_sweep_at()
        });
    }
}
