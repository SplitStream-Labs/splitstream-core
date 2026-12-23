# ADR: Single `distribute_fixed` gated on an explicit caller

## Context

ADR 0003 split fixed distributions into `distribute_fixed` (oracle) and `admin_distribute_fixed` (admin) because the SDK has no caller-introspection API and a failed `require_auth` aborts the invocation, so the contract cannot try one role's auth and fall back to the other's. Soroban SDK 30.1.0 still has no such API.

## Decision

One entry point, `distribute_fixed(caller: Address, amount: i128)`. The contract checks that `caller` is the stored admin or the stored oracle, returning `Unauthorized` otherwise, and only then calls `caller.require_auth()`. `admin_distribute_fixed` is removed.

## Alternatives

- Keep two entry points (ADR 0003).
- Wait for a caller-introspection API in a future SDK.
- Keep `admin_distribute_fixed` as a deprecated alias: rejected, since a second auth surface is what this decision removes.

## Consequences

- One auth surface and one body; credits and `fixed_distributed` events are identical for both roles.
- Breaking change for callers: `distribute_fixed` takes `caller` first, and `admin_distribute_fixed` no longer exists.
- Naming the admin or oracle without that key's signature fails auth, so the argument grants nothing by itself.
- After `set_oracle`, the old oracle gets `Unauthorized` rather than an auth failure.

## Links

- Code: `fixed_split.rs::distribute_fixed`
- Supersedes: ADR 0003
- Related issue: #1
