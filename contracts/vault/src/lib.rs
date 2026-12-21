//! # SplitStreamVault
//!
//! A Soroban contract that pools funds (a single SEP-41 token per deployment)
//! and settles them to contributors via three strategies:
//!
//! 1. **Merkle-proof claims** — Cycle-based points payouts. A cycle root is
//!    posted by the oracle and enters a 24h challenge window during which the
//!    admin may replace it (once) before any claim can extract funds against
//!    it. After the window, contributors claim by proving a `(contributor,
//!    amount)` leaf against the stored root and are credited a pull-payment
//!    balance they withdraw themselves.
//! 2. **Fixed basis-point waterfalls** — recurring team/community/reserve
//!    splits, configured by the admin to sum to 10_000 bps and distributed by
//!    the oracle.
//! 3. **Linear vesting streams** — maintainer retention rewards, paid directly
//!    on claim.
//!
//! The contract never loops over an unbounded contributor list in a single
//! transaction (the fixed-split loop is bounded by a small, admin-configured
//! list).

#![no_std]
// Event topic names are frozen by the splitstream spec (e.g. "claim_credited",
// "cycle_root_replaced"); they exceed symbol_short!'s 9-char limit, so they are
// built with full `Symbol`s. `Events::publish` is deprecated in favor of
// `#[contractevent]` but remains fully supported in SDK 27.
#![allow(deprecated)]
#[cfg(test)]
extern crate std;

mod claims;
mod errors;
mod fixed_split;
pub mod merkle;
mod storage;
mod sweep;
mod types;
mod vesting;

#[cfg(test)]
mod property_test;
#[cfg(test)]
mod test;

use soroban_sdk::{
    contract, contractimpl, token, Address, BytesN, Env, MuxedAddress, String, Symbol, Vec,
};

pub use crate::errors::SplitStreamError;
pub use crate::merkle::MAX_PROOF_LEN;
use crate::types::*;
pub use crate::types::{
    AvailableFundsBreakdown, ClaimContext, ClaimStatus, ContractMetadata, CycleInfo, Liabilities,
    SweepRequestData, VestingData,
};

/// Major component of the contract version, mirrored from
/// `contracts/vault/Cargo.toml`.
pub const CONTRACT_VERSION_MAJOR: u32 = 0;
/// Minor component of the contract version, mirrored from
/// `contracts/vault/Cargo.toml`.
pub const CONTRACT_VERSION_MINOR: u32 = 1;
/// Patch component of the contract version, mirrored from
/// `contracts/vault/Cargo.toml`.
pub const CONTRACT_VERSION_PATCH: u32 = 0;
/// Compile-time semantic contract version returned by `get_version`:
/// `(major << 16) | (minor << 8) | patch`. Bump it in the same commit as any
/// ABI change, in lockstep with `contracts/vault/Cargo.toml`.
pub const CONTRACT_VERSION: u32 =
    (CONTRACT_VERSION_MAJOR << 16) | (CONTRACT_VERSION_MINOR << 8) | CONTRACT_VERSION_PATCH;

/// The SplitStream payout vault.
#[contract]
pub struct SplitStreamVault;

#[contractimpl]
impl SplitStreamVault {
    /// One-time initialization. Stores the admin, oracle (CI relay), the
    /// SEP-41 token and the challenge window in instance storage.
    ///
    /// `challenge_window_secs` is the dispute period between posting a cycle
    /// root and claims opening. `None` uses the default of 86,400 seconds
    /// (24h), the window every earlier deployment has. `Some(secs)` must be
    /// within `MIN_CHALLENGE_WINDOW_SECS..=MAX_CHALLENGE_WINDOW_SECS`
    /// (1 hour to 30 days), otherwise `InvalidChallengeWindow`. The window is
    /// fixed for the life of the deployment.
    pub fn initialize(
        env: Env,
        admin: Address,
        oracle: Address,
        token: Address,
        challenge_window_secs: Option<u64>,
    ) -> Result<(), SplitStreamError> {
        // Checked before `require_auth` so a second call reports the real
        // reason for the failure rather than an auth trap for a different key.
        if storage::is_initialized(&env) {
            return Err(SplitStreamError::AlreadyInitialized);
        }
        admin.require_auth();
        let window = challenge_window_secs.unwrap_or(types::DEFAULT_CHALLENGE_WINDOW_SECS);
        if !(types::MIN_CHALLENGE_WINDOW_SECS..=types::MAX_CHALLENGE_WINDOW_SECS).contains(&window)
        {
            return Err(SplitStreamError::InvalidChallengeWindow);
        }
        storage::set_admin(&env, &admin);
        storage::set_oracle(&env, &oracle);
        storage::set_token(&env, &token);
        storage::set_challenge_window_secs(&env, window);
        storage::set_schema_version(&env, storage::CURRENT_SCHEMA_VERSION);
        storage::bump_instance(&env);

        env.events().publish(
            (
                Symbol::new(&env, EVENT_INITIALIZED),
                admin.clone(),
                oracle.clone(),
                token.clone(),
            ),
            (),
        );
        Ok(())
    }

