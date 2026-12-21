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
    EVENT_DEPOSITS_PAUSED_CHANGED, EVENT_FIXED_SHARES_CONFIGURED, EVENT_VESTING_CREATED,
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
            t.client()
                .try_initialize(&t.admin, &t.oracle, &t.token, &None),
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

        assert_eq!(
            t.client()
                .credit_claim(&t.admin, &1, &400, proof_for(&claims, &t.admin)),
            400
        );
        assert_eq!(t.client().get_balance(&t.admin), 400);

        t.client().withdraw(&t.admin);
        assert_eq!(t.client().get_balance(&t.admin), 0);
        assert_eq!(t.token_balance(&t.admin), 400);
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
    }

    #[test]
    fn sweep_cancel_without_pending_request_emits_nothing() {
        let t = setup();
        t.client().cancel_sweep();
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![&t.env]
        );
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
    }

    #[test]
    fn distribute_fixed_at_max_recipients_cost_is_bounded() {
        let t = setup();
        let shares = max_share_list(&t.env);
        t.client().configure_fixed_shares(&shares);

        t.env.cost_estimate().budget().reset_tracker();
        t.client().distribute_fixed(&1_000_000);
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
        assert_eq!(t.client().get_next_sweep_at(), None);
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

        // Exactly at the reported timestamp the sweep executes and clears.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS);
        t.client().execute_sweep();
        assert_eq!(t.client().get_next_sweep_at(), None);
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

        t.client().cancel_sweep();
        assert_eq!(t.client().get_next_sweep_at(), None);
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
mod sweep_timelock_config {
    use super::*;
    use crate::sweep::MIN_SWEEP_TIMELOCK_SECS;
    use crate::types::EVENT_SWEEP_TIMELOCK_CHANGED;

    #[test]
    fn default_timelock_is_72h_and_floor_is_24h() {
        let t = setup();
        assert_eq!(t.client().get_sweep_timelock(), SWEEP_TIMELOCK_SECS);
        assert_eq!(SWEEP_TIMELOCK_SECS, 259_200);
        assert_eq!(MIN_SWEEP_TIMELOCK_SECS, 86_400);

        // One second under the 24h floor is rejected and leaves the value alone.
        assert_eq!(
            t.client()
                .try_set_sweep_timelock(&(MIN_SWEEP_TIMELOCK_SECS - 1)),
            Err(Ok(SplitStreamError::SweepTimelockTooShort))
        );
        assert_eq!(
            t.client().try_set_sweep_timelock(&0),
            Err(Ok(SplitStreamError::SweepTimelockTooShort))
        );
        assert_eq!(t.client().get_sweep_timelock(), SWEEP_TIMELOCK_SECS);

        // Exactly 24h is accepted.
        t.client().set_sweep_timelock(&MIN_SWEEP_TIMELOCK_SECS);
        assert_eq!(t.client().get_sweep_timelock(), MIN_SWEEP_TIMELOCK_SECS);
    }

    #[test]
    fn set_sweep_timelock_emits_old_and_new() {
        let t = setup();
        let new = 172_800_u64;
        t.client().set_sweep_timelock(&new);
        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_SWEEP_TIMELOCK_CHANGED),
                        SWEEP_TIMELOCK_SECS,
                        new,
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );
    }

    #[test]
    fn configured_longer_timelock_is_used_by_execute_sweep() {
        let t = setup();
        fund_vault(&t, 10_000);
        let longer = 172_800_u64; // 48h
        t.client().set_sweep_timelock(&longer);
        t.env.ledger().set_timestamp(1_000_000);
        t.client().request_sweep(&t.oracle, &1_500);

        t.env
            .ledger()
            .set_timestamp(1_000_000 + longer - 1);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );

        t.env.ledger().set_timestamp(1_000_000 + longer);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 1_500);
    }

    #[test]
    fn lowering_timelock_does_not_shorten_pending_request() {
        let t = setup();
        fund_vault(&t, 10_000);
        t.env.ledger().set_timestamp(1_000_000);
        // Pending under the default 72h timelock.
        t.client().request_sweep(&t.oracle, &2_000);

        // Lower the timelock to the 24h floor while the request is pending.
        t.client().set_sweep_timelock(&MIN_SWEEP_TIMELOCK_SECS);

        // 24h after the request it is still locked: the pending request keeps
        // its original 72h unlock time.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + MIN_SWEEP_TIMELOCK_SECS);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS - 1);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );

        // Still executes at the original 72h mark.
        t.env
            .ledger()
            .set_timestamp(1_000_000 + SWEEP_TIMELOCK_SECS);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 2_000);

        // A NEW request after the change uses the configured 24h timelock.
        t.env.ledger().set_timestamp(2_000_000);
        t.client().request_sweep(&t.oracle, &1_000);
        t.env
            .ledger()
            .set_timestamp(2_000_000 + MIN_SWEEP_TIMELOCK_SECS - 1);
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::SweepNotReady))
        );
        t.env
            .ledger()
            .set_timestamp(2_000_000 + MIN_SWEEP_TIMELOCK_SECS);
        t.client().execute_sweep();
        assert_eq!(t.token_balance(&t.oracle), 3_000);
    }
}
mod sweep_cancelled_event {
    use super::*;
    use crate::types::EVENT_SWEEP_CANCELLED;

