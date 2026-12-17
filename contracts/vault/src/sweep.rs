//! Admin-initiated sweep of pooled funds to a destination, protected by a
//! configurable timelock (default 72 hours, hard floor 24 hours) measured in
//! ledger timestamp seconds (not sequence numbers) so a compromised admin key
//! cannot instantly drain the pool.

use soroban_sdk::{Address, Env, MuxedAddress, Symbol};

use crate::errors::SplitStreamError;
use crate::storage;
use crate::types::{
    SweepRequestData, EVENT_SWEEP_CANCELLED, EVENT_SWEEP_EXECUTED, EVENT_SWEEP_REQUESTED,
    EVENT_SWEEP_TIMELOCK_CHANGED,
};

/// Default sweep timelock before a sweep can be executed, in seconds (72
/// hours). Used for existing deployments until `set_sweep_timelock` is called.
pub const SWEEP_TIMELOCK_SECS: u64 = 259_200;

/// Minimum sweep timelock the admin may configure, in seconds (24 hours).
/// Shorter delays would weaken the safety story the timelock exists for.
pub const MIN_SWEEP_TIMELOCK_SECS: u64 = 86_400;

/// The effective timelock for a pending request: the later of the unlock
/// timestamp snapshotted when it was requested and `requested_at` plus the
/// current configured timelock. Lowering the timelock therefore never shortens
/// an already-pending request's remaining wait, while raising it extends the
/// wait for everyone, pending included.
fn effective_unlock_at(env: &Env, request: &SweepRequestData) -> u64 {
    let configured = storage::get_sweep_timelock(env);
    let mut unlock = request.requested_at.saturating_add(configured);
    if let Some(snapshot) = storage::get_sweep_unlock_at(env) {
        if snapshot > unlock {
            unlock = snapshot;
        }
    } else {
        // Legacy requests (created before the timelock was configurable) have
        // no snapshot; they were created under the fixed 72-hour timelock.
        let legacy = request.requested_at.saturating_add(SWEEP_TIMELOCK_SECS);
        if legacy > unlock {
            unlock = legacy;
        }
    }
    unlock
}

/// Set the sweep timelock in seconds (admin-gated). Rejects values below
/// `MIN_SWEEP_TIMELOCK_SECS` (24h) with `InvalidAmount`. Emits
/// `sweep_timelock_changed(old, new)`.
pub(crate) fn set_sweep_timelock(env: &Env, secs: u64) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    if secs < MIN_SWEEP_TIMELOCK_SECS {
        return Err(SplitStreamError::InvalidAmount);
    }

    let old = storage::get_sweep_timelock(env);
    storage::set_sweep_timelock(env, secs);
    env.events()
        .publish((Symbol::new(env, EVENT_SWEEP_TIMELOCK_CHANGED), old, secs), ());
    Ok(())
}

/// Register (or overwrite) a pending sweep request. Overwriting is allowed —
/// admin-controlled — but the timelock restarts from the new request time.
/// The unlock timestamp is snapshotted here so a later `set_sweep_timelock`
/// cannot shorten this request's remaining wait.
pub(crate) fn request_sweep(env: &Env, to: &Address, amount: i128) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    if amount <= 0 {
        return Err(SplitStreamError::InvalidAmount);
    }

    let now = env.ledger().timestamp();
    let request = SweepRequestData {
        to: to.clone(),
        amount,
        requested_at: now,
    };
    storage::set_sweep_request(env, &request);
    storage::set_sweep_unlock_at(env, now.saturating_add(storage::get_sweep_timelock(env)));

    env.events().publish(
        (Symbol::new(env, EVENT_SWEEP_REQUESTED), to.clone(), amount),
        (),
    );
    Ok(())
}

/// Execute the pending sweep once the timelock has elapsed, then clear it.
pub(crate) fn execute_sweep(env: &Env) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    let request = storage::get_sweep_request(env)?;

    if env.ledger().timestamp() < effective_unlock_at(env, &request) {
        return Err(SplitStreamError::SweepNotReady);
    }

    let token = storage::get_token(env)?;
    let contract = env.current_contract_address();
    let token_client = soroban_sdk::token::TokenClient::new(env, &token);

    // The sweep may only move free funds: everything above the balances credited
    // to contributors and the outstanding vesting liability. Without this, an
    // admin sweep could strand claims that the vault already owes.
    let on_hand = token_client.balance(&contract);
    let available = on_hand.saturating_sub(storage::get_reserved_total(env)?);
    if request.amount > available {
        return Err(SplitStreamError::InsufficientFreeFunds);
    }

    let to: MuxedAddress = (&request.to).into();
    token_client.transfer(&contract, &to, &request.amount);
    let _ = storage::clear_sweep_request(env);

    env.events().publish(
        (
            Symbol::new(env, EVENT_SWEEP_EXECUTED),
            request.to.clone(),
            request.amount,
        ),
        (),
    );
    Ok(())
}

/// Cancel any pending sweep request. Idempotent — no error when none is
/// pending, and no event is emitted because no state changes. On a pending
/// request the event carries the discarded `(to, amount)` and is emitted only
/// after the request has been cleared from storage.
pub(crate) fn cancel_sweep(env: &Env) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    if let Some(request) = storage::clear_sweep_request(env) {
        env.events().publish(
            (
                Symbol::new(env, EVENT_SWEEP_CANCELLED),
                request.to,
                request.amount,
            ),
            (),
        );
    }
    Ok(())
}
