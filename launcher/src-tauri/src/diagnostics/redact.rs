//! Scrub complete lines before applying the report byte budget. Paths may be
//! native, escaped debug strings, file URIs or Windows extended-length names.
use crate::config::Paths;
use regex::{Regex, RegexBuilder};
use std::{path::Path, sync::LazyLock};

static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/+").unwrap());
static EXTENDED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)/{2,}\?/+(?:unc/+)?").unwrap());
static OTHER_PATH: LazyLock<Regex> = LazyLock::new(|| {
    // Err on the side of dropping the rest of an unquoted path with spaces.
    Regex::new(r#"(?i)(?:[a-z]:/+|//+|(?:^|[\s=:(\["'])/(?:[^/])|(?:^|[\s=:(\["'])~/)[^"<>\r\n]*"#)
        .unwrap()
});
// Also catch relative profile paths, and profiles below a configured drive root.
static PROFILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:users|home|documents and settings)/+[^/<>"\r\n]+"#).unwrap()
});
static PRIVATE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:wineprefix|wine|protonpath|pressure_vessel_filesystems_rw|xdg_[a-z_]+|larp_linux_data|larp_linux_cache|steam_compat_install_path|authorization|cookie|password|passwd|(?:access[_-]?)?token|secret|api[_-]?key|username|hostname|computername|machine[_-]?name|user|userprofile)\s*[:=]|(?:^|\s)host\s*[:=]|\bbearer\s+").unwrap()
});
static ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[\w.+%-]+@[\w.-]+|\b(?:\d{1,3}\.){3}\d{1,3}\b").unwrap());

fn normalize(text: &str) -> String {
    let text = text.replace('\\', "/");
    EXTENDED
        .replace_all(&text, |caps: &regex::Captures<'_>| {
            if caps[0].to_ascii_lowercase().contains("unc") {
                "//"
            } else {
                ""
            }
        })
        .into_owned()
}

pub(super) struct Redactor {
    roots: Vec<(Regex, &'static str)>,
    names: Vec<Regex>,
}

impl Redactor {
    pub(super) fn new(paths: &Paths, base: &Path) -> Self {
        let mut roots = vec![
            (paths.cache_dir.clone(), "<CACHE>"),
            (paths.data_dir.clone(), "<DATA>"),
            (paths.game_dir.clone(), "<GAME>"),
            (paths.shader_replace.clone(), "<SHADERS>"),
            (paths.mods_dir.clone(), "<MODS>"),
            (base.to_owned(), "<LAUNCHER>"),
        ];
        if let Some(parent) = paths.larp_exe.parent() {
            roots.push((parent.to_owned(), "<RUNTIME>"));
        }
        let mut names: Vec<_> = ["USERNAME", "USER", "COMPUTERNAME", "HOSTNAME", "USERDOMAIN"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok())
            .collect();
        #[cfg(target_os = "linux")]
        if let Ok(host) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
            names.push(host.trim().to_owned());
        }
        for key in ["HOME", "USERPROFILE"] {
            if let Some(home) = std::env::var_os(key) {
                let home = Path::new(&home);
                if let Some(name) = home.file_name() {
                    names.push(name.to_string_lossy().into_owned());
                }
                roots.push((home.to_owned(), "<HOME>"));
            }
        }
        Self::from_parts(
            roots
                .iter()
                .map(|(path, token)| (path.to_string_lossy().into_owned(), *token)),
            names,
        )
    }

