//! Data types shared by the vault's storage and logic modules.

use soroban_sdk::{contracttype, Address, BytesN, String};

/// Challenge-window state for one payout cycle.
///
/// A posted root is not immediately claimable: maintainers have the
/// deployment's challenge window (set at `initialize`, default
/// [`DEFAULT_CHALLENGE_WINDOW_SECS`]) to catch a bad points calculation and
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

/// Default dispute window before claims open, in seconds (24 hours). Used when
/// `initialize` is called with `challenge_window_secs = None`, and by
/// deployments initialized before the window was configurable.
pub const DEFAULT_CHALLENGE_WINDOW_SECS: u64 = 86_400;

/// Shortest challenge window `initialize` accepts: one hour.
pub const MIN_CHALLENGE_WINDOW_SECS: u64 = 3_600;

/// Longest challenge window `initialize` accepts: 30 days. Bounds how long a
/// mistyped window could keep every cycle's funds unclaimable.
pub const MAX_CHALLENGE_WINDOW_SECS: u64 = 30 * 86_400;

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
    /// Timelock captured from the configured value at request time.
    /// `execute_sweep` enforces this snapshot so changing the configured
    /// timelock can never shorten an already-pending request's wait.
    pub timelock_secs: u64,
}

/// Contract identity for explorers, wallets and SDKs.
///
/// Every field is rendered on the fly from a compile-time constant; nothing is
/// read from or written to storage.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContractMetadata {
    /// Product name (`SplitStreamVault`).
    pub name: String,
    /// Contract version, matching `get_version()`.
    pub version: String,
    /// Maintainer / source link.
    pub author: String,
}

/// Product name reported by `get_metadata()`.
pub const CONTRACT_NAME: &str = "SplitStreamVault";
/// Version reported by `get_metadata()` and `get_version()`; matches the
/// crate version in `contracts/vault/Cargo.toml`.
pub const CONTRACT_VERSION: &str = "0.1.0";
/// Maintainer link reported by `get_metadata()`.
pub const CONTRACT_AUTHOR: &str = "https://github.com/SplitStream-Labs/splitstream-core";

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
pub const EVENT_DUST_SINK_CONFIGURED: &str = "dust_sink_configured";
pub const EVENT_VESTING_CREATED: &str = "vesting_created";
pub const EVENT_VESTED_CLAIMED: &str = "vested_claimed";
pub const EVENT_SWEEP_REQUESTED: &str = "sweep_requested";
pub const EVENT_SWEEP_EXECUTED: &str = "sweep_executed";
pub const EVENT_SWEEP_CANCELLED: &str = "sweep_cancelled";
pub const EVENT_DEPOSITS_PAUSED_CHANGED: &str = "deposits_paused_changed";
pub const EVENT_SWEEP_TIMELOCK_CHANGED: &str = "sweep_timelock_changed";
pub const EVENT_ORACLE_CHANGED: &str = "oracle_changed";
pub const EVENT_ADMIN_TRANSFER_STARTED: &str = "admin_transfer_started";
pub const EVENT_ADMIN_TRANSFER_ACCEPTED: &str = "admin_transfer_accepted";

/// Semantic version of this contract build, taken from `Cargo.toml` at
/// compile time. `get_metadata().version` and `get_version()` share this
/// value so clients cannot observe two different versions.
pub const CONTRACT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Product name reported by `get_metadata()`.
pub const METADATA_NAME: &str = "SplitStreamVault";
/// Maintainer reported by `get_metadata()`.
pub const METADATA_AUTHOR: &str = "SplitStream Labs";

/// Compile-time contract identity returned by `get_metadata()`. No storage is
/// read or written and the instance TTL is not bumped.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContractMetadata {
    /// Product name; includes `SplitStreamVault`.
    pub name: String,
    /// Semantic version, matching `Cargo.toml` and `get_version()`.
    pub version: String,
    /// Maintainer of the contract.
    pub author: String,
}

/// One-call liability snapshot for solvency monitoring.
///
/// `CreditedTotal` and `VestingReserved` are stored separately in instance
/// storage; reading them through one invocation ensures the reported position
/// cannot straddle two ledger states.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Liabilities {
    /// Sum of every contributor's outstanding pull-payment balance.
    pub credited_total: i128,
    /// Amount still owed under vesting schedules (`sum(total - claimed)`).
    pub vesting_reserved: i128,
    /// Saturating sum of `credited_total` and `vesting_reserved`.
    pub total: i128,
}

/// Breakdown behind `get_available_funds()`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AvailableFundsBreakdown {
    /// Token balance the vault holds.
    pub on_hand: i128,
    /// Outstanding pull-payment balances (`CreditedTotal`).
    pub credited: i128,
    /// Outstanding vesting liability (`VestingReserved`).
    pub reserved: i128,
    /// `max(0, on_hand - credited - reserved)`.
    pub available: i128,
}

/// Grace period after `posted_at` before an unclaimed cycle can be retired.
pub const RETIREMENT_GRACE_SECS: u64 = 2_592_000; // 30 days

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

/// Composite claim-status snapshot for one contributor and one cycle.
///
/// Combines the three calls a claimer previously needed — `has_claimed`,
/// `get_balance` and `get_cycle_info` — into a single read-only view with no
/// storage writes, no TTL bump and no event.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimStatus {
    /// True once a cycle root has been posted for this cycle id; `false` is
    /// the explicit unposted (`None`-like) state.
    pub cycle_posted: bool,
    /// Whether this contributor already claimed for this cycle.
    pub claimed: bool,
    /// Contributor's credited amount: their current pull-payment balance
    /// (`get_balance`), i.e. everything credited and not yet withdrawn.
    pub credited_amount: i128,
    /// Whether claims are open right now under the challenge-window rule.
    pub claims_open: bool,
    /// Timestamp at which claims open (`posted_at + CHALLENGE_WINDOW_SECS`);
    /// `0` when the cycle is unposted.
    pub deadline: u64,
}
