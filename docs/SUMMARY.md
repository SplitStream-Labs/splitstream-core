# splitstream-core docs

This repo owns the protocol's core mechanics and the contract reference — the
settlement logic itself. Read in this order:

1. [Introduction](introduction.md) — what this repo is, its role in SplitStream, and the problem it solves.
2. [Protocol mechanics](protocol-mechanics.md) — the cycle lifecycle, a worked numeric example, the challenge window, and the three settlement strategies.
3. [Contract reference](contract-reference.md) — all 22 public functions, the full error enum, deployed Testnet addresses, and the storage layout.
4. [For maintainers](for-maintainers.md) — the admin operations: fixed splits, vesting schedules, disputes, and sweeps.
5. [Developer guide](developer-guide.md) — toolchain, build and test commands, and deployment steps.
6. [Contributing](contributing.md) — the cross-repo contract this repo's interface is part of, and how to land changes.
9. [ADR 0001: Pull payments](adr/0001-pull-payments.md)
10. [ADR 0002: Admin-only root replacement](adr/0002-admin-only-root-replacement.md)
11. [ADR 0003: Oracle/admin distribution split](adr/0003-oracle-admin-distribution-split.md)
12. [ADR 0004: Persistent sweep request](adr/0004-persistent-sweep-request.md)
