//! Fixed basis-point waterfall: admin configures a split list that sums to
//! exactly 10_000, and the oracle triggers distributions that credit each
//! recipient's pull-payment balance using integer basis-point math.

use soroban_sdk::{Address, Env, Symbol, Vec};

use crate::errors::SplitStreamError;
use crate::storage;
use crate::types::*;

/// Total basis points in a whole (100.00%).
const BASIS_POINTS: i128 = 10_000;

/// Maximum number of recipients `configure_fixed_shares` accepts. The cap
/// keeps one `distribute_fixed` transaction (which loops over the list) well
/// inside the Soroban transaction budget instead of letting a large list brick
/// the fixed-split strategy.
pub const MAX_FIXED_SHARES: u32 = 32;

/// Single-recipient lookup into the configured fixed split list: the
/// recipient's basis points, or `None` when shares are unconfigured or the
/// address is absent. Consistent with `get_fixed_shares` (it reads the same
/// stored list). Read-only: no writes, no TTL bump and no event.
pub(crate) fn get_fixed_share(env: &Env, recipient: &Address) -> Option<u32> {
    let shares = storage::get_fixed_shares(env);
    for (address, bps) in shares.iter() {
        if address == *recipient {
            return Some(bps);
        }
    }
    None
}

/// Validate and store the fixed share list. The list may hold at most
/// [`MAX_FIXED_SHARES`] recipients and its basis-point values must sum to
/// exactly 10_000.
pub(crate) fn configure_fixed_shares(
    env: &Env,
    shares: &Vec<(Address, u32)>,
) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    if shares.len() > MAX_FIXED_SHARES {
        return Err(SplitStreamError::TooManyFixedShares);
    }

    let count = shares.len();
    let mut sum: u64 = 0;
    let mut seen: Vec<Address> = Vec::new(env);
    for (address, bps) in shares.iter() {
        if seen.iter().any(|seen_address| seen_address == address) {
            return Err(SplitStreamError::DuplicateRecipient);
        }
        seen.push_back(address.clone());
        sum += u64::from(bps);
    }
    if sum != 10_000 {
        return Err(SplitStreamError::InvalidShareTotal);
    }
    // Both values are computed from the validated list, never trusted from
    // the caller. A rejected list returns above without emitting anything.
    let total_bps = u32::try_from(sum).map_err(|_| SplitStreamError::InvalidShareTotal)?;

    storage::set_fixed_shares(env, shares);
    env.events().publish(
        (
            Symbol::new(env, EVENT_FIXED_SHARES_CONFIGURED),
            count,
            total_bps,
        ),
        (),
    );
    Ok(())
}

/// Configure (or clear, with `None`) the dust sink address that receives the
/// integer-division remainder of a fixed-split distribution. Admin-gated. The
/// vault's own address is rejected with `InvalidAmount` — crediting dust back
/// to the vault would only inflate its own liability ledger.
pub(crate) fn set_dust_sink(env: &Env, sink: Option<Address>) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    storage::bump_instance(env);

    if let Some(address) = &sink {
        if *address == env.current_contract_address() {
            return Err(SplitStreamError::InvalidAmount);
        }
    }

    storage::set_dust_sink(env, sink.as_ref());
    env.events().publish(
        (Symbol::new(env, EVENT_DUST_SINK_CONFIGURED),),
        sink,
    );
    Ok(())
}

/// Distribute `amount` to fixed-share recipients, oracle-gated (the
/// cycle-automated trigger).
///
/// Note on SDK 27: the `current_contract_invoker` caller-introspection API was
/// removed in the 22.x auth rework, and a failed `require_auth` aborts the
/// whole invocation, so an "admin OR oracle" check cannot be expressed in a
/// single function. The admin-gated twin is `admin_distribute_fixed` below;
/// both delegate to the same `internal_distribute_fixed` body so the two paths
/// can never drift.
pub(crate) fn distribute_fixed(env: &Env, amount: i128) -> Result<(), SplitStreamError> {
    let oracle = storage::get_oracle(env)?;
    oracle.require_auth();
    internal_distribute_fixed(env, amount)
}

/// Distribute `amount` to fixed-share recipients, admin-gated (a manual
/// distribution triggered by a maintainer without the oracle key). Shares the
/// exact same body as `distribute_fixed`.
pub(crate) fn admin_distribute_fixed(env: &Env, amount: i128) -> Result<(), SplitStreamError> {
    let admin = storage::get_admin(env)?;
    admin.require_auth();
    internal_distribute_fixed(env, amount)
}

/// The shared distribution body: credit each fixed-share recipient
/// `amount * bps / 10_000` (integer math, no floats) to their claimable
/// balance and emit one `fixed_distributed` event per recipient. Auth is
/// enforced by the callers above, never here.
fn internal_distribute_fixed(env: &Env, amount: i128) -> Result<(), SplitStreamError> {
    storage::bump_instance(env);

    if amount <= 0 {
        return Err(SplitStreamError::InvalidAmount);
    }

    let shares = storage::get_fixed_shares(env);
    if shares.is_empty() {
        // Nothing configured yet — nothing to distribute, no state changed.
        return Ok(());
    }

    let mut credited: i128 = 0;
    for (address, bps) in shares.iter() {
        let share = amount
            .checked_mul(i128::from(bps))
            .and_then(|v| v.checked_div(BASIS_POINTS))
            .ok_or(SplitStreamError::InvalidAmount)?;
        storage::add_balance(env, &address, share)?;
        credited = credited
            .checked_add(share)
            .ok_or(SplitStreamError::InvalidAmount)?;
        env.events().publish(
            (
                Symbol::new(env, EVENT_FIXED_DISTRIBUTED),
                address.clone(),
                share,
            ),
            (),
        );
    }

    // Truncation leaves `remainder` uncredited. When the admin has configured
    // a dust sink, credit the remainder to it through the same pull-payment
    // balance path as recipients, so `CreditedTotal` rises by the dust and
    // the sink withdraws it with `withdraw`. When no sink is configured the
    // remainder stays free in the vault, exactly as before.
    let remainder = amount
        .checked_sub(credited)
        .ok_or(SplitStreamError::InvalidAmount)?;
    if remainder > 0 {
        if let Some(sink) = storage::get_dust_sink(env) {
            storage::add_balance(env, &sink, remainder)?;
            env.events().publish(
                (
                    Symbol::new(env, EVENT_FIXED_DISTRIBUTED),
                    sink.clone(),
                    remainder,
                ),
                (),
            );
        }
    }
    Ok(())
}
