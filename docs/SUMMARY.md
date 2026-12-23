# splitstream-core docs

This repo owns the protocol's core mechanics and the contract reference — the
settlement logic itself. Read in this order:

1. [Introduction](introduction.md) — what this repo is, its role in SplitStream, and the problem it solves.
2. [Protocol mechanics](protocol-mechanics.md) — the cycle lifecycle, a worked numeric example, the challenge window, and the three settlement strategies.
3. [Contract reference](contract-reference.md) — all 29 public functions, the authorization table, the full error enum, deployed Testnet addresses, and the storage layout.
4. [For maintainers](for-maintainers.md) — the admin operations: key rotation, fixed splits, vesting schedules, disputes, sweeps, and the release checklist.
5. [Developer guide](developer-guide.md) — toolchain, build and test commands, and deployment steps.
6. [Contributing](contributing.md) — the cross-repo contract this repo's interface is part of, and how to land changes.
7. [Upgrades](upgrades.md) — template for contract upgrades and storage migrations.
8. [Repository security scanning](security-scanning.md) — malware scanner rules, usage and allowlist policy.
9. [Audit readiness](audit-readiness.md) — readiness checklist and evidence for external review.
10. [Monitoring](monitoring.md) — health, metrics and alerting guidance.
11. [Security](security.md) — security policy and bounty details.
12. [FAQ](faq.md) — answers for contributors, maintainers and integrators.
13. [Glossary](glossary.md) — shared terms used across the docs and contract code.
14. Architecture decision records:
    - [Pull payments (ADR 0001)](adr/0001-pull-payments.md) — payouts credit a balance that the contributor withdraws.
    - [Admin-only root replacement (ADR 0002)](adr/0002-admin-only-root-replacement.md) — only the admin replaces a posted root, once, within 24h.
    - [Oracle/admin distribution split (ADR 0003)](adr/0003-oracle-admin-distribution-split.md) — two entry points share one internal body (superseded by ADR 0005).
    - [Persistent sweep request (ADR 0004)](adr/0004-persistent-sweep-request.md) — the pending sweep lives in persistent storage.
    - [Single distribute_fixed with explicit caller (ADR 0005)](adr/0005-single-distribute-fixed-caller-argument.md) — one entry point accepts the admin or the oracle as `caller`; supersedes ADR 0003.
