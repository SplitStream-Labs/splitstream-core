# ADR: Persistent sweep request

## Context

Temporary storage has a Mainnet maximum TTL of 17,280 ledgers (~1 day), shorter than the 72-hour sweep timelock.

## Decision

The pending sweep request is stored in persistent storage.

## Alternatives

Store the request in temporary storage.

## Consequences

Request survives the full timelock; persistent TTL must be maintained on write.

## Links

- Code: `storage.rs::SweepRequest`, `sweep.rs`
- Related issue: #131