    /// Deposit pooled funds into the vault from `from` via the token contract.
    /// Rejected with `DepositsPaused` while the admin pause switch is on.
    pub fn deposit(env: Env, from: Address, amount: i128) -> Result<(), SplitStreamError> {
        let token = storage::get_token(&env)?;
        from.require_auth();
        storage::bump_instance(&env);
        if storage::get_deposits_paused(&env) {
            return Err(SplitStreamError::DepositsPaused);
        }
        if amount <= 0 || amount < storage::get_min_deposit(&env) {
            return Err(SplitStreamError::InvalidAmount);
        }

        let contract = env.current_contract_address();
        let to: MuxedAddress = (&contract).into();
        token::TokenClient::new(&env, &token).transfer(&from, &to, &amount);

        env.events()
            .publish((Symbol::new(&env, EVENT_DEPOSIT), from.clone(), amount), ());
        Ok(())
    }

    /// Post a cycle's payout-manifest root (oracle-gated). One post per cycle;
    /// corrections go through `challenge_and_replace_root`.
    pub fn post_cycle_root(
        env: Env,
        cycle_id: u64,
        root: BytesN<32>,
        total_amount: i128,
    ) -> Result<(), SplitStreamError> {
        let oracle = storage::get_oracle(&env)?;
        oracle.require_auth();
        storage::bump_instance(&env);

        if storage::get_cycle_info(&env, cycle_id).is_some() {
            return Err(SplitStreamError::CycleAlreadyPosted);
        }

        let posted_at = env.ledger().timestamp();
        let info = types::CycleInfo {
            root: root.clone(),
            total_amount,
            posted_at,
            claims_started: false,
            replaced: false,
        };
        storage::set_cycle_info(&env, cycle_id, &info);

        // Topic fields keep the original first three fields; posted_at is the
        // data payload so existing indexers reading the topic tuple still work.
        env.events().publish(
            (
                Symbol::new(&env, EVENT_CYCLE_POSTED),
                cycle_id,
                root.clone(),
                total_amount,
            ),
            posted_at,
        );
        Ok(())
    }

    /// Challenge and replace a cycle's root within the dispute window
    /// (admin-gated — deliberately not the oracle, so the automated relay
    /// cannot override its own dispute window).
    ///
    /// Fails once claims have started, once the challenge window has closed
    /// (`posted_at + get_challenge_window_secs()`, default 24h), or on a
    /// second replacement. The original `posted_at` is preserved: the window
    /// bounds total dispute time from the original post.
    pub fn challenge_and_replace_root(
        env: Env,
        cycle_id: u64,
        new_root: BytesN<32>,
        new_total_amount: i128,
    ) -> Result<(), SplitStreamError> {
        let admin = storage::get_admin(&env)?;
        admin.require_auth();
        storage::bump_instance(&env);

        if storage::is_cycle_retired(&env, cycle_id) {
            return Err(SplitStreamError::CycleRetired);
        }

        let mut cycle =
            storage::get_cycle_info(&env, cycle_id).ok_or(SplitStreamError::CycleNotFound)?;

        if cycle.claims_started {
            return Err(SplitStreamError::ClaimsAlreadyStarted);
        }
        let elapsed = env.ledger().timestamp().saturating_sub(cycle.posted_at);
        if elapsed >= storage::get_challenge_window_secs(&env) {
            return Err(SplitStreamError::ChallengeWindowClosed);
        }
        if cycle.replaced {
            return Err(SplitStreamError::RootAlreadyReplaced);
        }

        cycle.root = new_root.clone();
        cycle.total_amount = new_total_amount;
        cycle.replaced = true;
        storage::set_cycle_info(&env, cycle_id, &cycle);

        env.events().publish(
            (
                Symbol::new(&env, EVENT_CYCLE_ROOT_REPLACED),
                cycle_id,
                new_root.clone(),
                new_total_amount,
            ),
            (),
        );
        Ok(())
    }

