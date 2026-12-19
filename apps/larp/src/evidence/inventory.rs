//! Only the closed package and reference schemas in proof.py are accepted.
//! Parse records directly, without a general recursive JSON value parser.
use super::windows::sha256;
use anyhow::{Context, Result, bail, ensure};
use std::{collections::BTreeSet, fs, os::windows::fs::MetadataExt, path::Path};

struct Json<'a>(&'a str);
impl Json<'_> {
    fn eat(&mut self, token: char) -> bool {
        self.0 = self.0.trim_start_matches([' ', '\t', '\n', '\r']);
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn hex(&mut self) -> Result<u16> {
        let text = self.0.get(..4).context("short Unicode escape")?;
        ensure!(
            text.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid Unicode escape"
        );
        self.0 = &self.0[4..];
        Ok(u16::from_str_radix(text, 16)?)
    }

    fn string(&mut self) -> Result<String> {
        ensure!(self.eat('"'), "expected JSON string");
        let mut out = String::new();
        loop {
            let n = self
                .0
                .find(|c: char| c == '"' || c == '\\' || c < ' ')
                .context("unterminated JSON string")?;
            out.push_str(&self.0[..n]);
            let delimiter = self.0.as_bytes()[n];
            self.0 = &self.0[n + 1..];
            if delimiter == b'"' {
                return Ok(out);
            }
            ensure!(delimiter == b'\\', "unescaped control character");
            let escape = self.0.chars().next().context("unterminated escape")?;
            self.0 = &self.0[escape.len_utf8()..];
            out.push(match escape {
                '"' | '\\' | '/' => escape,
                'b' => '\x08',
                'f' => '\x0c',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'u' => {
                    let first = self.hex()?;
                    let mut point = u32::from(first);
                    if (0xd800..=0xdbff).contains(&first) {
                        self.0 = self
                            .0
                            .strip_prefix("\\u")
                            .context("missing low surrogate")?;
                        let low = self.hex()?;
                        ensure!((0xdc00..=0xdfff).contains(&low), "bad low surrogate");
                        point = 0x10000 + ((point - 0xd800) << 10) + u32::from(low - 0xdc00);
                    }
                    char::from_u32(point).context("invalid code point")?
                }
                _ => bail!("invalid escape"),
            });
        }
    }

    fn object(
        &mut self,
        count: usize,
        mut field: impl FnMut(&str, &mut Self) -> Result<()>,
    ) -> Result<()> {
        ensure!(self.eat('{'), "expected inventory object");
        let mut seen = BTreeSet::new();
        for i in 0..count {
            ensure!(i == 0 || self.eat(','), "missing inventory field");
            let key = self.string()?;
            ensure!(
                self.eat(':') && seen.insert(key.clone()),
                "duplicate or malformed inventory field"
            );
            field(&key, self)?;
        }
        ensure!(self.eat('}'), "unexpected inventory field");
        Ok(())
    }

    fn file(&mut self) -> Result<File> {
        let mut file = File::default();
        self.object(4, |k, j| {
            match k {
                "path" => file.path = j.string()?,
                "role" => file.role = j.string()?,
                "sha256" => file.hash = j.string()?,
                "bytes" => {
                    let s = j.0.trim_start_matches([' ', '\t', '\n', '\r']);
                    let n = s.bytes().take_while(u8::is_ascii_digit).count();
                    ensure!(n == 1 || !s.starts_with('0'), "invalid byte count");
                    file.bytes = s[..n].parse()?;
                    j.0 = &s[n..];
                }
                _ => bail!("unknown reference field"),
            }
            Ok(())
        })?;
        Ok(file)
    }
}

#[derive(Default)]
struct File {
    path: String,
    role: String,
    bytes: u64,
    hash: String,
}

fn plain(path: &Path) -> Result<fs::Metadata> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.file_attributes() & 0x400 == 0,
        "inventory reparse point"
    );
    Ok(meta)
}