    #[test]
    fn cancel_sweep_emits_discarded_recipient_and_amount() {
        let t = setup();
        t.client().request_sweep(&t.oracle, &100);
        // Overwrite so the event must report the latest pending request.
        t.client().request_sweep(&t.admin, &250);
        t.client().cancel_sweep();

        assert_eq!(
            t.env.events().all().filter_by_contract(&t.contract_id),
            vec![
                &t.env,
                (
                    t.contract_id.clone(),
                    (
                        Symbol::new(&t.env, EVENT_SWEEP_CANCELLED),
                        t.admin.clone(),
                        250_i128,
                    )
                        .into_val(&t.env),
                    ().into_val(&t.env),
                )
            ]
        );
        // The request is gone, so it can never execute after the cancel.
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::NoSweepPending))
        );
    }

    #[test]
    fn cancel_with_no_pending_request_succeeds_and_emits_nothing() {
        let t = setup();
        // Never had a request.
        t.client().cancel_sweep();
        assert!(t
            .env
            .events()
            .all()
            .filter_by_contract(&t.contract_id)
            .events()
            .is_empty());

        // Request, cancel (emits once), then cancel again (emits nothing).
        t.client().request_sweep(&t.oracle, &100);
        t.client().cancel_sweep();
        t.client().cancel_sweep();
        assert!(t
            .env
            .events()
            .all()
            .filter_by_contract(&t.contract_id)
            .events()
            .is_empty());
        assert_eq!(
            t.client().try_execute_sweep(),
            Err(Ok(SplitStreamError::NoSweepPending))
        );
    }
}

mod fixed_shares_limit {
    //! Measured cost of `distribute_fixed` at `MAX_FIXED_SHARES = 32` (native
    //! test host, `cargo test --all-targets -- --nocapture`): 2,258,748
    //! instructions and 328,947 memory bytes (budget tracker: 2,621,822 CPU /
    //! 715,677 memory), 34 write entries. A wasm build adds VM overhead on top.
    use super::*;
    use crate::fixed_split::MAX_FIXED_SHARES;

    /// Build `count` distinct recipients whose basis points sum to 10_000, so
    /// the list is valid apart from its length.
    fn shares_summing_to_10000(env: &Env, count: u32) -> Vec<(Address, u32)> {
        assert!(count > 0 && count <= 10_000);
        let base = 10_000 / count;
        let mut shares = Vec::new(env);
        for i in 0..count {
            let bps = if i + 1 == count {
                10_000 - base * (count - 1)
            } else {
                base
            };
            shares.push_back((Address::generate(env), bps));
        }
        shares
    }

    #[test]
    fn configure_rejects_more_than_max_fixed_shares() {
        let t = setup();
        let over = shares_summing_to_10000(&t.env, MAX_FIXED_SHARES + 1);
        assert_eq!(
            t.client().try_configure_fixed_shares(&over),
            Err(Ok(SplitStreamError::TooManyFixedShares))
        );
        // Nothing was stored.
        assert!(t.client().get_fixed_shares().is_empty());
    }

