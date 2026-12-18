# External audit readiness checklist

## Scope

- Files: `contracts/vault/src/{lib,storage,types,errors,merkle,claims,fixed_split,vesting,sweep}.rs`
- Out of scope: docs, scripts, CI, off-chain SDK/CLI.
- Commit to audit: current `main` head at engagement start (record SHA here).

## Links

- [Threat model and invariants](../SECURITY.md#threat-model)
- Invariant-to-test table: SECURITY.md (added by #182) or tracked gap
- ABI snapshot: `docs/contract-reference.md`
- Build reproduction: `docs/developer-guide.md#build-and-test` (stellar-cli 28.1.0, Rust 1.91)

## Known deviations

- No admin/oracle rotation entry point; keys are permanent per deployment.
- Vesting pays directly from the vault balance, not through pull-payment balances.
- Basis-point splits truncate per recipient and leave dust in the vault.

## Questions for the audit firm

1. Can a re-entrant or malicious SEP-41 token corrupt balances or double-pay?
2. Is the 24h challenge window and one-replacement rule sufficient against a malicious oracle?
3. Can a retired/invalid cycle be claimed or replaced?
4. Are all liability updates atomic with balance writes?
5. Can an admin sweep strand a claim or vesting entitlement?

## Budget estimate

Placeholder: TBD after scoping calls.

## Findings handling

We will triage every finding, fix critical/high findings before Mainnet, publish
a remediation report, and track accepted risks in SECURITY.md.
