// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Generates `a2a-protocol-types`' public types and the committed `prost`/`tonic`
//! protobuf modules from `a2a.proto` (ADR 0016).
//!
//! ```text
//! a2a-codegen write    # regenerate domain types and prost/tonic lf_a2a_v1.rs modules
//! a2a-codegen --check  # fail when any checked-in generated file drifts
//! a2a-codegen dump     # the proto as the generator reads it
//! ```

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use sha2::{Digest, Sha256};

mod config;
mod emit;
mod oneof;
mod prost_gen;
mod proto;
mod shadow;
mod text;

/// The repository root: this crate is `tools/a2a-codegen`.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("tools/a2a-codegen sits two levels below the repository root")
        .to_path_buf()
}

fn proto_dir() -> PathBuf {
    repo_root().join("proto/a2a_v1")
}

fn proto_v03_dir() -> PathBuf {
    repo_root().join("proto/a2a_v03")
}

fn generated_dir() -> PathBuf {
    repo_root().join("crates/a2a-protocol-types/src/generated")
}

fn load() -> Result<proto::Schema, String> {
    let dir = proto_dir();
    proto::load(&dir.join("a2a.proto"), &[&dir])
}

fn load_config() -> Result<config::Config, String> {
    let config_path = repo_root().join("crates/a2a-protocol-types/codegen.toml");
    let text = std::fs::read_to_string(&config_path)
        .map_err(|e| format!("{}: {e}", config_path.display()))?;
    config::Config::parse(&text)
}

fn proto_sha256() -> Result<String, String> {
    file_sha256(&proto_dir().join("a2a.proto"))
}

fn proto_v03_sha256() -> Result<String, String> {
    file_sha256(&proto_v03_dir().join("a2a.proto"))
}

fn file_sha256(path: &Path) -> Result<String, String> {
    let proto = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Sha256::digest(&proto)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// What `write` produces for `crates/a2a-protocol-types/src/generated/`,
/// as (filename, contents).
fn generate_domain(sha: &str) -> Result<BTreeMap<String, String>, String> {
    let schema = load()?;
    let config = load_config()?;
    config.validate(&schema)?;
    emit::emit(&schema, &config, sha)
}

/// What `write` produces for the committed `prost`/`tonic` modules,
/// as (repo-relative path, contents).
fn generate_prost(sha: &str, v03_sha: &str) -> Result<BTreeMap<String, String>, String> {
    let dir = proto_dir();
    let v03_dir = proto_v03_dir();
    let mut files = prost_gen::emit(&dir.join("a2a.proto"), &[&dir], sha)?;
    let v03_files = prost_gen::emit_v03(&v03_dir.join("a2a.proto"), &[&v03_dir, &dir], v03_sha)?;
    files.extend(v03_files);
    Ok(files)
}

/// Binary protobuf `FileDescriptorSet` files emitted for gRPC reflection.
fn generate_descriptors() -> Result<BTreeMap<String, Vec<u8>>, String> {
    let dir = proto_dir();
    prost_gen::emit_descriptors(&dir.join("a2a.proto"), &[&dir])
}

/// The `.rs` files now in `src/generated/`.
fn on_disk() -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(generated_dir()) else {
        return Ok(files);
    };
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.extension().is_some_and(|x| x == "rs") {
            let name = path
                .file_name()
                .expect("a file")
                .to_string_lossy()
                .into_owned();
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            files.insert(name, text);
        }
    }
    Ok(files)
}