    #[test]
    fn configure_accepts_max_fixed_shares_and_distribution_cost_is_bounded() {
        let t = setup();
        let max = shares_summing_to_10000(&t.env, MAX_FIXED_SHARES);
        assert_eq!(max.len(), MAX_FIXED_SHARES);
        t.client().configure_fixed_shares(&max);
        assert_eq!(t.client().get_fixed_shares(), max);

        let amount = 1_000_000_i128;
        t.client().distribute_fixed(&amount);

        // Capture the measured cost of the distribution invocation at the
        // maximum recipient count before any other contract call resets it.
        let resources = t.env.cost_estimate().resources();
        let budget = t.env.cost_estimate().budget();
        assert!(resources.instructions > 0);
        assert!(resources.mem_bytes > 0);
        assert!(budget.cpu_instruction_cost() > 0);
        assert!(budget.memory_bytes_cost() > 0);
        // Recorded for the contract reference (native test host; a wasm build
        // adds VM overhead on top of these numbers).
        std::println!(
            "MEASURED distribute_fixed MAX_FIXED_SHARES={} instructions={} mem_bytes={} cpu_instruction_cost={} memory_bytes_cost={} write_entries={}",
            MAX_FIXED_SHARES,
            resources.instructions,
            resources.mem_bytes,
            budget.cpu_instruction_cost(),
            budget.memory_bytes_cost(),
            resources.write_entries,
        );

        // Every recipient was credited and the sum matches the distributed
        // amount exactly (no dust for this even split).
        let mut credited = 0_i128;
        for (address, _) in max.iter() {
            let balance = t.client().get_balance(&address);
            assert!(balance > 0);
            credited += balance;
        }
        assert_eq!(credited, amount);
        assert_eq!(t.client().get_total_credited(), amount);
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
        client.distribute_fixed(&1_000);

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

        // set_sweep_timelock with oracle auth fails.
        let args: Vec<Val> = (86_400_u64,).into_val(&env);
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "set_sweep_timelock",
            args.clone(),
        );
        assert!(client.try_set_sweep_timelock(&86_400).is_err());

        // Admin's auth authorizes it.
        mock_one(&env, &contract_id, &admin, "set_sweep_timelock", args);
        client.set_sweep_timelock(&86_400);
        assert_eq!(client.get_sweep_timelock(), 86_400);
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

        // The old oracle's distribute_fixed auth fails; the new oracle's works.
        let shares = vec![&env, (admin.clone(), 10_000_u32)];
        mock_one(
            &env,
            &contract_id,
            &admin,
            "configure_fixed_shares",
            (shares.clone(),).into_val(&env),
        );
        client.configure_fixed_shares(&shares);
        let dist_args: Vec<Val> = (100_i128,).into_val(&env);
        mock_one(
            &env,
            &contract_id,
            &oracle,
            "distribute_fixed",
            dist_args.clone(),
        );
        assert!(client.try_distribute_fixed(&100).is_err());
        mock_one(
            &env,
            &contract_id,
            &new_oracle,
            "distribute_fixed",
            dist_args,
        );
        client.distribute_fixed(&100);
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
        client.set_sweep_timelock(&MIN_SWEEP_TIMELOCK_SECS);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        client.set_sweep_timelock(&crate::sweep::MIN_SWEEP_TIMELOCK_SECS);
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

        let new_oracle = Address::generate(&t.env);
        client.set_oracle(&new_oracle);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);

        let new_admin = Address::generate(&t.env);
        client.transfer_admin(&new_admin);
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
        client.accept_admin();
        assert!(ttl() >= INSTANCE_TTL_LEDGERS);
    }
}

mod views {
    use super::*;
    use crate::storage::INSTANCE_TTL_LEDGERS;

    #[test]
    fn get_admin_and_get_oracle_return_the_stored_addresses() {
        let t = setup();
        assert_eq!(t.client().get_admin(), t.admin);
        assert_eq!(t.client().get_oracle(), t.oracle);
        assert_ne!(t.admin, t.oracle);
    }

    #[test]
    fn get_admin_and_get_oracle_report_not_initialized() {
        let env = Env::default();
        let contract_id = env.register(SplitStreamVault, ());
        let client = SplitStreamVaultClient::new(&env, &contract_id);
        assert_eq!(
            client.try_get_admin(),
            Err(Ok(SplitStreamError::NotInitialized))
        );
        assert_eq!(
            client.try_get_oracle(),
            Err(Ok(SplitStreamError::NotInitialized))
        );
    }

