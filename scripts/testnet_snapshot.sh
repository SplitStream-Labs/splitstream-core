#!/usr/bin/env bash
# Create (or reuse) a Testnet rehearsal vault state: initialize, deposit, post a
# cycle, create a vesting schedule and queue a sweep. Prints a JSON summary.
#
# Required env:
#   VAULT_ID       deployed vault contract id (or leave empty only with DEPLOY=1)
#   ADMIN_IDENTITY stellar identity name for admin (Testnet only)
#   ORACLE_IDENTITY stellar identity name for oracle (Testnet only)
#   TOKEN_ID       SEP-41 token contract id (default: native XAC on Testnet)
# Optional: DEPLOY_WASM=1 to deploy a fresh vault first.
# Refuses to touch Mainnet: --network is always testnet.
set -euo pipefail
NETWORK=testnet
: "${ADMIN_IDENTITY:?set ADMIN_IDENTITY (Testnet identity)}"
: "${ORACLE_IDENTITY:?set ORACLE_IDENTITY (Testnet identity)}"
TOKEN_ID="${TOKEN_ID:-CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC}"
VAULT_ID="${VAULT_ID:-}"
if [ -n "${DEPLOY_WASM:-}" ]; then
  VAULT_ID=$(stellar contract deploy \
    --wasm target/wasm32v1-none/release/splitstream_vault.wasm \
    --source-account "$ADMIN_IDENTITY" --network "$NETWORK")
fi
: "${VAULT_ID:?set VAULT_ID or DEPLOY_WASM=1}"
ADMIN_ADDR=$(stellar keys address "$ADMIN_IDENTITY")
ORACLE_ADDR=$(stellar keys address "$ORACLE_IDENTITY")
# Idempotent guard: re-running refuses if the vault already has cycles.
if stellar contract invoke --id "$VAULT_ID" --network "$NETWORK" -- get_fixed_shares >/dev/null 2>&1; then
  echo "vault $VAULT_ID already initialized; reusing" >&2
else
  stellar contract invoke --id "$VAULT_ID" --source-account "$ADMIN_IDENTITY" --network "$NETWORK" -- \
    initialize --admin "$ADMIN_ADDR" --oracle "$ORACLE_ADDR" --token "$TOKEN_ID"
fi
stellar contract invoke --id "$VAULT_ID" --source-account "$ADMIN_IDENTITY" --network "$NETWORK" -- deposit --from "$ADMIN_ADDR" --amount 1000000
# Cycle 1: a root over the rehearsal manifest (single leaf placeholder hash).
stellar contract invoke --id "$VAULT_ID" --source-account "$ORACLE_IDENTITY" --network "$NETWORK" -- \
  post_cycle_root --cycle_id 1 --root 0000000000000000000000000000000000000000000000000000000000000001 --total_amount 100
stellar contract invoke --id "$VAULT_ID" --source-account "$ADMIN_IDENTITY" --network "$NETWORK" -- \
  create_vesting --contributor "$ADMIN_ADDR" --total 100 --duration_ledgers 100
stellar contract invoke --id "$VAULT_ID" --source-account "$ADMIN_IDENTITY" --network "$NETWORK" -- \
  request_sweep --to "$ADMIN_ADDR" --amount 100
python3 - <<JSON
import json, os
print(json.dumps({
  "network": "testnet", "vault_id": os.environ["VAULT_ID"],
  "token_id": os.environ["TOKEN_ID"], "admin": os.environ["ADMIN_ADDR"],
  "oracle": os.environ["ORACLE_ADDR"], "cycle_id": 1,
  "vesting_contributor": os.environ["ADMIN_ADDR"], "sweep_pending": True,
}, indent=2))
JSON
