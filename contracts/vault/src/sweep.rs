//! Admin-initiated sweep of pooled funds to a destination, protected by a
//! timelock measured in ledger timestamp seconds (not sequence numbers) so a
//! compromised admin key cannot instantly drain the pool. The timelock
//! defaults to 72 hours and is configurable by the admin down to a 24-hour
//! floor; each request captures the value in force when it was made.
//!
//! # Request Lifetime
//!
//! A pending sweep request has no explicit maximum age and may theoretically
//! remain in persistent storage indefinitely (the contract does not enforce a
//! per-request expiry). However, persistent entries in Soroban are subject to
//! storage TTL: every write extends the TTL to ~31 days (`PERSISTENT_TTL_LEDGERS
//! = 535_680` ledgers at 5-second block time). An old request that is never
//! touched (never executed, re-requested, or cancelled) will naturally expire
//! from storage after ~31 days and become unrecoverable, since `get_sweep_request`
//! will return `NoSweepPending`.
//!
//! The reserved-fund check in `execute_sweep` is not time-based: even if a
//! request somehow survives for years, it cannot exceed
//! `balance(vault) - CreditedTotal - VestingReserved` at execution time. The
//! combination of the timelock (72 hours) and the natural storage expiry (~31
//! days) ensures that:
//! 1. Sweeps are delayed by at least the configured timelock.
//! 2. Dormant requests do not accumulate indefinitely in storage.
//! 3. Admin cannot unilaterally drain reserved funds regardless of request age.

use soroban_sdk::{Address, Env, MuxedAddress, Symbol};

use crate::errors::SplitStreamError;
use crate::storage;
use crate::types::{
    SweepRequestData, EVENT_SWEEP_CANCELLED, EVENT_SWEEP_EXECUTED, EVENT_SWEEP_REQUESTED,
    EVENT_SWEEP_TIMELOCK_CHANGED,
};

/// Default timelock before a sweep can be executed, in seconds (72 hours).
/// Also the value used for existing deployments that never called
/// `set_sweep_timelock`.
pub const SWEEP_TIMELOCK_SECS: u64 = 259_200;

/// Minimum timelock `set_sweep_timelock` accepts, in seconds (24 hours).
pub const MIN_SWEEP_TIMELOCK_SECS: u64 = 86_400;

/// Register (or overwrite) a pending sweep request. Overwriting is allowed —
/// admin-controlled — but the timelock restarts from the new request time.
/// The configured timelock is captured into the request so a later change to
/// the setting cannot shorten this request's remaining wait.
pub(crate) fn request_sweep(env: &Env, to: &Address, amount: i128) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    if amount <= 0 {
        return Err(SplitStreamError::InvalidAmount);
    }

    let request = SweepRequestData {
        to: to.clone(),
        amount,
        requested_at: env.ledger().timestamp(),
        timelock_secs: storage::get_sweep_timelock(env),
    };
    storage::set_sweep_request(env, &request);

    env.events().publish(
        (Symbol::new(env, EVENT_SWEEP_REQUESTED), to.clone(), amount),
        (),
    );
    Ok(())
}

/// Execute the pending sweep once the request's captured timelock has
/// elapsed, then clear it.
pub(crate) fn execute_sweep(env: &Env) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    let request = storage::get_sweep_request(env)?;

    let elapsed = env
        .ledger()
        .timestamp()
        .saturating_sub(request.requested_at);
    if elapsed < request.timelock_secs {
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

/// Update the sweep timelock (admin-gated). Values below the 24-hour floor
/// are rejected with `SweepTimelockTooShort`. Only requests made after the
/// change use the new value: a pending request keeps the timelock captured at
/// request time, so lowering the setting never shortens its remaining wait.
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

/// Cancel any pending sweep request. Idempotent — no error and no event when
/// none is pending. When a request existed, `sweep_cancelled(to, amount)` is
/// emitted only after the request has been cleared from storage.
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