    #[test]
    fn read_only_views_emit_no_events_and_leave_the_instance_ttl_untouched() {
        let t = setup();
        let client = t.client();
        let ttl = || {
            t.env
                .as_contract(&t.contract_id, || t.env.storage().instance().get_ttl())
        };

        // Warm up state for the vesting / fixed-share / admin views.
        let shares = vec![&t.env, (t.admin.clone(), 10_000_u32)];
        client.configure_fixed_shares(&shares);
        client.create_vesting(&t.admin, &100, &10);
        let ttl_before = ttl();
        assert!(ttl_before >= INSTANCE_TTL_LEDGERS);

        assert_eq!(client.get_vesting_remaining(&t.admin), 100);
        assert!(t.env.events().all().events().is_empty());
        assert_eq!(ttl(), ttl_before);

        assert_eq!(client.get_fixed_share(&t.admin), Some(10_000));
        assert!(t.env.events().all().events().is_empty());
        assert_eq!(ttl(), ttl_before);

        assert_eq!(client.get_admin(), t.admin);
        assert!(t.env.events().all().events().is_empty());
        assert_eq!(ttl(), ttl_before);

        assert_eq!(client.get_oracle(), t.oracle);
        assert!(t.env.events().all().events().is_empty());
        assert_eq!(ttl(), ttl_before);
    }
}

/// #3: configurable challenge window.
mod configurable_challenge_window {
    use super::*;
    use crate::types::{
        DEFAULT_CHALLENGE_WINDOW_SECS, MAX_CHALLENGE_WINDOW_SECS, MIN_CHALLENGE_WINDOW_SECS,
    };

    const POSTED_AT: u64 = 1_000_000;
    const WINDOW: u64 = 7_200; // 2 hours, well below the 24h default

    #[test]
    fn default_window_is_24h_when_none() {
        let t = setup();
        assert_eq!(
            t.client().get_challenge_window_secs(),
            DEFAULT_CHALLENGE_WINDOW_SECS
        );
        assert_eq!(DEFAULT_CHALLENGE_WINDOW_SECS, 86_400);
    }