    fn from_parts(
        roots: impl IntoIterator<Item = (String, &'static str)>,
        names: Vec<String>,
    ) -> Self {
        let mut paths: Vec<_> = roots
            .into_iter()
            .filter(|(path, _)| !path.is_empty())
            .collect();
        paths.sort_by_key(|(path, _)| std::cmp::Reverse(path.len()));
        let roots = paths
            .into_iter()
            .filter_map(|(path, token)| {
                let path = normalize(&path);
                let path = path.trim_end_matches('/');
                if path.is_empty() || path.len() > 4096 {
                    return None;
                }
                let unc = path.starts_with("//");
                let path = SEPARATORS.replace_all(path, "/");
                let pattern = regex::escape(&path).replace('/', "/+");
                let prefix = if unc { "/" } else { "" };
                RegexBuilder::new(&format!(r#"{prefix}{pattern}(/+|[\s"'\\,;)\]]|$)"#))
                    .case_insensitive(true)
                    .build()
                    .ok()
                    .map(|re| (re, token))
            })
            .collect();
        let names = names
            .into_iter()
            .filter(|s| !s.is_empty() && s.len() <= 1024)
            .filter_map(|name| {
                let mut pattern = regex::escape(&name);
                if name.chars().count() <= 2 {
                    pattern = format!(r"\b{pattern}\b");
                }
                RegexBuilder::new(&pattern)
                    .case_insensitive(true)
                    .build()
                    .ok()
            })
            .collect();
        Self { roots, names }
    }

    pub(super) fn line(&self, text: &str) -> String {
        if PRIVATE_LINE.is_match(text) {
            return "<PRIVATE>".to_owned();
        }
        let mut line = normalize(text);
        for (root, token) in &self.roots {
            line = root
                .replace_all(&line, |caps: &regex::Captures<'_>| {
                    format!(
                        "{token}{}",
                        if caps[1].starts_with('/') {
                            "/"
                        } else {
                            &caps[1]
                        }
                    )
                })
                .into_owned();
        }
        line = OTHER_PATH.replace_all(&line, "<PATH>").into_owned();
        line = PROFILE.replace_all(&line, "<HOME>").into_owned();
        line = ADDRESS.replace_all(&line, "<ADDRESS>").into_owned();
        for name in &self.names {
            line = name.replace_all(&line, "<PRIVATE>").into_owned();
        }
        line.retain(|c| !c.is_control());
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrubber() -> Redactor {
        Redactor::from_parts(
            [
                (r"C:\Users\Zoë 李".into(), "<HOME>"),
                (r"C:\Users\Zoë 李\My Game\".into(), "<GAME>"),
                (r"\\Office Server\shared files\data".into(), "<DATA>"),
                (r"C:\Users\Zoë 李\My Game\cache".into(), "<CACHE>"),
                ("/home/Лена/игры".into(), "<GAME>"),
                ("".into(), "<IGNORED>"),
            ],
            vec!["Zoë 李".into(), "DEV-PC".into(), "Лена".into()],
        )
    }

    #[test]
    fn longest_match_mixed_case_verbatim_unc_and_unicode() {
        let s = scrubber();
        for (input, expected) in [
            (r"C:\Users\Zoë 李\My Game\foo.bin", "<GAME>/foo.bin"),
            (r"\\?\C:\Users\Zoë 李\My Game\cache\test", "<CACHE>/test"),
            ("c:/users/ZOË 李/my game/cache/test", "<CACHE>/test"),
            (r"C:\\Users\\Zoë 李\\My Game\\cache\\file", "<CACHE>/file"),
            (r"\\?\UNC\Office Server\shared files\data\log", "<DATA>/log"),
            ("//Office Server/shared files/data/save", "<DATA>/save"),
            (r"\\Office Server\shared files\data\save", "<DATA>/save"),
            ("/home/ЛЕНА/игры/test", "<GAME>/test"),
            (r"C:\Users\Zoë 李\Documents", "<HOME>/Documents"),
        ] {
            assert_eq!(s.line(input), expected, "{input}");
        }
    }

    #[test]
    fn remove_unknown_roots_names_network_addresses_and_secrets() {
        let s = scrubber();
        for input in [
            r"reading \\other-pc\secret\A Private Name\save",
            r"dir=\\?\UNC\other-pc\secret\A Private Name\save",
            r"file=C:\Users\A Private Name\file",
            r"relative=Users\A Private Name\AppData\Local",
            r"dir=C:\Users\Zoë 李\My Game\Users\A Private Name\Documents",
            r"/home/A Private Name/documents",
            r"file:///C:/Users/A%20Private%20Name/settings.ini",
            "user=secret",
            "Authorization: Bearer secret",
            "access_token=secret",
            "USERPROFILE=secret",
            "WINEPREFIX=secret",
            "PROTONPATH=secret",
            "WINE=secret",
            "PRESSURE_VESSEL_FILESYSTEMS_RW=/mnt/secret:/run/media/private name",
            "XDG_CONFIG_HOME=secret",
            "LARP_LINUX_DATA=secret",
            r"guest=Z:\run\media\A Private Name\prefix",
            "secret@example.com 192.168.0.1",
            "DEV-pc\\Zoë 李",
            "Лена@dev-pc",
        ] {
            let output = s.line(input).to_lowercase();
            for needle in [
                "secret",
                "192.168",
                "dev-pc",
                "private name",
                "private%20name",
                "other-pc",
                "zoë",
                "лена",
            ] {
                assert!(!output.contains(needle), "{input} => {output}");
            }
        }
        assert_eq!(
            s.line("WARN 0xC0000005 amdxc64.dll+0x1234"),
            "WARN 0xC0000005 amdxc64.dll+0x1234"
        );
        assert_eq!(
            s.line("ERROR larp_gpu::host: device lost"),
            "ERROR larp_gpu::host: device lost"
        );
    }
}
