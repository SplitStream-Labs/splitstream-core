#![no_main]
use libfuzzer_sys::fuzz_target;
use soroban_sdk::{BytesN, Env, Vec};

fuzz_target!(|data: &[u8]| {
    if data.len() < 32 { return; }
    let env = Env::default();
    let mut leaf_bytes = [0u8; 32];
    leaf_bytes.copy_from_slice(&data[..32]);
    let leaf = BytesN::from_array(&env, &leaf_bytes);
    let mut root_bytes = [0u8; 32];
    let end = 32 + 32.min(data.len() - 32);
    root_bytes[..end - 32].copy_from_slice(&data[32..end]);
    let root = BytesN::from_array(&env, &root_bytes);
    let mut proof: Vec<BytesN<32>> = Vec::new(&env);
    for chunk in data[end..].chunks(32).take(16) {
        if chunk.len() == 32 {
            let mut b = [0u8; 32];
            b.copy_from_slice(chunk);
            proof.push_back(BytesN::from_array(&env, &b));
        }
    }
    let _ = splitstream_vault::merkle::verify_proof(&env, &leaf, &proof, &root);
});