fn safe(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    !part.is_empty()
        && !part.ends_with([' ', '.'])
        && !part.contains(|c: char| c < ' ' || "\\:*?\"<>|".contains(c))
        && !matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        && !((stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.len() == 4
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}

pub(super) fn verify(root: &Path, text: &str) -> Result<String> {
    let mut j = Json(text.strip_prefix('\u{feff}').unwrap_or(text));
    let (mut payload, mut sidecars, mut files) = (String::new(), String::new(), Vec::new());
    j.object(6, |k, j| {
        match k {
            "revision" => {
                let rev = j.string()?;
                ensure!(
                    rev.len() == 40 && rev.bytes().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f')),
                    "invalid revision"
                );
            }
            "buildId" | "version" => ensure!(!j.string()?.trim().is_empty(), "empty package field"),
            "files" => {
                ensure!(j.eat('['), "expected package files");
                loop {
                    files.push(j.file()?);
                    if j.eat(']') {
                        break;
                    }
                    ensure!(j.eat(','), "bad package list");
                }
            }
            "payloadSha256" => payload = j.string()?,
            "sidecarsSha256" => sidecars = j.string()?,
            _ => bail!("unknown package field"),
        }
        Ok(())
    })?;
    ensure!(
        j.0.trim_matches([' ', '\t', '\n', '\r']).is_empty(),
        "trailing inventory data"
    );
    ensure!(plain(root)?.is_dir(), "missing package root");
    let (mut names, mut sides) = (BTreeSet::new(), BTreeSet::new());
    let (mut full, mut side) = (String::new(), String::new());
    let mut previous = "";
    for file in &files {
        let name = file.path.as_str();
        ensure!(
            name > previous && names.insert(name.to_lowercase()),
            "unsorted or duplicate package file"
        );
        previous = name;
        let role = match name {
            "vodka.exe" | "vodka-launcher.exe" => "executable",
            _ if name.starts_with("shader-replace/") => "sidecar",
            _ => "file",
        };
        ensure!(
            file.role == role && (role == "file" || file.bytes > 0),
            "wrong package role or size"
        );
        ensure!(name.split('/').all(safe), "unsafe package path");
        let mut path = root.to_owned();
        for part in name.split('/') {
            path.push(part);
            plain(&path)?;
        }
        let handle = fs::File::open(path)?;
        let meta = handle.metadata()?;
        ensure!(
            meta.is_file() && meta.len() == file.bytes,
            "package size mismatch for {name}"
        );
        let actual = sha256(handle)?;
        ensure!(actual == file.hash, "package hash mismatch for {name}");
        let line = format!("{actual}  {name}\n");
        full.push_str(&line);
        if role == "sidecar" {
            sides.insert(name);
            side.push_str(&line);
        }
    }
    for required in ["vodka.exe", "vodka-launcher.exe"] {
        ensure!(
            files.iter().any(|f| f.path == required),
            "missing executable"
        );
    }
    ensure!(!sides.is_empty(), "no packaged replacements");
    // Walk only the replacement subtree. Local logs, saves and caches are not package inputs.
    for entry in walkdir::WalkDir::new(root.join("shader-replace")).follow_root_links(false) {
        let entry = entry?;
        let meta = plain(entry.path())?;
        if meta.is_dir() {
            continue;
        }
        let name = entry
            .path()
            .strip_prefix(root)?
            .to_str()
            .context("invalid replacement path")?
            .replace('\\', "/");
        ensure!(
            meta.is_file() && sides.remove(name.as_str()),
            "unexpected replacement {name}"
        );
    }
    let actual = sha256(full.as_bytes())?;
    ensure!(
        sides.is_empty() && actual == payload && sha256(side.as_bytes())? == sidecars,
        "inventory digest mismatch"
    );
    Ok(actual)
}

pub(super) fn installed() -> Result<String> {
    let exe = std::env::current_exe()?;
    ensure!(
        exe.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("vodka.exe")),
        "unexpected executable name"
    );
    let root = exe.parent().context("missing executable folder")?;
    if let Some(dir) = std::env::var_os("LARP_SHADER_REPLACE") {
        ensure!(
            fs::canonicalize(dir)? == root.join("shader-replace").canonicalize()?,
            "external replacement folder"
        );
    }
    let path = std::env::var_os("LARP_EVIDENCE_INVENTORY").context("missing package inventory")?;
    verify(root, &fs::read_to_string(path)?)
}
