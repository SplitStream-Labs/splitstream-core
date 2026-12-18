# ADR: Admin-only root replacement

## Context

The oracle relay posts roots automatically. Allowing it to replace its own root would let a compromised relay bypass the dispute window.

## Decision

Only the admin can replace a posted root, once, inside the 24h window.

## Alternatives

Oracle can replace; anyone can replace with proof.

## Consequences

Admin key is a separate trust anchor; replacement is bounded by the window and `claims_started`.

## Links

- Code: `lib.rs::challenge_and_replace_root`
- Related issue: #131
