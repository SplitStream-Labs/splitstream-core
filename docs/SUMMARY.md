# splitstream-core docs

This repo owns the protocol's core mechanics and the contract reference — the
settlement logic itself. Read in this order:

1. [Introduction](introduction.md) — what this repo is, its role in SplitStream, and the problem it solves.
2. [Protocol mechanics](protocol-mechanics.md) — the cycle lifecycle, a worked numeric example, the challenge window, and the three settlement strategies.
3. [Contract reference](contract-reference.md) — all 28 public functions, the full error enum, deployed Testnet addresses, and the storage layout.
4. [For maintainers](for-maintainers.md) — the admin operations: fixed splits, vesting schedules, disputes, and sweeps.
5. [Developer guide](developer-guide.md) — toolchain, build and test commands, and deployment steps.
6. [Contributing](contributing.md) — the cross-repo contract this repo's interface is part of, and how to land changes.
7. [Upgrades](upgrades.md) — template for contract upgrades and storage migrations.
8. [Repository security scanning](security-scanning.md) — malware scanner rules, usage and allowlist policy.