fn write() -> Result<(), String> {
    let sha = proto_sha256()?;
    let v03_sha = proto_v03_sha256()?;
    let wanted = generate_domain(&sha)?;
    let dir = generated_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for stale in on_disk()?.keys().filter(|k| !wanted.contains_key(*k)) {
        std::fs::remove_file(dir.join(stale)).map_err(|e| e.to_string())?;
    }
    for (name, text) in &wanted {
        std::fs::write(dir.join(name), text).map_err(|e| e.to_string())?;
    }

    let prost_files = generate_prost(&sha, &v03_sha)?;
    let descriptor_files = generate_descriptors()?;
    let root = repo_root();
    for (rel, text) in &prost_files {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    for (rel, bytes) in &descriptor_files {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    }

    println!(
        "a2a-codegen: wrote {} domain files to {}, {} prost/tonic files, and {} descriptor file(s)",
        wanted.len(),
        dir.display(),
        prost_files.len(),
        descriptor_files.len(),
    );
    Ok(())
}

fn check() -> Result<(), String> {
    let sha = proto_sha256()?;
    let v03_sha = proto_v03_sha256()?;
    let wanted = generate_domain(&sha)?;
    let have = on_disk()?;
    let mut problems = Vec::new();
    for (name, text) in &wanted {
        match have.get(name) {
            None => problems.push(format!(
                "crates/a2a-protocol-types/src/generated/{name} is missing"
            )),
            Some(found) if found != text => {
                let line = first_diff_line(found, text);
                problems.push(format!(
                    "crates/a2a-protocol-types/src/generated/{name} differs from what the proto generates, from line {line}"
                ));
            }
            Some(_) => {}
        }
    }
    for name in have.keys().filter(|k| !wanted.contains_key(*k)) {
        problems.push(format!(
            "crates/a2a-protocol-types/src/generated/{name} is not generated by anything"
        ));
    }

    let prost_files = generate_prost(&sha, &v03_sha)?;
    let descriptor_files = generate_descriptors()?;
    let root = repo_root();
    for (rel, text) in &prost_files {
        let path = root.join(rel);
        match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                problems.push(format!("{rel} is missing"));
            }
            Err(e) => {
                problems.push(format!("{rel} cannot be read: {e}"));
            }
            Ok(found) if &found != text => {
                let line = first_diff_line(&found, text);
                problems.push(format!(
                    "{rel} differs from what the proto generates, from line {line}"
                ));
            }
            Ok(_) => {}
        }
    }
    for (rel, bytes) in &descriptor_files {
        let path = root.join(rel);
        match std::fs::read(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                problems.push(format!("{rel} is missing"));
            }
            Err(e) => {
                problems.push(format!("{rel} cannot be read: {e}"));
            }
            Ok(found) if &found != bytes => {
                problems.push(format!(
                    "{rel} differs from what the proto generates ({} bytes vs {} expected)",
                    found.len(),
                    bytes.len()
                ));
            }
            Ok(_) => {}
        }
    }

    if !problems.is_empty() {
        return Err(format!(
            "generated files are out of date:\n  {}\n\
             run `cargo run --locked --manifest-path tools/a2a-codegen/Cargo.toml -- write` and commit the result",
            problems.join("\n  ")
        ));
    }
    let names = shadow::generated_names(&load_config()?);
    let shadows = shadow::find(&root, &names)?;
    if !shadows.is_empty() {
        return Err(format!(
            "a hand-written type shadows a generated one (ADR 0016):\n  {}\n\
             use the generated type, or name the hand-written one differently",
            shadows.join("\n  ")
        ));
    }
    println!(
        "a2a-codegen: {} domain + {} prost/tonic generated files match the proto; no hand-written type shadows the {} generated names",
        wanted.len(),
        prost_files.len(),
        names.len()
    );
    Ok(())
}

fn first_diff_line(found: &str, expected: &str) -> usize {
    found
        .lines()
        .zip(expected.lines())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| found.lines().count().min(expected.lines().count()))
        + 1
}

fn main() -> ExitCode {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let result = match mode.as_str() {
        "write" => write(),
        "--check" | "check" => check(),
        "dump" => load().map(|schema| dump(&schema)),
        _ => Err(format!(
            "usage: a2a-codegen write | --check | dump (got {mode:?})"
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("a2a-codegen: {why}");
            ExitCode::FAILURE
        }
    }
}

fn dump(schema: &proto::Schema) {
    for m in &schema.messages {
        println!("message {}", m.name);
        for f in &m.fields {
            println!(
                "  {:>2} {:<28} json={:<28} {:?}{}{}{}{}{}",
                f.number,
                f.name,
                f.json_name,
                f.ty,
                if f.repeated { " repeated" } else { "" },
                f.map_key
                    .as_ref()
                    .map(|k| format!(" map<{k:?}>"))
                    .unwrap_or_default(),
                if f.required { " REQUIRED" } else { "" },
                if f.optional { " optional" } else { "" },
                f.oneof
                    .as_ref()
                    .map(|o| format!(" oneof={o}"))
                    .unwrap_or_default(),
            );
        }
    }
    for e in &schema.enums {
        println!("enum {}", e.name);
        for v in &e.values {
            println!("  {:>2} {}", v.number, v.name);
        }
    }
}