    /// Prove a `(contributor, amount)` entry against the current cycle root
    /// and credit the contributor's pull-payment balance.
    ///
    /// Returns the credited amount (the `amount` argument) on success. Error
    /// paths and the `claim_credited` event are unchanged.
    ///
    /// Enforces the challenge window: claims are rejected until the configured
    /// window (default 24h) has elapsed since `posted_at`. The first successful claim sets
    /// `claims_started`, making the root final.
    pub fn credit_claim(
        env: Env,
        contributor: Address,
        cycle_id: u64,
        amount: i128,
        proof: Vec<BytesN<32>>,
    ) -> Result<i128, SplitStreamError> {
        claims::credit_claim(&env, &contributor, cycle_id, amount, &proof)
    }

    /// Set the minimum deposit accepted by `deposit` (admin-only). Default 0.
    pub fn set_min_deposit(env: Env, amount: i128) -> Result<(), SplitStreamError> {
        let admin = storage::get_admin(&env)?;
        admin.require_auth();
        storage::bump_instance(&env);
        if amount < 0 {
            return Err(SplitStreamError::InvalidAmount);
        }
        storage::set_min_deposit(&env, amount);
        env.events()
            .publish((Symbol::new(&env, "min_deposit_set"), amount), ());
        Ok(())
    }

    /// Withdraw the contributor's full claimable balance.
    pub fn withdraw(env: Env, contributor: Address) -> Result<(), SplitStreamError> {
        claims::withdraw(&env, &contributor)
    }

    /// Configure the fixed basis-point split list; the bps must sum to
    /// exactly 10_000.
    pub fn configure_fixed_shares(
        env: Env,
        shares: Vec<(Address, u32)>,
    ) -> Result<(), SplitStreamError> {
        fixed_split::configure_fixed_shares(&env, &shares)
    }

    /// Configure (or clear, with `None`) the dust sink that receives
    /// fixed-split integer-division remainders (admin-gated).
    pub fn set_dust_sink(env: Env, sink: Option<Address>) -> Result<(), SplitStreamError> {
        fixed_split::set_dust_sink(&env, sink)
    }

    /// Distribute `amount` to fixed-share recipients (oracle-gated — the
    /// cycle-automated trigger). When a dust sink is configured, the
    /// integer-division remainder is credited to it instead of staying free in
    /// the vault.
    pub fn distribute_fixed(env: Env, amount: i128) -> Result<(), SplitStreamError> {
        fixed_split::distribute_fixed(&env, amount)
    }

    /// Distribute `amount` to fixed-share recipients (admin-gated — a manual
    /// trigger for maintainers without the oracle key). Same body and event
    /// emissions as `distribute_fixed`; only the authorization differs.
    pub fn admin_distribute_fixed(env: Env, amount: i128) -> Result<(), SplitStreamError> {
        fixed_split::admin_distribute_fixed(&env, amount)
    }

    /// Create (or re-create) a linear vesting schedule for a contributor,
    /// preserving any already-claimed amount.
    pub fn create_vesting(
        env: Env,
        contributor: Address,
        total: i128,
        duration_ledgers: u32,
    ) -> Result<(), SplitStreamError> {
        vesting::create_vesting(&env, &contributor, total, duration_ledgers)
    }

    /// Claim the newly vested amount; transfers directly to the contributor.
    /// Returns the amount claimed (0 is a legitimate no-new-vesting state).
    pub fn claim_vested(env: Env, contributor: Address) -> Result<i128, SplitStreamError> {
        vesting::claim_vested(&env, &contributor)
    }

