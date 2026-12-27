//! A case binds a request recording to its reviewed contract. Candidates stay external.
use slime_replay::{request_proof::ProofContract, request_run::RequestArchive};
use std::{fs, io::Write};

const MAGIC: &[u8; 8] = b"SLMCASE1";
const HEADER: usize = 8 + 4 + 32;

fn validate(run: &[u8], contract: &str) -> Result<(), String> {
    let archive = RequestArchive::decode(run)?;
    let policy = ProofContract::parse_toml(contract)?;
    if !policy.readonly_digests.is_empty() {
        return Err("portable cases cannot depend on external read-only files".into());
    }
    if policy.schema_id.as_deref() != Some(&archive.header.schema_id)
        || policy.schema_version != Some(archive.header.schema_version)
    {
        return Err("case requires matching explicit schema ID and version".into());
    }
    Ok(())
}

pub fn keep(input: &str, expect: &str, output: &str) -> Result<i32, String> {
    let run = fs::read(input).map_err(|e| e.to_string())?;
    let contract = fs::read_to_string(expect).map_err(|e| e.to_string())?;
    validate(&run, &contract)?;
    let length = u32::try_from(contract.len())
        .map_err(|_| "contract too large")?
        .to_le_bytes();
    let mut hash = blake3::Hasher::new();
    hash.update(&length)
        .update(contract.as_bytes())
        .update(&run);
    let mut file = fs::File::create_new(output).map_err(|e| format!("{output}: {e}"))?;
    for part in [
        MAGIC.as_slice(),
        &length,
        hash.finalize().as_bytes(),
        contract.as_bytes(),
        &run,
    ] {
        file.write_all(part).map_err(|e| e.to_string())?;
    }
    file.sync_all().map_err(|e| e.to_string())?;
    println!("Retained {output} (includes recorded inputs, review before sharing)");
    Ok(0)
}

pub fn decode(input: &[u8]) -> Result<(&[u8], &str), String> {
    if input.len() < HEADER || !input.starts_with(MAGIC) {
        return Err("unsupported or incomplete .slimecase".into());
    }
    let mut hash = blake3::Hasher::new();
    hash.update(&input[8..12]).update(&input[HEADER..]);
    if hash.finalize().as_bytes() != &input[12..HEADER] {
        return Err("case integrity check failed".into());
    }
    let size = u32::from_le_bytes(input[8..12].try_into().map_err(|_| "invalid case length")?);
    let (text, run) = input[HEADER..]
        .split_at_checked(size as usize)
        .ok_or("truncated case")?;
    let contract = std::str::from_utf8(text).map_err(|e| e.to_string())?;
    validate(run, contract)?;
    Ok((run, contract))
}