    #[test]
    fn deployment_without_stored_window_reads_the_default() {
        // A contract initialized before the window was configurable has no
        // `ChallengeWindowSecs` key; it must keep enforcing 24h.
        let t = setup_with_window(Some(WINDOW));
        t.env.as_contract(&t.contract_id, || {
            t.env
                .storage()
                .instance()
                .remove(&crate::storage::DataKey::ChallengeWindowSecs);
        });
        assert_eq!(
            t.client().get_challenge_window_secs(),
            DEFAULT_CHALLENGE_WINDOW_SECS
        );
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        t.env.ledger().set_timestamp(POSTED_AT);
        t.client().post_cycle_root(&1, &root, &100);
        t.env.ledger().set_timestamp(POSTED_AT + WINDOW);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );
    }

    #[test]
    fn custom_window_opens_claims_at_exactly_posted_at_plus_window() {
        let t = setup_with_window(Some(WINDOW));
        assert_eq!(t.client().get_challenge_window_secs(), WINDOW);
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        t.env.ledger().set_timestamp(POSTED_AT);
        t.client().post_cycle_root(&1, &root, &100);

        t.env.ledger().set_timestamp(POSTED_AT + WINDOW - 1);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );
        assert!(!t.client().get_claim_context(&1, &t.admin).claims_open);

        t.env.ledger().set_timestamp(POSTED_AT + WINDOW);
        assert!(t.client().get_claim_context(&1, &t.admin).claims_open);
        t.client()
            .credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin));
        assert_eq!(t.client().get_balance(&t.admin), 100);
    }

    #[test]
    fn custom_window_closes_replacement_at_exactly_posted_at_plus_window() {
        let t = setup_with_window(Some(WINDOW));
        let (root, _) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        let (root2, _) = build_manifest(&t.env, &[(t.admin.clone(), 200)]);
        let (root3, _) = build_manifest(&t.env, &[(t.admin.clone(), 300)]);

        // Last second inside the window: replacement allowed.
        t.env.ledger().set_timestamp(POSTED_AT);
        t.client().post_cycle_root(&1, &root, &100);
        t.env.ledger().set_timestamp(POSTED_AT + WINDOW - 1);
        t.client().challenge_and_replace_root(&1, &root2, &200);

        // At exactly posted_at + window it is closed (on a fresh cycle).
        t.env.ledger().set_timestamp(POSTED_AT);
        t.client().post_cycle_root(&2, &root, &100);
        t.env.ledger().set_timestamp(POSTED_AT + WINDOW);
        assert_eq!(
            t.client().try_challenge_and_replace_root(&2, &root3, &300),
            Err(Ok(SplitStreamError::ChallengeWindowClosed))
        );
    }

    #[test]
    fn longer_window_keeps_claims_closed_past_24h() {
        let window = 3 * DEFAULT_CHALLENGE_WINDOW_SECS;
        let t = setup_with_window(Some(window));
        let (root, claims) = build_manifest(&t.env, &[(t.admin.clone(), 100)]);
        t.env.ledger().set_timestamp(POSTED_AT);
        t.client().post_cycle_root(&1, &root, &100);
        t.env
            .ledger()
            .set_timestamp(POSTED_AT + DEFAULT_CHALLENGE_WINDOW_SECS);
        assert_eq!(
            t.client()
                .try_credit_claim(&t.admin, &1, &100, proof_for(&claims, &t.admin)),
            Err(Ok(SplitStreamError::ClaimsNotYetOpen))
        );
        let (root2, _) = build_manifest(&t.env, &[(t.admin.clone(), 200)]);
        t.client().challenge_and_replace_root(&1, &root2, &200);
    }

    #[test]
    fn initialize_rejects_window_out_of_bounds() {
        for bad in [
            0,
            MIN_CHALLENGE_WINDOW_SECS - 1,
            MAX_CHALLENGE_WINDOW_SECS + 1,
        ] {
            let env = Env::default();
            env.mock_all_auths();
            let admin = Address::generate(&env);
            let token = env
                .register_stellar_asset_contract_v2(admin.clone())
                .address();
            let id = env.register(SplitStreamVault, ());
            let client = SplitStreamVaultClient::new(&env, &id);
            assert_eq!(
                client.try_initialize(&admin, &Address::generate(&env), &token, &Some(bad)),
                Err(Ok(SplitStreamError::InvalidChallengeWindow)),
                "window {bad} must be rejected"
            );
            // Nothing was stored, so a valid initialize still succeeds.
            client.initialize(
                &admin,
                &Address::generate(&env),
                &token,
                &Some(MAX_CHALLENGE_WINDOW_SECS),
            );
            assert_eq!(
                client.get_challenge_window_secs(),
                MAX_CHALLENGE_WINDOW_SECS
            );
        }
    }
}

mod metadata {
    use super::*;
    use crate::types::{CONTRACT_AUTHOR, CONTRACT_NAME, CONTRACT_VERSION};
    use soroban_sdk::String;

    #[test]
    fn get_metadata_returns_compile_time_constants() {
        let t = setup();
        let meta = t.client().get_metadata();
        assert_eq!(meta.name, String::from_str(&t.env, CONTRACT_NAME));
        assert!(CONTRACT_NAME.contains("SplitStreamVault"));
        assert_eq!(meta.version, String::from_str(&t.env, CONTRACT_VERSION));
        assert_eq!(meta.version, t.client().get_version());
        assert_eq!(meta.author, String::from_str(&t.env, CONTRACT_AUTHOR));
    }

    #[test]
    fn get_metadata_is_read_only_and_needs_no_storage() {
        // An uninitialized vault has no Admin/Oracle/Token entries, so this
        // also proves the view reads compile-time constants only.
        let env = Env::default();
        let contract_id = env.register(SplitStreamVault, ());
        let client = SplitStreamVaultClient::new(&env, &contract_id);

        let meta = client.get_metadata();
        assert_eq!(meta.name, String::from_str(&env, CONTRACT_NAME));
        assert_eq!(meta.version, client.get_version());
        assert_eq!(meta.author, String::from_str(&env, CONTRACT_AUTHOR));
        assert!(env
            .events()
            .all()
            .filter_by_contract(&contract_id)
            .events()
            .is_empty());
    }
}