    /// Register (or overwrite) a sweep request, starting the configured sweep
    /// timelock (72h default). The value in force is captured into the
    /// request, so later timelock changes cannot shorten this request's wait.
    pub fn request_sweep(env: Env, to: Address, amount: i128) -> Result<(), SplitStreamError> {
        sweep::request_sweep(&env, &to, amount)
    }

    /// Execute the pending sweep once the request's timelock has elapsed.
    pub fn execute_sweep(env: Env) -> Result<(), SplitStreamError> {
        sweep::execute_sweep(&env)
    }

    /// Cancel any pending sweep request (idempotent). Emits
    /// `sweep_cancelled(to, amount)` with the discarded request only when one
    /// existed.
    pub fn cancel_sweep(env: Env) -> Result<(), SplitStreamError> {
        sweep::cancel_sweep(&env)
    }

    /// Pause or resume new deposits (admin-gated incident switch). While
    /// paused, `deposit` fails with `DepositsPaused`; claims, withdrawals,
    /// vesting and sweeps keep working. Emits `deposits_paused_changed`.
    pub fn set_deposits_paused(env: Env, paused: bool) -> Result<(), SplitStreamError> {
        let admin = storage::get_admin(&env)?;
        admin.require_auth();
        storage::bump_instance(&env);
        storage::set_deposits_paused(&env, paused);

        env.events().publish(
            (Symbol::new(&env, EVENT_DEPOSITS_PAUSED_CHANGED), paused),
            (),
        );
        Ok(())
    }

    /// Admin-only, idempotent schema migration. Rejects a stored version newer
    /// than this contract supports.
    pub fn migrate(env: Env) -> Result<(), SplitStreamError> {
        let admin = storage::get_admin(&env)?;
        admin.require_auth();
        storage::bump_instance(&env);

        let from = storage::get_schema_version(&env);
        if from > storage::CURRENT_SCHEMA_VERSION {
            return Err(SplitStreamError::UnsupportedSchemaVersion);
        }
        if from == storage::CURRENT_SCHEMA_VERSION {
            return Ok(());
        }
        // Step 0 -> 1: old deployments had no SchemaVersion key; the marker is
        // sufficient because all v1 keys were already present.
        storage::set_schema_version(&env, storage::CURRENT_SCHEMA_VERSION);
        env.events().publish(
            (
                Symbol::new(&env, "schema_migrated"),
                from,
                storage::CURRENT_SCHEMA_VERSION,
            ),
            (),
        );
        Ok(())
    }

    /// Rotate the oracle (CI relay) key. Admin-gated: the admin authorizes the
    /// change, the new oracle is stored, the instance TTL is bumped and
    /// `oracle_changed(old_oracle, new_oracle)` is emitted. The old oracle's
    /// `post_cycle_root` and `distribute_fixed` calls fail auth immediately;
    /// existing cycles, balances, vesting and sweep state are untouched.
    pub fn set_oracle(env: Env, new_oracle: Address) -> Result<(), SplitStreamError> {
        let admin = storage::get_admin(&env)?;
        admin.require_auth();
        storage::bump_instance(&env);

        let old_oracle = storage::get_oracle(&env)?;
        storage::set_oracle(&env, &new_oracle);

        env.events().publish(
            (
                Symbol::new(&env, EVENT_ORACLE_CHANGED),
                old_oracle,
                new_oracle,
            ),
            (),
        );
        Ok(())
    }

    /// Retire an unclaimed cycle after the grace period. Retired cycles can
    /// never be claimed or replaced; balances and totals are untouched.
    pub fn retire_cycle(env: Env, cycle_id: u64) -> Result<(), SplitStreamError> {
        let admin = storage::get_admin(&env)?;
        admin.require_auth();
        storage::bump_instance(&env);

        if storage::is_cycle_retired(&env, cycle_id) {
            return Err(SplitStreamError::CycleRetired);
        }
        let cycle =
            storage::get_cycle_info(&env, cycle_id).ok_or(SplitStreamError::CycleNotFound)?;
        if cycle.claims_started {
            return Err(SplitStreamError::ClaimsAlreadyStarted);
        }
        let elapsed = env.ledger().timestamp().saturating_sub(cycle.posted_at);
        if elapsed < types::RETIREMENT_GRACE_SECS {
            return Err(SplitStreamError::RetirementGracePeriodActive);
        }

        storage::set_cycle_retired(&env, cycle_id);
        env.events()
            .publish((Symbol::new(&env, "cycle_retired"), cycle_id), ());
        Ok(())
    }

