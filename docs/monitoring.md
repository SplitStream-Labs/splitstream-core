# Monitoring and alert thresholds

Map vault events to reasons to care, thresholds and alert routing. Alerts must
distinguish admin, oracle and contributor actions.

| Event | Reason to care | Alert threshold | Actor |
|---|---|---|---|
| `sweep_requested` | Admin wants to move free funds | Any request; page if amount > 10% of TVL or outside maintenance | Admin |
| `sweep_executed` | Funds leave the vault | Any execution | Admin |
| `sweep_cancelled` | Request withdrawn | Informational | Admin |
| `cycle_root_replaced` | Manifest correction | Any replacement; warn if inside 24h window | Admin |
| `fixed_shares_configured` | Config change | Any change | Admin |
| `vesting_created` | New retention commitment | Any creation or increase | Admin |
| `cycle_posted` | New payout cycle | Warn if no cycle posted for 7 days (missed heartbeat) | Oracle |
| `fixed_distributed` | Balance credits | Warn if outside usual cadence | Oracle |
| `claim_credited` | Contributor claim | Informational; alert on repeated InvalidProof attempts (tx errors) | Contributor |
| `withdrawn` | Token outflow | Aggregate daily; alert on spike | Contributor |

## Missed heartbeat

Alert if no `cycle_posted` event for the configured N days (default 7). Alert
if `get_available_funds()` drops below zero expectations or reserved liabilities
exceed on-hand balance.

## Queries and indexer

Use the Soroban RPC `getEvents` stream filtered by the vault contract id, or the
team's Stellar Expert / Horizon event indexer. Link this spec from the
[maintainer page](for-maintainers.md) and the [admin incident runbook](for-maintainers.md#admin-key-operations-runbook).
