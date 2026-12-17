#![no_main]
use libfuzzer_sys::fuzz_target;
use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::{Address, BytesN, Env, Vec};
use splitstream_vault::{SplitStreamVault, SplitStreamVaultClient};

fuzz_target!(|data: &[u8]| {
    if data.len() < 8 { return; }
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let oracle = Address::generate(&env);
    let token = env.register_stellar_asset_contract_v2(admin.clone()).address();
    let id = env.register(SplitStreamVault, ());
    let client = SplitStreamVaultClient::new(&env, &id);
    client.initialize(&admin, &oracle, &token);
    let mut rb = [0u8; 32];
    rb[..8].copy_from_slice(&data[..8]);
    let root = BytesN::from_array(&env, &rb);
    client.post_cycle_root(&1, &root, &100);
    env.ledger().set_timestamp(86_400);
    let contributor = Address::generate(&env);
    let amount = i128::from(data[0]);
    let proof: Vec<BytesN<32>> = Vec::new(&env);
    let _ = client.try_credit_claim(&contributor, &1, &amount, &proof);
});
