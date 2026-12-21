//! Pull-payment claim path: `credit_claim` credits a claimable balance after
//! Merkle-proof and challenge-window checks; `withdraw` pays it out.

use soroban_sdk::{Address, BytesN, Env, MuxedAddress, Symbol, Vec};

use crate::errors::SplitStreamError;
use crate::merkle;
use crate::storage;
use crate::types::{EVENT_CLAIM_CREDITED, EVENT_WITHDRAWN};

/// Whether claims are open for a cycle under the same rule `credit_claim`
/// enforces. Unposted cycles are not open.
#[allow(dead_code)]
pub(crate) fn is_claims_open(env: &Env, cycle_id: u64) -> bool {
    match storage::get_cycle_info(env, cycle_id) {
        Some(cycle) => {
            let elapsed = env.ledger().timestamp().saturating_sub(cycle.posted_at);
            elapsed >= storage::get_challenge_window_secs(env)
        }
        None => false,
    }
}

/// Challenge deadline for a cycle (`posted_at + challenge window`), or
/// `None` when the cycle has not been posted.
#[allow(dead_code)]
pub(crate) fn get_challenge_deadline(env: &Env, cycle_id: u64) -> Option<u64> {
    storage::get_cycle_info(env, cycle_id).map(|cycle| {
        cycle
            .posted_at
            .saturating_add(storage::get_challenge_window_secs(env))
    })
}

/// Credit a contributor's claimable balance for a cycle.
///
/// Returns the credited amount (the `amount` argument) on success, so callers
/// do not need a follow-up `get_balance` to learn the new balance.
///
/// Enforcement order: cycle exists → challenge window elapsed → not already
/// claimed → proof verifies against the currently stored root (post-replacement
/// if one occurred). The first successful claim locks the root in place.
pub(crate) fn credit_claim(
    env: &Env,
    contributor: &Address,
    cycle_id: u64,
    amount: i128,
    proof: &Vec<BytesN<32>>,
) -> Result<i128, SplitStreamError> {
    contributor.require_auth();
    // Hot claim paths must also refresh the instance TTL: `Admin`, `Oracle`
    // and `Token` live there, and a lapsed instance bricks every entry point.
    storage::bump_instance(env);

    if storage::is_cycle_retired(env, cycle_id) {
        return Err(SplitStreamError::CycleRetired);
    }

    let mut cycle =
        storage::get_cycle_info(env, cycle_id).ok_or(SplitStreamError::CycleNotFound)?;

    if amount <= 0 {
        return Err(SplitStreamError::InvalidAmount);
    }

    // Enforcement point for the dispute window — a posted root is not
    // claimable until the full challenge window has elapsed.
    let elapsed = env.ledger().timestamp().saturating_sub(cycle.posted_at);
    if elapsed < storage::get_challenge_window_secs(env) {
        return Err(SplitStreamError::ClaimsNotYetOpen);
    }

    if storage::get_cycle_claimed(env, cycle_id, contributor) {
        return Err(SplitStreamError::AlreadyClaimed);
    }

    // Cheap O(1) length cap before any hashing loop: a caller-supplied proof
    // vector longer than MAX_PROOF_LEN could burn the invocation budget inside
    // `verify_proof` while paying nothing because the call fails.
    if proof.len() > merkle::MAX_PROOF_LEN {
        return Err(SplitStreamError::InvalidProof);
    }

    let leaf = merkle::leaf_hash(env, contributor, amount);
    if !merkle::verify_proof(env, &leaf, proof, &cycle.root) {
        return Err(SplitStreamError::InvalidProof);
    }

    // Defense in depth: a manifest can never pay out more than the total the
    // oracle committed to for the cycle, even if the root's leaves sum higher.
    let claimed_so_far = storage::get_cycle_claimed_total(env, cycle_id);
    let claimed_total = claimed_so_far
        .checked_add(amount)
        .ok_or(SplitStreamError::InvalidAmount)?;
    if claimed_total > cycle.total_amount {
        return Err(SplitStreamError::CycleTotalExceeded);
    }

    // Success: lock the root, mark claimed, credit the balance.
    cycle.claims_started = true;
    storage::set_cycle_info(env, cycle_id, &cycle);
    storage::set_cycle_claimed(env, cycle_id, contributor);
    storage::set_cycle_claimed_total(env, cycle_id, claimed_total);
    storage::add_balance(env, contributor, amount)?;

    env.events().publish(
        (
            Symbol::new(env, EVENT_CLAIM_CREDITED),
            contributor.clone(),
            cycle_id,
            amount,
        ),
        (),
    );
    Ok(amount)
}

/// Withdraw the contributor's full claimable balance.
///
/// Checks-effects-interactions: the stored balance is zeroed before the token
/// transfer so a re-entrant call cannot double-withdraw.
pub(crate) fn withdraw(env: &Env, contributor: &Address) -> Result<(), SplitStreamError> {
    contributor.require_auth();

    let token = storage::get_token(env)?;
    storage::bump_instance(env);

    // Checks-effects: zero the balance and drop the liability before the
    // token transfer, so a re-entrant call sees neither.
    let balance = storage::take_balance(env, contributor)?;

    let contract = env.current_contract_address();
    let to: MuxedAddress = contributor.into();
    soroban_sdk::token::TokenClient::new(env, &token).transfer(&contract, &to, &balance);

    env.events().publish(
        (
            Symbol::new(env, EVENT_WITHDRAWN),
            contributor.clone(),
            balance,
        ),
        (),
    );
    Ok(())
}
