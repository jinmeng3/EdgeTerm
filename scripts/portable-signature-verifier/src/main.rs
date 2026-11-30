#[path = "../../../src-tauri/src/portable_signature.rs"]
mod portable_signature;

use std::{env, error::Error, fs, process};

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() != 4 {
        return Err("usage: portable-signature-verifier <public-key> <artifact> <signature> <version>".into());
    }
    let artifact = fs::read(&args[1])?;
    let signature = fs::read_to_string(&args[2])?;
    portable_signature::verify_signed_update(&artifact, &args[0], &signature, &args[3])?;
    println!("Verified signed portable update for {}.", args[3]);
    Ok(())
}
