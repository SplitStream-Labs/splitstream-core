//! Admin-initiated sweep of pooled funds to a destination, protected by a
//! timelock measured in ledger timestamp seconds (not sequence numbers) so a
//! compromised admin key cannot instantly drain the pool. The timelock
//! defaults to 72 hours and is configurable by the admin down to a 24-hour
//! floor; each request captures the value in force when it was made.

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

impl SweepRequestData {
    /// Earliest ledger timestamp (seconds) at which `execute_sweep` can run:
    /// `requested_at + timelock_secs`. Derived on read, never stored.
    pub fn ready_at(&self) -> u64 {
        self.requested_at.saturating_add(self.timelock_secs)
    }
}

/// Register (or overwrite) a pending sweep request. Overwriting is allowed —
/// admin-controlled — but the timelock restarts from the new request time.
/// The configured timelock is captured into the request so a later change to
/// the setting cannot shorten this request's remaining wait.
///
/// The sweep recipient cannot be the vault's own address, as that would create
/// a no-op that consumes the request and is confusing. Such requests are
/// rejected as `InvalidAmount`.
pub(crate) fn request_sweep(env: &Env, to: &Address, amount: i128) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    if amount <= 0 {
        return Err(SplitStreamError::InvalidAmount);
    }

    let contract = env.current_contract_address();
    if to == &contract {
        return Err(SplitStreamError::InvalidAmount);
    }

    let request = SweepRequestData {
        to: to.clone(),
        amount,
        requested_at: env.ledger().timestamp(),
        timelock_secs: storage::get_sweep_timelock(env),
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

/// Execute the pending sweep once the request's captured timelock has
/// elapsed, then clear it.
pub(crate) fn execute_sweep(env: &Env) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    let request = storage::get_sweep_request(env)?;

    if env.ledger().timestamp() < request.ready_at() {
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

/// Earliest ledger timestamp at which the pending sweep can execute, or
/// `None` when no sweep request is pending. Uses the timelock captured when
/// the request was made (`SweepRequestData::ready_at`), so a later
/// `set_sweep_timelock` never changes the answer for a pending request.
/// Read-only: no storage writes and no TTL bump.
pub(crate) fn get_next_sweep_at(env: &Env) -> Option<u64> {
    storage::get_sweep_request(env)
        .ok()
        .map(|request| request.ready_at())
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
