use std::fs;
use std::path::Path;
use std::process::Command;

#[path = "../build_support/shader_output.rs"]
mod shader_output;

#[test]
fn staging_refreshes_its_own_files_but_preserves_custom_packs() {
    let root = std::env::temp_dir().join(format!("vodka-shaders-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let dir = root.join("shader-replace");
    let name = "0000000000000000.compute.dxil";
    let built = [root.join(name)];
    fs::write(&built[0], b"first").unwrap();
    assert!(shader_output::stage(&dir, &built).unwrap());
    assert_eq!(fs::read(dir.join(name)).unwrap(), b"first");
    fs::write(&built[0], b"second").unwrap();
    assert!(shader_output::stage(&dir, &built).unwrap());
    assert_eq!(fs::read(dir.join(name)).unwrap(), b"second");

    let custom = root.join("custom");
    fs::create_dir(&custom).unwrap();
    fs::write(custom.join(name), b"custom").unwrap();
    assert!(!shader_output::stage(&custom, &built).unwrap());
    assert_eq!(fs::read(custom.join(name)).unwrap(), b"custom");
    assert_eq!(fs::read_dir(custom).unwrap().count(), 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cargo_binary_finds_compiled_replacements_without_an_override() {
    let exe = Path::new(env!("CARGO_BIN_EXE_vodka"));
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let result = Command::new(exe)
        .env_remove("LARP_SHADER_REPLACE")
        .arg("translate")
        .arg(root.join("tests"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let repo = root.ancestors().nth(2).unwrap();
    let compiled = repo.join("target/shader-replace");
    let bin = exe.parent().unwrap();
    let staged = bin.join("shader-replace");
    if !staged.join(".vodka-build").is_dir() {
        return;
    }
    for entry in fs::read_dir(repo.join("shaders/replace")).unwrap() {
        let path = entry.unwrap().path();
        let name = match path.extension().and_then(|ext| ext.to_str()) {
            Some("hlsl") => path.with_extension("dxil"),
            Some("views" | "interface") => path,
            _ => continue,
        };
        let file = name.file_name().unwrap();
        let actual = fs::read(staged.join(file)).unwrap();
        let expected = fs::read(compiled.join(file)).unwrap();
        assert!(!actual.is_empty() && actual == expected, "{file:?}");
    }
}