    /// Update the sweep timelock (admin-gated). Rejects values below the
    /// 24-hour floor (`MIN_SWEEP_TIMELOCK_SECS`) with `SweepTimelockTooShort`
    /// and emits `sweep_timelock_changed(old, new)`. Pending requests keep the
    /// timelock captured when they were requested.
    pub fn set_sweep_timelock(env: Env, secs: u64) -> Result<(), SplitStreamError> {
        sweep::set_sweep_timelock(&env, secs)
    }

    /// Start a two-step admin handover. Admin-gated: stores `new_admin` as the
    /// pending admin in persistent storage (overwriting any previous pending
    /// value), extends the pending entry's TTL and the instance TTL, and emits
    /// `admin_transfer_started(admin, new_admin)`. The current admin keeps all
    /// powers until the pending admin calls `accept_admin`.
    pub fn transfer_admin(env: Env, new_admin: Address) -> Result<(), SplitStreamError> {
        let admin = storage::get_admin(&env)?;
        admin.require_auth();
        storage::bump_instance(&env);
        storage::set_pending_admin(&env, &new_admin);

        env.events().publish(
            (
                Symbol::new(&env, EVENT_ADMIN_TRANSFER_STARTED),
                admin,
                new_admin,
            ),
            (),
        );
        Ok(())
    }

    /// Complete a pending admin handover. Requires the pending admin's
    /// authorization, swaps `Admin` to the pending address, clears the pending
    /// entry, bumps the instance TTL and emits
    /// `admin_transfer_accepted(previous_admin, new_admin)`. Returns
    /// `NoPendingAdmin` when no transfer is pending.
    pub fn accept_admin(env: Env) -> Result<(), SplitStreamError> {
        let pending = storage::get_pending_admin(&env).ok_or(SplitStreamError::NoPendingAdmin)?;
        pending.require_auth();
        let previous = storage::get_admin(&env)?;
        storage::bump_instance(&env);
        storage::set_admin(&env, &pending);
        storage::clear_pending_admin(&env);

        env.events().publish(
            (
                Symbol::new(&env, EVENT_ADMIN_TRANSFER_ACCEPTED),
                previous,
                pending,
            ),
            (),
        );
        Ok(())
    }

    // ── View functions (read-only, no auth) ────────────────────────────────

    /// Stored admin address. Returns `NotInitialized` (1) before `initialize`.
    /// Read-only: no storage writes, no TTL bump and no event.
    pub fn get_admin(env: Env) -> Result<Address, SplitStreamError> {
        storage::get_admin(&env)
    }

    /// Stored oracle address. Returns `NotInitialized` (1) before `initialize`.
    /// Read-only: no storage writes, no TTL bump and no event.
    pub fn get_oracle(env: Env) -> Result<Address, SplitStreamError> {
        storage::get_oracle(&env)
    }

    /// Claimable pull-payment balance for a contributor.
    pub fn get_balance(env: Env, contributor: Address) -> i128 {
        storage::get_balance(&env, &contributor)
    }

    /// Challenge-window state for a cycle, if posted.
    pub fn get_cycle_info(env: Env, cycle_id: u64) -> Option<CycleInfo> {
        storage::get_cycle_info(&env, cycle_id)
    }

    /// Merkle root of a cycle's payout manifest, or `None` when the cycle has
    /// not been posted. Matches `get_cycle_info(cycle_id).root` before and
    /// after a replacement.
    pub fn get_cycle_root(env: Env, cycle_id: u64) -> Option<BytesN<32>> {
        storage::get_cycle_root(&env, cycle_id)
    }

