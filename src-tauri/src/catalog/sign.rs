//! ed25519 verification for remotely fetched catalogs.

use base64::{engine::general_purpose::STANDARD, Engine};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};

/// Public key used to verify `cli-catalog.json.sig`.
/// Override at build time with `SEMA_CATALOG_PUBLIC_KEY` (base64, 32 bytes).
pub const CATALOG_PUBLIC_KEY_B64: &str = match option_env!("SEMA_CATALOG_PUBLIC_KEY") {
    Some(key) => key,
    None => "UZXV9CL0A6mWlu3azGR8wZr6A5THEhiFwwF+T2B8y0U=",
};

pub fn verify(bytes: &[u8], signature_b64: &str) -> Result<(), String> {
    let key_bytes = STANDARD
        .decode(CATALOG_PUBLIC_KEY_B64.trim())
        .map_err(|e| format!("invalid catalog public key: {e}"))?;
    let key_bytes: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| "catalog public key must be 32 bytes".to_string())?;
    let key = VerifyingKey::from_bytes(&key_bytes)
        .map_err(|e| format!("invalid catalog public key: {e}"))?;

    let sig_bytes = STANDARD
        .decode(signature_b64.trim())
        .map_err(|e| format!("invalid catalog signature encoding: {e}"))?;
    let signature =
        Signature::from_slice(&sig_bytes).map_err(|e| format!("invalid catalog signature: {e}"))?;

    key.verify(bytes, &signature)
        .map_err(|_| "catalog signature verification failed".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_signature() {
        assert!(verify(b"{}", "AAAA").is_err());
    }
}
