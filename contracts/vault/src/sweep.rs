//! Admin-initiated sweep of pooled funds to a destination, protected by a
//! timelock (72-hour default, configurable with a 24-hour floor) measured in
//! ledger timestamp seconds (not sequence numbers) so a compromised admin key
//! cannot instantly drain the pool.

use soroban_sdk::{Address, Env, MuxedAddress, Symbol};

use crate::errors::SplitStreamError;
use crate::storage;
use crate::types::{
    SweepRequestData, EVENT_SWEEP_CANCELLED, EVENT_SWEEP_EXECUTED, EVENT_SWEEP_REQUESTED,
    EVENT_SWEEP_TIMELOCK_CHANGED,
};

/// Default timelock before a sweep can be executed, in seconds (72 hours).
/// Deployments that never call `set_sweep_timelock` keep this value.
pub const SWEEP_TIMELOCK_SECS: u64 = 259_200;

/// Floor for `set_sweep_timelock`, in seconds (24 hours). The timelock can be
/// lengthened freely but never configured below one day.
pub const MIN_SWEEP_TIMELOCK_SECS: u64 = 86_400;

/// Register (or overwrite) a pending sweep request. Overwriting is allowed —
/// admin-controlled — but the timelock restarts from the new request time.
pub(crate) fn request_sweep(env: &Env, to: &Address, amount: i128) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    if amount <= 0 {
        return Err(SplitStreamError::InvalidAmount);
    }

    let requested_at = env.ledger().timestamp();
    let request = SweepRequestData {
        to: to.clone(),
        amount,
        requested_at,
    };
    storage::set_sweep_request(env, &request);
    // Snapshot the unlock time under the timelock in force now, so lowering
    // the timelock later cannot shorten this pending request's wait.
    storage::set_sweep_unlock_at(
        env,
        requested_at.saturating_add(storage::get_sweep_timelock(env)),
    );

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

    // The current configured timelock applies, but a pending request is never
    // executable earlier than the unlock time captured when it was requested.
    let configured_unlock = request
        .requested_at
        .saturating_add(storage::get_sweep_timelock(env));
    let unlock_at = match storage::get_sweep_unlock_at(env) {
        Some(snapshot) => configured_unlock.max(snapshot),
        None => configured_unlock,
    };
    if env.ledger().timestamp() < unlock_at {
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
    storage::clear_sweep_request(env);
    storage::clear_sweep_unlock_at(env);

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

/// Update the sweep timelock (admin-gated). Rejects values below
/// `MIN_SWEEP_TIMELOCK_SECS` (24 hours) with `SweepTimelockTooShort`. A lower
/// value never shortens an already-pending request's remaining time.
pub(crate) fn set_sweep_timelock(env: &Env, secs: u64) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    if secs < MIN_SWEEP_TIMELOCK_SECS {
        return Err(SplitStreamError::SweepTimelockTooShort);
    }

    let old = storage::get_sweep_timelock(env);
    storage::set_sweep_timelock(env, secs);

    env.events().publish(
        (Symbol::new(env, EVENT_SWEEP_TIMELOCK_CHANGED), old, secs),
        (),
    );
    Ok(())
}

/// Cancel any pending sweep request. Idempotent — no error when none is
/// pending, and no event is emitted because no state changes. When a request
/// existed, emits `sweep_cancelled(to, amount)` with the discarded recipient
/// and amount, only after the request has been cleared.
pub(crate) fn cancel_sweep(env: &Env) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    let pending = storage::get_sweep_request(env).ok();
    if storage::clear_sweep_request(env) {
        storage::clear_sweep_unlock_at(env);
        if let Some(request) = pending {
            env.events().publish(
                (
                    Symbol::new(env, EVENT_SWEEP_CANCELLED),
                    request.to.clone(),
                    request.amount,
                ),
                (),
            );
        }
    }
    Ok(())
}
