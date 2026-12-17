# ADR: Pull payments

## Context

Push tokens during claim would loop over unbounded contributor lists and let a malicious token or recipient re-enter mid-loop. Pull payments bound each transaction and put withdrawal under the contributor's auth.

## Decision

Every payout credits a pull-payment balance instead of pushing tokens in the same call.

## Alternatives

Push on claim; batch transfers by admin.

## Consequences

Claim and withdraw are separate transactions; a contributor must call `withdraw`.

## Links

- Code: `claims.rs::credit_claim`, `claims.rs::withdraw`
- Related issue: #131
