# Bug bounty scope and reward policy

## In scope

Contract logic in `contracts/vault/src/`: authorization, accounting, timelocks,
challenge window, Merkle verification, retirement and sweep limits. Reports must
reference an invariant in [SECURITY.md](../SECURITY.md).

## Out of scope

UI, documentation typos, third-party services, issues already listed in
SECURITY.md as known considerations.

## Severity and rewards

Rewards are discretionary. Examples:

- Critical: direct theft or permanent lock of funds without auth (e.g. bypassing
  invariant 2, 5 or 8).
- High: griefing a cycle or bypassing a timelock (invariant 1, 3 or 9).
- Medium: incorrect accounting or denial of service with limited impact.
- Low: informational issues, gas/UX improvements.

## Safe harbour and reporting

Report privately via the repository security advisory. We will not pursue legal
action for good-faith research that follows this policy. We aim to acknowledge
within 48 hours, consistent with [SECURITY.md](../SECURITY.md).
