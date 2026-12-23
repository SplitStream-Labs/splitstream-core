# ADR: Oracle/admin distribution split

**Status:** Superseded by [ADR 0005](0005-single-distribute-fixed-caller-argument.md).

## Context

SDK auth removed caller introspection; an "admin OR oracle" check cannot be expressed in one function. Two entry points keep both automation and manual recovery.

## Decision

Fixed distributions have two entry points: `distribute_fixed` (oracle) and `admin_distribute_fixed` (admin), sharing one internal body.

## Alternatives

Single role-gated function; off-chain relay only.

## Consequences

Two auth surfaces but identical credits/events by construction.

## Links

- Code: `fixed_split.rs::distribute_fixed`, `fixed_split.rs::admin_distribute_fixed`
- Related issue: #131
