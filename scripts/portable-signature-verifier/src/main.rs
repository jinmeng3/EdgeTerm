#[path = "../../../src-tauri/src/portable_signature.rs"]
mod portable_signature;

use base64::Engine as _;
use std::{env, error::Error, fs, process};

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "sign") {
        if args.len() != 4 {
            return Err("usage: portable-signature-verifier sign <artifact> <signature> <version>".into());
        }
        return sign(&args[1], &args[2], &args[3]);
    }
    if args.len() != 4 {
        return Err("usage: portable-signature-verifier <public-key> <artifact> <signature> <version>".into());
    }
    let artifact = fs::read(&args[1])?;
    let signature = fs::read_to_string(&args[2])?;
    portable_signature::verify_signed_update(&artifact, &args[0], &signature, &args[3])?;
    println!("Verified signed portable update for {}.", args[3]);
    Ok(())
}

fn sign(artifact: &str, signature_path: &str, version: &str) -> Result<(), Box<dyn Error>> {
    let encoded_key = env::var("TAURI_SIGNING_PRIVATE_KEY")?;
    let secret_key_text = base64::engine::general_purpose::STANDARD.decode(encoded_key.trim())?;
    let secret_key_text = std::str::from_utf8(&secret_key_text)?;
    let secret_key = minisign::SecretKeyBox::from_string(secret_key_text)?
        .into_secret_key(Some(env::var("TAURI_SIGNING_PRIVATE_KEY_PASSWORD")?))?;
    let trusted_comment = format!("version:{version}");
    let signature = minisign::sign(
        None,
        &secret_key,
        fs::File::open(artifact)?,
        Some(&trusted_comment),
        None,
    )?;
    fs::write(signature_path, signature.into_string())?;
    Ok(())
}
