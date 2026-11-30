use base64::{engine::general_purpose::STANDARD, Engine as _};
use minisign_verify::{PublicKey, Signature};

pub(crate) fn verify_signed_update(
    data: &[u8],
    encoded_public_key: &str,
    encoded_signature: &str,
    expected_version: &str,
) -> Result<(), String> {
    let public_key_text = decode_base64_text(encoded_public_key, "updater public key")?;
    let public_key = PublicKey::decode(&public_key_text)
        .map_err(|error| format!("Could not decode the updater public key: {error}"))?;
    let signature_text = decode_base64_text(encoded_signature, "update signature")?;
    let signature = Signature::decode(&signature_text)
        .map_err(|error| format!("Could not decode the portable update signature: {error}"))?;

    public_key
        .verify(data, &signature, true)
        .map_err(|error| format!("The portable update signature is invalid: {error}"))?;

    let signed_version = signature
        .trusted_comment()
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"))
        .ok_or_else(|| "The portable update signature does not bind a version.".to_string())?;
    if signed_version.trim_start_matches('v') != expected_version.trim_start_matches('v') {
        return Err(format!(
            "The portable update signature is for version {signed_version}, not {expected_version}."
        ));
    }
    Ok(())
}

fn decode_base64_text(encoded: &str, label: &str) -> Result<String, String> {
    let bytes = STANDARD
        .decode(encoded.trim())
        .map_err(|error| format!("Could not decode {label}: {error}"))?;
    String::from_utf8(bytes).map_err(|error| format!("The {label} is not UTF-8: {error}"))
}
