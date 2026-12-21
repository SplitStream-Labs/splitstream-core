# Glossary

Terms match the contract code and reference exactly.

| Term | Definition | More |
|---|---|---|
| **Cycle** | One payout period identified by `cycle_id`. | [Protocol mechanics](protocol-mechanics.md) |
| **Root** | 32-byte Merkle root of a cycle's payout manifest. | [Contract reference](contract-reference.md#public-functions) |
| **Manifest** | Off-chain list of `(contributor, amount)` entries for a cycle. | [Protocol mechanics](protocol-mechanics.md) |
| **Challenge window** | 24-hour period after `posted_at` before claims open. | [Protocol mechanics](protocol-mechanics.md#the-challenge-window) |
| **Sweep** | Admin transfer of free vault funds subject to a timelock (72-hour default, configurable down to a 24-hour floor). | [For maintainers](for-maintainers.md#the-sweep-mechanism) |
| **Pull-payment balance** | Credited amount a contributor withdraws themselves. | [Contract reference](contract-reference.md#public-functions) |
| **Fixed shares** | Basis-point split list summing to exactly 10,000 bps, with at most 32 recipients. | [Protocol mechanics](protocol-mechanics.md) |
| **Vesting** | Linear schedule paid directly on claim; measured in ledger sequence numbers. | [For maintainers](for-maintainers.md#creating-vesting-schedules) |
| **Oracle** | CI relay key that posts roots and triggers distributions. | [For maintainers](for-maintainers.md) |
| **Admin** | Governance key for disputes, shares, vesting and sweeps. | [For maintainers](for-maintainers.md) |
| **CreditedTotal** | Sum of all outstanding pull-payment balances. | [Contract reference](contract-reference.md#storage-layout) |
| **VestingReserved** | Outstanding vesting liability (`sum(total - claimed)`). | [Contract reference](contract-reference.md#storage-layout) |
| **Free funds** | Token balance minus `CreditedTotal` and `VestingReserved`; the sweep cap. | [Contract reference](contract-reference.md#public-functions) |
