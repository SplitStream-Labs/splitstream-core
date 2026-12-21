//! Merkle leaf hashing and proof verification for cycle payout manifests.
//!
//! The leaf format is FROZEN — it must match splitstream-actions' manifest
//! generation byte-for-byte, or on-chain verification will reject every claim.

use soroban_sdk::{xdr::ToXdr, Address, Bytes, BytesN, Env, Vec};

/// Maximum Merkle proof length accepted by verification, in siblings. A proof
/// of 32 siblings covers a tree of up to `2^32` (~4 billion) leaves. Exported
/// so SDK clients can mirror the cap before submitting a proof.
pub const MAX_PROOF_LEN: u32 = 32;

/// Hash of a `(contributor, amount)` manifest entry.
///
/// Concatenates the XDR encoding of `(contributor, amount)` and SHA-256s it.
/// splitstream-actions MUST build its manifest leaves the identical way (see
/// that repo's system prompt, "Manifest & Merkle Generation" section).
pub fn leaf_hash(env: &Env, contributor: &Address, amount: i128) -> BytesN<32> {
    let mut bytes = Bytes::new(env);
    bytes.append(&contributor.to_xdr(env));
    bytes.append(&amount.to_xdr(env));
    env.crypto().sha256(&bytes).to_bytes()
}

/// Verify a Merkle proof for `leaf` against `root`.
///
/// Uses the sorted-pair convention: at every level the two 32-byte hashes are
/// concatenated in ascending byte order before hashing, so it does not matter
/// which side of a pair the proven leaf sits on (proof generation order is
/// irrelevant). The proof is the sequence of siblings from the leaf's level up
/// to the root.
pub fn verify_proof(
    env: &Env,
    leaf: &BytesN<32>,
    proof: &Vec<BytesN<32>>,
    root: &BytesN<32>,
) -> bool {
    // Cheap length cap before the hashing loop: an unbounded proof vector can
    // exhaust the invocation budget without ever matching a root.
    if proof.len() > MAX_PROOF_LEN {
        return false;
    }
    let mut hash = leaf.clone();
    for sibling in proof.iter() {
        hash = hash_pair(env, &hash, &sibling);
    }
    hash == *root
}

/// Hash of a sorted pair: concatenate the two hashes in ascending byte order
/// and SHA-256 the result. `pub(crate)` so tests can build trees with the
/// exact same convention as the verifier.
pub(crate) fn hash_pair(env: &Env, a: &BytesN<32>, b: &BytesN<32>) -> BytesN<32> {
    let (first, second) = if a <= b { (a, b) } else { (b, a) };
    let mut bytes = Bytes::new(env);
    bytes.append(&Bytes::from(first));
    bytes.append(&Bytes::from(second));
    env.crypto().sha256(&bytes).to_bytes()
}