    /// Whether a contributor has already claimed for a cycle.
    pub fn has_claimed(env: Env, cycle_id: u64, contributor: Address) -> bool {
        storage::get_cycle_claimed(&env, cycle_id, &contributor)
    }

    /// One-call claim snapshot for SDKs: root, total, posted_at, whether
    /// claims are open, whether this contributor claimed, and their balance.
    /// Read-only: no storage writes and no TTL bump.
    pub fn get_claim_context(env: Env, cycle_id: u64, contributor: Address) -> ClaimContext {
        let info = storage::get_cycle_info(&env, cycle_id);
        let (root, total_amount, posted_at, claims_open) = match info {
            Some(c) => {
                let elapsed = env.ledger().timestamp().saturating_sub(c.posted_at);
                (
                    Some(c.root),
                    c.total_amount,
                    c.posted_at,
                    elapsed >= storage::get_challenge_window_secs(&env),
                )
            }
            None => (None, 0, 0, false),
        };
        ClaimContext {
            root,
            total_amount,
            posted_at,
            claims_open,
            claimed: storage::get_cycle_claimed(&env, cycle_id, &contributor),
            balance: storage::get_balance(&env, &contributor),
        }
    }

    /// Composite claim snapshot for one contributor and cycle: whether the
    /// cycle is posted, whether this contributor already claimed, their
    /// credited amount (pull-payment balance), whether claims are open and the
    /// deadline (`posted_at + CHALLENGE_WINDOW_SECS`). An unposted cycle is
    /// reported explicitly as `cycle_posted = false`, `claims_open = false`
    /// and `deadline = 0`. Read-only: no storage writes, no TTL bump and no
    /// event.
    pub fn get_claim_status(env: Env, contributor: Address, cycle_id: u64) -> ClaimStatus {
        let info = storage::get_cycle_info(&env, cycle_id);
        let window = storage::get_challenge_window_secs(&env);
        let (cycle_posted, claims_open, deadline) = match info {
            Some(c) => {
                let elapsed = env.ledger().timestamp().saturating_sub(c.posted_at);
                (true, elapsed >= window, c.posted_at.saturating_add(window))
            }
            None => (false, false, 0),
        };
        ClaimStatus {
            cycle_posted,
            claimed: storage::get_cycle_claimed(&env, cycle_id, &contributor),
            credited_amount: storage::get_balance(&env, &contributor),
            claims_open,
            deadline,
        }
    }

    /// Compile-time contract identity (`name`, `version`, `author`) for
    /// explorers and wallets. Values are constants: no storage, no auth, no
    /// TTL bump.
    pub fn get_metadata(env: Env) -> ContractMetadata {
        ContractMetadata {
            name: String::from_str(&env, types::METADATA_NAME),
            version: String::from_str(&env, types::CONTRACT_VERSION),
            author: String::from_str(&env, types::METADATA_AUTHOR),
        }
    }

    /// The configured sweep timelock in seconds; 72 hours when never set.
    pub fn get_sweep_timelock(env: Env) -> u64 {
        storage::get_sweep_timelock(&env)
    }

    /// Vesting schedule for a contributor, if any.
    pub fn get_vesting(env: Env, contributor: Address) -> Option<VestingData> {
        storage::get_vesting(&env, &contributor)
    }

    /// Remaining amount still owed under a contributor's vesting schedule
    /// (`total - claimed`, floored at zero); `0` when there is no schedule.
    /// Read-only: no storage writes, no TTL bump and no event.
    pub fn get_vesting_remaining(env: Env, contributor: Address) -> i128 {
        vesting::get_vesting_remaining(&env, &contributor)
    }

    /// The configured fixed split list.
    pub fn get_fixed_shares(env: Env) -> Vec<(Address, u32)> {
        storage::get_fixed_shares(&env)
    }

    /// A single recipient's basis points in the fixed split list, or `None`
    /// when shares are unconfigured or the recipient is absent. Consistent
    /// with `get_fixed_shares`; read-only (no TTL bump, no event).
    pub fn get_fixed_share(env: Env, recipient: Address) -> Option<u32> {
        fixed_split::get_fixed_share(&env, &recipient)
    }

    /// Sum of every contributor's outstanding pull-payment balance.
    pub fn get_total_credited(env: Env) -> i128 {
        storage::get_credited_total(&env)
    }

