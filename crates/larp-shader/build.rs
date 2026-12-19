// Shared manifest framework adapted from ka1qux / Clancy.
#[allow(dead_code)]
mod translation_format;
use std::{env, fs, path::PathBuf};
use translation_format as format;

fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // Watching a nonexistent path makes Cargo rebuild on every invocation.
    // Watch its parent until the first table is generated.
    let tables = if root.join("translation").is_dir() { "translation" } else { "." };
    for input in format::INPUTS.into_iter().chain(["src", tables]) {
        println!("cargo:rerun-if-changed={input}");
    }
    let digest = format::sources_digest(&root).expect("translator sources");
    println!("cargo:rustc-env=LARP_SHADER_SOURCES_DIGEST={}", format::hex(&digest));
    let release = env::var("PROFILE").as_deref() == Ok("release")
        && env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-msvc")
        && env::var_os("CARGO_FEATURE_HOST").is_some()
        && env::var_os("CARGO_FEATURE_DIAGNOSTICS").is_none();
    println!("cargo:rustc-env=LARP_SHADER_RELEASE={}", u8::from(release));
    let (text, packed, ids) = format::read_directory(&root.join("translation")).unwrap_or_else(|err| {
        println!("cargo:warning=translation table unavailable ({err}), using source keys");
        Default::default()
    });
    fs::write(out.join("translation-manifest.txt"), text).unwrap();
    fs::write(out.join("translation-digests.bin"), packed).unwrap();
    fs::write(out.join("translation-ids.bin"), ids).unwrap();
}
