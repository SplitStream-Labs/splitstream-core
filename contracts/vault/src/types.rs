//! Data types shared by the vault's storage and logic modules.

use soroban_sdk::{contracttype, Address, BytesN};

/// Challenge-window state for one payout cycle.
///
/// A posted root is not immediately claimable: maintainers have a fixed
/// [`CHALLENGE_WINDOW_SECS`] window to catch a bad points calculation and
/// correct it on-chain (once) before any contributor can extract funds against
/// it.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CycleInfo {
    /// Merkle root of the payout manifest for this cycle.
    pub root: BytesN<32>,
    /// Total amount the manifest allocates for this cycle.
    pub total_amount: i128,
    /// Ledger timestamp (seconds) the root was posted; the challenge window is
    /// measured from this instant and does not restart on replacement.
    pub posted_at: u64,
    /// True after the first successful `credit_claim` — locks out replacement.
    pub claims_started: bool,
    /// True once the root has been challenged and replaced (one replacement max).
    pub replaced: bool,
}

/// Dispute window before claims open, in seconds (24 hours).
pub const CHALLENGE_WINDOW_SECS: u64 = 86_400;

/// Linear vesting schedule for a maintainer retention reward.
///
/// `claimed` is preserved across schedule re-creation so a replaced schedule
/// can never let a contributor re-claim already-vested funds.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VestingData {
    /// Total amount vested over the duration.
    pub total: i128,
    /// Amount already claimed.
    pub claimed: i128,
    /// Ledger sequence at which vesting started.
    pub start_ledger: u32,
    /// Vesting duration in ledgers.
    pub duration_ledgers: u32,
}

/// A pending sweep request subject to the sweep timelock.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SweepRequestData {
    /// Destination of the sweep.
    pub to: Address,
    /// Amount to sweep.
    pub amount: i128,
    /// Ledger timestamp (seconds) the request was made; the timelock is
    /// measured from this instant.
    pub requested_at: u64,
}

impl SweepRequestData {
    /// Ledger timestamp (seconds) at which this sweep becomes executable:
    /// `requested_at + SWEEP_TIMELOCK_SECS` (saturating). Derived on demand —
    /// never stored — so the timelock formula lives in exactly one place.
    pub fn ready_at(&self) -> u64 {
        self.requested_at
            .saturating_add(crate::sweep::SWEEP_TIMELOCK_SECS)
    }
}

/// Frozen event topic names (part of the cross-repo ABI). Every emit site and
/// test uses these constants so a typo cannot silently change the topic.
pub const EVENT_INITIALIZED: &str = "initialized";
pub const EVENT_DEPOSIT: &str = "deposit";
pub const EVENT_CYCLE_POSTED: &str = "cycle_posted";
pub const EVENT_CYCLE_ROOT_REPLACED: &str = "cycle_root_replaced";
pub const EVENT_CLAIM_CREDITED: &str = "claim_credited";
pub const EVENT_WITHDRAWN: &str = "withdrawn";
pub const EVENT_FIXED_SHARES_CONFIGURED: &str = "fixed_shares_configured";
pub const EVENT_FIXED_DISTRIBUTED: &str = "fixed_distributed";
pub const EVENT_VESTING_CREATED: &str = "vesting_created";
pub const EVENT_VESTED_CLAIMED: &str = "vested_claimed";
pub const EVENT_SWEEP_REQUESTED: &str = "sweep_requested";
pub const EVENT_SWEEP_EXECUTED: &str = "sweep_executed";
pub const EVENT_SWEEP_CANCELLED: &str = "sweep_cancelled";
pub const EVENT_ORACLE_CHANGED: &str = "oracle_changed";
pub const EVENT_ADMIN_TRANSFER_STARTED: &str = "admin_transfer_started";
pub const EVENT_ADMIN_TRANSFERRED: &str = "admin_transferred";

/// Semantic version of the deployed vault contract.
///
/// `major` increments on breaking ABI changes, `minor` on backwards-compatible
/// ABI additions and `patch` on implementation fixes with no ABI change. The
/// value must match the `version` field in `contracts/vault/Cargo.toml`; both
/// are bumped together in the same commit on any ABI change (see the release
/// checklist in `docs/for-maintainers.md`).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContractVersion {
    /// Breaking ABI changes.
    pub major: u32,
    /// Backwards-compatible ABI additions.
    pub minor: u32,
    /// Fixes with no ABI change.
    pub patch: u32,
}

/// Compile-time contract version (`0.1.0`, matching `contracts/vault/Cargo.toml`).
pub const CONTRACT_VERSION: ContractVersion = ContractVersion {
    major: 0,
    minor: 1,
    patch: 0,
};

/// Batch read snapshot for SDK claim checks (single invocation, no TTL bump).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimContext {
    /// Stored cycle root, or `None` when the cycle has not been posted.
    pub root: Option<BytesN<32>>,
    /// Total amount committed for the cycle; `0` when unposted.
    pub total_amount: i128,
    /// Timestamp the root was posted; `0` when unposted.
    pub posted_at: u64,
    /// Whether claims are open right now under the challenge-window rule.
    pub claims_open: bool,
    /// Whether this contributor already claimed for this cycle.
    pub claimed: bool,
    /// Contributor's current pull-payment balance.
    pub balance: i128,
}