    /// Amount still owed under vesting schedules (`sum(total - claimed)`).
    pub fn get_vesting_reserved(env: Env) -> i128 {
        storage::get_vesting_reserved(&env)
    }

    /// Read-only breakdown of `get_available_funds()`: on-hand balance,
    /// credited balances, vesting reserved and the resulting free amount.
    /// All arithmetic saturates.
    pub fn get_available_funds_breakdown(env: Env) -> AvailableFundsBreakdown {
        let on_hand = match storage::get_token(&env) {
            Ok(token) => soroban_sdk::token::TokenClient::new(&env, &token)
                .balance(&env.current_contract_address()),
            Err(_) => 0,
        };
        let credited = storage::get_credited_total(&env);
        let reserved = storage::get_vesting_reserved(&env);
        let available = on_hand
            .saturating_sub(credited)
            .saturating_sub(reserved)
            .max(0);
        AvailableFundsBreakdown {
            on_hand,
            credited,
            reserved,
            available,
        }
    }

    /// Whether a sweep request is pending. Returns false before initialize.
    pub fn has_sweep_pending(env: Env) -> bool {
        storage::has_sweep_request(&env)
    }

    /// One-call liability snapshot: `credited_total` (pull-payment balances),
    /// `vesting_reserved` (unvested schedule remaining) and their saturating
    /// `total`. Matches `get_total_credited()` and `get_vesting_reserved()`
    /// without straddling two invocations. Read-only: no storage writes and no
    /// TTL bump.
    pub fn get_liabilities(env: Env) -> Liabilities {
        let credited_total = storage::get_credited_total(&env);
        let vesting_reserved = storage::get_vesting_reserved(&env);
        Liabilities {
            credited_total,
            vesting_reserved,
            total: credited_total.saturating_add(vesting_reserved),
        }
    }

    /// Token balance the vault actually controls: credited balances plus
    /// vesting liability are excluded, so this is the most `execute_sweep`
    /// can move. Floored at zero, since an under-funded vault owes more than
    /// it holds.
    pub fn get_available_funds(env: Env) -> i128 {
        let token = match storage::get_token(&env) {
            Ok(token) => token,
            Err(_) => return 0,
        };
        let on_hand = soroban_sdk::token::TokenClient::new(&env, &token)
            .balance(&env.current_contract_address());
        let reserved = storage::get_reserved_total(&env).unwrap_or(i128::MAX);
        on_hand.saturating_sub(reserved).max(0)
    }

    /// Pending sweep request (`to`, `amount`, `requested_at`), or `None` when
    /// nothing is pending (before any request, and after cancel or execute).
    /// `SweepRequestData::ready_at()` returns the earliest executable
    /// timestamp (`requested_at + SWEEP_TIMELOCK_SECS`). Read-only: no storage
    /// write, no TTL bump and no event.
    pub fn get_sweep_request(env: Env) -> Option<SweepRequestData> {
        storage::get_sweep_request(&env).ok()
    }

    /// This deployment's challenge window in seconds, as set by `initialize`
    /// (86,400 for deployments initialized before it was configurable).
    /// Claims open, and `challenge_and_replace_root` closes, at exactly
    /// `posted_at + window`. Read-only: no storage write and no TTL bump.
    pub fn get_challenge_window_secs(env: Env) -> u64 {
        storage::get_challenge_window_secs(&env)
    }

    /// Compile-time semantic contract version as
    /// `(major << 16) | (minor << 8) | patch`, mirroring
    /// `contracts/vault/Cargo.toml`. Read-only: no storage write, no TTL bump
    /// and no event.
    pub fn get_version(_env: Env) -> u32 {
        CONTRACT_VERSION
    }

    /// Earliest ledger timestamp at which the pending sweep can execute
    /// (`requested_at + SWEEP_TIMELOCK_SECS`), or `None` when no request is
    /// pending (never requested, cancelled, or executed). Read-only: no
    /// storage writes and no TTL bump.
    pub fn get_next_sweep_at(env: Env) -> Option<u64> {
        sweep::get_next_sweep_at(&env)
    }
}
