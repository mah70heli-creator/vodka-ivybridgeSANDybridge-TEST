use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum StartupError {
    Agility,
    D3d12(u32),
    EnhancedBarriers,
    GameBuild,
}

pub(super) fn d3d12_startup_error(line: &str) -> Option<StartupError> {
    if line == "Error: VODKA requires Direct3D 12 enhanced barriers (0x887A0004)." {
        return Some(StartupError::EnhancedBarriers);
    }
    // The HRESULT alone does not identify a missing capability.
    let hex = line
        .strip_prefix("Error: VODKA could not initialize Direct3D 12 (0x")?
        .strip_suffix(").")?;
    if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(StartupError::D3d12(u32::from_str_radix(hex, 16).ok()?))
}

/// Evidence for #908 must arrive in order from the same child's stderr.
#[derive(PartialEq)]
pub(super) enum SdkFailure {
    Host,
    Thrown,
    Xdxr,
}

pub(super) fn archive_breakpoint(header: &str) -> bool {
    header
        .strip_prefix("larp: unhandled exception 0x80000003 at larp-image-")
        .and_then(|site| site.strip_suffix(".dll+0x4da6315"))
        .is_some_and(|hash| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Only the loader's trapping policy emits this header (YCX81, #1327).
pub(super) fn trapped_import(line: &str) -> Option<&str> {
    let import = line
        .strip_prefix("larp: unimplemented import ")?
        .strip_suffix(" called")?;
    let (dll, symbol) = import.split_once('!')?;
    (!dll.is_empty()
        && !symbol.is_empty()
        && import.len() <= 240
        && import.bytes().all(|b| b.is_ascii_graphic())
        && !symbol.contains('!'))
    .then_some(import)
}

// #927 and #1346 share a breakpoint. Only a terminal request from this
// child can establish what the decoder received. A retry may succeed.
pub(super) struct ArchiveFailure {
    pub(super) at: Instant,
    pub(super) line: u64,
    pub(super) offset: u64,
    pub(super) file: String,
    pub(super) zeros: bool,
}

impl ArchiveFailure {
    fn parse(reason: &str, line: u64) -> Option<Self> {
        let (cause, fields) = reason
            .strip_prefix("zlib (")?
            .split_once(") options=0x1 archive=\"")?;
        let (file, fields) = fields
            .strip_suffix(" hr=0x8007000d")?
            .split_once("\" offset=")?;
        let (offset, fields) = fields.split_once(' ')?;
        let packs = file == "packs.rpf";
        let zeros = cause == "archive record was all zeros on both reads"
            && (file.ends_with(".rpf") || file.ends_with(".ttpf"))
            && file
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && fields
                .strip_prefix("source_size=")
                .and_then(|s| s.split_once(" read="))
                .is_some_and(|(size, s)| {
                    size.parse::<u32>().is_ok_and(|n| n != 0)
                        && s.split_once(' ').is_some_and(|(read, _)| read == size)
                });
        if !packs && !zeros {
            return None;
        }
        Some(Self {
            at: Instant::now(),
            line,
            offset: offset.parse().ok()?,
            file: file.to_owned(),
            zeros,
        })
    }
}

#[derive(Default)]
pub(super) struct Diagnostics {
    /// The most recent Rust panic. Earlier panics may have been caught.
    pub(super) panic: Option<String>,
    /// The latest runtime fault header and any following title output.
    pub(super) fault: Vec<String>,
    pub(super) terminal: Option<StartupError>,
    pub(super) image_error: Option<crash::ImageError>,
    pub(super) terminal_backtrace: bool,
    pub(super) sdk: Option<SdkFailure>,
    pub(super) preparation: Preparation,
    pub(super) archive_failures: [Option<ArchiveFailure>; 2],
    pub(super) stderr_lines: u64,
    pub(super) archive_fault: Option<(Instant, &'static str)>,
}

impl Diagnostics {
    pub(super) fn observe(&mut self, kind: Kind, line: &Line, lower: &str) {
        if kind == Kind::Shaders {
            self.preparation.observe(line);
            self.preparation.console_rejected |= rejected_console(lower);
        }
        // Faults and terminal errors only come from stderr. A delayed stdout
        // line must never replace them or hide a matching crash-file record.
        if line.source != "stderr" {
            return;
        }
        if let Some(at) = lower.find("panicked at ") {
            self.panic = Some(line.text[at..].trim().to_owned());
        }
        let trimmed = lower.trim();
        let import_trap = kind == Kind::Play && trapped_import(&line.text).is_some();
        let gpu_failure = trimmed.starts_with("larp: host gpu failure:");
        if import_trap
            || trimmed.starts_with("larp: unhandled exception ")
            || gpu_failure
            || trimmed.starts_with("larp: windows commit limit reached")
            || trimmed.starts_with("llvm error: out of memory")
        {
            // #908: the runtime can continue after device creation failed. Only
            // the matching throw in this child can tie a later fault to the SDK.
            self.sdk = (self.sdk == Some(SdkFailure::Host) && sdk_throw(trimmed))
                .then_some(SdkFailure::Thrown);
            // Consume the pair once, even on a different fault. Allow for the
            // first-chance stack (up to 40 frames plus registers and TLS).
            let pair = std::mem::take(&mut self.archive_failures);
            self.archive_fault = match pair {
                [Some(a), Some(b)]
                    if a.at.elapsed() <= Duration::from_secs(2)
                        && self.stderr_lines - a.line < 64
                        && archive_breakpoint(trimmed) =>
                {
                    if a.zeros && b.zeros {
                        Some((
                            Instant::now(),
                            "The game read only zeros from a compressed archive entry twice. Verify your game files and check the storage drive.",
                        ))
                    } else if a.file == "packs.rpf" && b.file == "packs.rpf" {
                        Some((
                            Instant::now(),
                            "The game could not read packs.rpf. Verify your game files and try again.",
                        ))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            self.fault.clear();
            // Keep log_crash headers identical on stderr and in the crash file.
            self.fault.push(if import_trap || gpu_failure {
                line.text.clone()
            } else {
                line.text.trim().trim_start_matches("larp: ").to_owned()
            });
        } else if !self.fault.is_empty()
            && self.fault.len() < 9
            && trimmed.starts_with("title said:")
        {
            if self.sdk == Some(SdkFailure::Thrown) && trimmed == "title said: d3d12 xdxr error:" {
                self.sdk = Some(SdkFailure::Xdxr);
            }
            self.fault.push(line.text.trim().to_owned());
        }

        if trimmed.is_empty() {
            return;
        }
        // anyhow may append a backtrace to the final error. Only accept
        // its header after an actual terminal diagnostic, and only numbered
        // frames and source locations after that header. Later errors win.
        if (self.terminal.is_some() || self.image_error.is_some())
            && self.sdk.is_none()
            && lower == "stack backtrace:"
        {
            self.terminal_backtrace = true;
            return;
        }
        if self.terminal_backtrace
            && lower.starts_with(' ')
            && (trimmed.strip_prefix("at ").is_some_and(|s| s.contains(':'))
                || trimmed
                    .split_once(": ")
                    .is_some_and(|(n, _)| n.parse::<u32>().is_ok()))
        {
            return;
        }
        self.terminal_backtrace = false;
        self.image_error = crash::ImageError::parse(trimmed);
        // A plain exit 1 must end with the diagnostic, not an earlier warning
        // or text quoted by the title. Tracing may prepend a UTC timestamp.
        let trace = trimmed
            .split_once(' ')
            .filter(|(stamp, _)| {
                stamp.ends_with('z') && stamp.starts_with(|c: char| c.is_ascii_digit())
            })
            .map_or(trimmed, |(_, rest)| rest.trim_start());
        if self.fault.is_empty() {
            self.observe_storage(trace);
        }
        // Older runtimes wrap a failed offline host in this generic error.
        // Only the immediately preceding host diagnostic identifies the SDK.
        if kind == Kind::Shaders
            && trimmed == "error: no compatible d3d12 hardware adapter"
            && self.terminal == Some(StartupError::Agility)
            && self.sdk == Some(SdkFailure::Host)
        {
            self.sdk = None;
            return;
        }
        self.terminal = if trace.starts_with(
            "error larp_gpu::host: host device: no d3d12 device; command lists will not run error=",
        ) {
            self.sdk = (self.fault.is_empty() && trace.ends_with("(0x887e0003)"))
                .then_some(SdkFailure::Host);
            self.sdk.is_some().then_some(StartupError::Agility)
        } else {
            if trace.starts_with("info larp_gpu::host: host device: d3d12 device made")
                || trimmed.starts_with("error:")
            {
                self.sdk = None;
            }
            match trimmed {
                "error: the d3d12 sdk version configuration of the host exe is invalid."
                | "error: the d3d12 sdk version configuration of the host exe is invalid. (0x887e0003)" => {
                    Some(StartupError::Agility)
                }
                "error: no table of the pieces' functions for this build (pieces): streamed buffers cannot be bound" => {
                    Some(StartupError::GameBuild)
                }
                _ if matches!(kind, Kind::Play | Kind::Shaders) => d3d12_startup_error(&line.text),
                _ => None,
            }
        };
    }

    fn observe_storage(&mut self, trace: &str) {
        self.stderr_lines += 1;
        // Only fail_with_read reports a terminal zlib failure. A retry can
        // succeed, and the request's free-form name is not the file identity.
        if let Some(reason) =
            trace.strip_prefix("warn larp_hle::modules::dstorage: dstorage: request failed: ")
        {
            if let Some(failure) = ArchiveFailure::parse(reason, self.stderr_lines) {
                self.archive_failures = [self.archive_failures[1].take(), Some(failure)];
            } else {
                self.archive_failures = [None, None];
            }
        } else if let Some(fields) = trace.strip_prefix(
            "warn larp_hle::modules::dstorage::inflate_cache: dstorage: retried archive read \
             with zlib-rs archive=\"",
        ) {
            // Multiple streaming requests can be in flight for the same archive.
            if fields.ends_with(" recovered=true")
                && let Some((file, rest)) = fields.split_once("\" offset=")
            {
                let offset = rest
                    .split_once(' ')
                    .and_then(|(n, _)| n.parse::<u64>().ok());
                if self
                    .archive_failures
                    .iter()
                    .flatten()
                    .any(|p| p.file == file && offset.is_none_or(|n| p.offset == n))
                {
                    self.archive_failures = [None, None];
                }
            }
        }
    }

    pub(super) fn archive_hint(&self, kind: Kind, code: Option<i32>) -> Option<&'static str> {
        // The title can spend several seconds writing its crash report.
        if kind != Kind::Play
            || code.map(|c| c as u32) != Some(0x8000_0003)
            || self.archive_fault?.0.elapsed() > Duration::from_secs(15)
        {
            return None;
        }
        let lower = self.fault.join("\n").to_ascii_lowercase();
        (!commit_failure(&lower) && !lower.contains("llvm error: out of memory"))
            .then_some(self.archive_fault?.1)
    }

    pub(super) fn startup_error(
        &self,
        kind: Kind,
        code: Option<i32>,
        tail: &str,
    ) -> Option<StartupError> {
        if kind == Kind::Profile || self.panic.is_some() {
            return None;
        }
        match code.map(|raw| raw as u32) {
            Some(1) if tail.is_empty() => self
                .terminal
                .filter(|error| kind == Kind::Play || *error != StartupError::GameBuild),
            Some(0xE06D_7363) if kind == Kind::Play && self.sdk == Some(SdkFailure::Xdxr) => {
                let lower = tail.to_ascii_lowercase();
                (!commit_failure(&lower) && cpp_specific_hint(&lower).is_none())
                    .then_some(StartupError::Agility)
            }
            _ => None,
        }
    }
}
