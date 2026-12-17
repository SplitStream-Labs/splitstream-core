# Repository malware scanning

`scripts/malware_scan.py` is a dependency-free scanner run by
`.github/workflows/malware-scan.yml` on push, pull request, and weekly schedule.
It looks for malicious content in the checkout, not for known CVEs.

## Rule classes

1. `binary` — committed binaries/executables outside build dirs.
2. `unicode` — bidirectional and zero-width control characters (trojan source).
3. `payload` — long base64/hex blobs that can hide a payload.
4. `shell-pipe` — downloads piped directly into a shell.
5. `eval` — eval/exec on decoded or downloaded data.
6. `hook` — install hooks or build.rs code that reaches the network or spawns a shell.
7. `import-hijack` — `sitecustomize.py`, `usercustomize.py`, `.pth` files.
8. `workflow` — untrusted event data in run blocks (error) and actions not pinned to a full commit SHA (warning).
9. `crypto-miner` — known miner pool or executable names.

## Local usage

```bash
python3 scripts/malware_scan.py                 # full scan, exit 1 on errors
python3 scripts/malware_scan.py --strict        # warnings fail too
python3 scripts/malware_scan.py --json report.json
python3 scripts/malware_scan.py --changed origin/main  # PR-only scan
```

Exit codes: `0` clean, `1` findings at or above the failure severity, `2` usage
error. The pull-request workflow uses `--changed` against the base branch; the
weekly scheduled run always performs a full scan. The JSON report is uploaded as
the `malware-report` artifact.

## Allowlist

Add an exception to `.malware-scan-allowlist` as `path:rule` with a reason
comment, for example:

```
tests/fixtures/fake-key.txt:payload  # reviewed: test fixture for redaction test
```

Entries need a reason in the PR. Do not allowlist directories.

## Limits

This is not an advisory audit (`cargo audit`/`cargo deny` cover known RustSec
issues) and not a secret scanner (gitleaks covers leaked credentials). It is a
fast guard against supply-chain tampering.
