use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::Client;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};
use tempfile::NamedTempFile;
use zip::ZipArchive;

const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;
const MAX_MEMBER: u64 = 192 * 1024 * 1024;
const NR_DLL: &str = "nvngx_dlssnr.dll";
// Only the pinned NR archive and its two known DLLs need higher limits.
const NR_ARCHIVE_SIZE: u64 = 745_405_590;
const NR_MAX_MEMBER: u64 = 276_162_560;

#[cfg(windows)]
const NR_ARCHIVE: Source = Source::Archive {
    url: "https://github.com/ShyVortex/dlss-unlocked/releases/download/NR-v0.10.11/dlss-unlocked-standalone-NR-v0.10.11.zip",
    pin: Some("ccdaeed76f8a1cf4247909b11635b79aa23a727012a7baf867c8b4796f7488e4"),
};

struct Member {
    name: &'static str,
    in_archive: &'static str,
    sha256: &'static str,
}

impl Member {
    fn size_limit(&self) -> u64 {
        if self.name == NR_DLL {
            NR_MAX_MEMBER
        } else {
            MAX_MEMBER
        }
    }

    const fn new(name: &'static str, in_archive: &'static str, sha256: &'static str) -> Self {
        Self {
            name,
            in_archive,
            sha256,
        }
    }
}

enum Source {
    Archive {
        url: &'static str,
        pin: Option<&'static str>,
    },
    Files {
        base: &'static str,
    },
}

struct Package {
    id: &'static str,
    title: &'static str,
    detail: &'static str,
    folder: &'static str,
    source: Source,
    members: &'static [Member],
}

impl Package {
    fn is_nr(&self) -> bool {
        matches!(self.id, "dlss-nr" | "dlss-nr-compat")
    }

    fn download_limit(&self) -> u64 {
        if self.is_nr() {
            NR_ARCHIVE_SIZE
        } else {
            MAX_DOWNLOAD
        }
    }
}

const PACKAGES: &[Package] = &[
    Package {
        id: "agility",
        title: "Direct3D 12 Agility SDK 1.620.2",
        detail: "Microsoft’s Direct3D 12 runtime.",
        folder: "D3D12",
        source: Source::Archive {
            url: "https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.d3d12/1.620.2/microsoft.direct3d.d3d12.1.620.2.nupkg",
            pin: None,
        },
        members: &[
            Member::new(
                "D3D12Core.dll",
                "build/native/bin/x64/D3D12Core.dll",
                "70A6D47D335B4A15180544C01A35B84474522A369DC582D85FE057313A3AEAA0",
            ),
            Member::new(
                "LICENSE.txt",
                "LICENSE.txt",
                "c30b054818f141f016901bbb6260069bed3bdb0ee30bbad52f389258ec1a50af",
            ),
        ],
    },
    Package {
        id: "sdl",
        title: "SDL3 3.4.20",
        detail: "Window and controller support.",
        folder: "",
        source: Source::Archive {
            url: "https://github.com/libsdl-org/SDL/releases/download/release-3.4.20/SDL3-3.4.20-win32-x64.zip",
            pin: None,
        },
        members: &[
            Member::new(
                "SDL3.dll",
                "SDL3.dll",
                "66844F10251CC1C10619ED5D8E4E3224F564900EE6D69BA87D63DE782ADDAE40",
            ),
            Member::new(
                "sdl3-license.txt",
                "LICENSE.txt",
                "1c040b8271b37e5076359f8fd54240e371114112924d2df81ef87c7d6a1dfdfd",
            ),
        ],
    },
    Package {
        id: "dlss",
        title: "NVIDIA DLSS 310.9.16",
        detail: "DLSS upscaling for GeForce RTX.",
        folder: "dlss",
        source: Source::Files {
            base: "https://github.com/NVIDIA/DLSS/raw/9981c6350dc58c0ce21f024fd65e31e851c31689/lib/Windows_x86_64/rel",
        },
        members: &[Member::new(
            "nvngx_dlss.dll",
            "",
            "d00b5b0ab29c3ca101b70c3a5ecb3a01b7ef33766a3383a28a18623083e6123e",
        )],
    },
    Package {
        id: "dlss-rr",
        title: "NVIDIA DLSS Ray Reconstruction 310.9.16",
        detail: "Reduces noise in reflections and lighting on RTX cards.",
        folder: "dlss",
        source: Source::Files {
            base: "https://github.com/NVIDIA/DLSS/raw/9981c6350dc58c0ce21f024fd65e31e851c31689/lib/Windows_x86_64/rel",
        },
        members: &[Member::new(
            "nvngx_dlssd.dll",
            "",
            "b49435ae346f227feafe7bbe937d88277ea0ee7323975ec06488f377fdb46cee",
        )],
    },
    Package {
        id: "dlss-latewarp",
        title: "NVIDIA Reflex 2 Frame Warp 310.7",
        detail: "Reduces camera input latency on RTX cards (optional).",
        folder: "dlss",
        source: Source::Files {
            base: "https://github.com/skuza-oss/vodka-runtimes/releases/download/latewarp-310.7",
        },
        members: &[Member::new(
            "nvngx_latewarp.dll",
            "",
            "4cd075c1602458f731480db39c8c84965fb15c36e77c5ecc3304a6c199a893d2",
        )],
    },
    // The two openNR 310.9.16 reference hashes identify the signed input and
    // unsigned FP16 output. Never put the latter on the NGX search path.
    #[cfg(windows)]
    Package {
        id: "dlss-nr",
        title: "DLSS 5 Neural Rendering 310.9.16 (RTX 50, NVIDIA-signed)",
        detail: "Experimental",
        folder: "dlss",
        source: NR_ARCHIVE,
        members: &[Member::new(
            NR_DLL,
            "OptiScaler/streamline/nvngx_dlssnr.dll",
            "2bc19bc09a7b89dd44f73e2ac0108fcc586e2154bdd0830f242f4f040e28789f",
        )],
    },
    #[cfg(windows)]
    Package {
        id: "dlss-nr-compat",
        title: "DLSS 5 Neural Rendering 310.9.16 (RTX 20/30/40, unsigned openNR)",
        detail: "Experimental",
        folder: "dlss-nr-compat",
        source: NR_ARCHIVE,
        members: &[Member::new(
            NR_DLL,
            NR_DLL,
            "cdfa6c1ec784867182164c7836f324f087b5c9f374d0c9fe46f54999feabf3ed",
        )],
    },
    Package {
        id: "dlss-int8",
        title: "DLSS INT8 Accelerator 0.4.3-bugfix2",
        detail: "Speeds up DLSS on RTX 20 and 30 series cards.",
        folder: "dlss-int8",
        source: Source::Archive {
            url: "https://github.com/sdli1995/dlssg_for_sm86/releases/download/0.4.3-bugfix2/dlssg-release-0.4.3-bugfix2-x64.zip",
            pin: Some("032735c063d372d52961ca4583d449fa2f800be74d5d6373da3ee9b574bc0860"),
        },
        members: &[
            // Use a private name so Windows only loads the DLL when VODKA requests it.
            Member::new(
                "dlssg_sm86.dll",
                "version.dll",
                "898190fe1521027cd6b3a2a881a2558a993be7dbf9c94ec90c6128e36f634a56",
            ),
            Member::new(
                "dlssg_sm86/backend/sm86_backend.dll",
                "dlssg_sm86/backend/sm86_backend.dll",
                "2e73ff16db16cf75bd9aecfdbe918520c112db4595572602bab0be311e472fdb",
            ),
            Member::new(
                "dlssg_sm86/kernels/fg_kernels.dll",
                "dlssg_sm86/kernels/fg_kernels.dll",
                "1b98a185873edefbfac0fbc2874b1da85289b84c963d340f87c7cc5e7eaff7b3",
            ),
            Member::new(
                "dlssg_sm86/runtime/nvngx_dlssg.dll",
                "dlssg_sm86/runtime/nvngx_dlssg.dll",
                "cadee1aa6db3907babdc3285da2aebc4553d92b89c38ba3eae8abd8bba1bea72",
            ),
            Member::new(
                "dlssg_sm86/sr/nvngx_dlss.dll",
                "dlssg_sm86/sr/nvngx_dlss.dll",
                "858ccff96360c3098db9264cd6f13d04a027e09b6ce7ad5bbc297570e824b4f2",
            ),
            Member::new(
                "dlssg_sm86/sr/sr_kernels.dll",
                "dlssg_sm86/sr/sr_kernels.dll",
                "da77fb2ee39137145545511b68a179c85942b32615ddc615dcc4807a9c48801c",
            ),
            Member::new(
                "dlssg_sm86/rr/nvngx_dlssd.dll",
                "dlssg_sm86/rr/nvngx_dlssd.dll",
                "8be37e0da7a04852a84e45315f7d231ca59a3c3c71f6b4ea9680e883966b3cbf",
            ),
            Member::new(
                "dlssg_sm86/rr/rr_kernels.dll",
                "dlssg_sm86/rr/rr_kernels.dll",
                "66450c1e516c8341323adb95eb4b872b8165ee6bec0edc0c7919368c94d4cc7a",
            ),
            Member::new(
                "THIRD_PARTY_NOTICES.txt",
                "THIRD_PARTY_NOTICES.txt",
                "4963071aad4988b4b2323a35eb36ae0fbb23faba3d50be03cf0d85313f5206b9",
            ),
        ],
    },
    Package {
        id: "fsr",
        title: "AMD FidelityFX 2.4.0",
        detail: "FSR upscaling and 2× frame generation.",
        folder: "fsr",
        source: Source::Files {
            base: "https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/raw/7539ae8b6568ad29ed78a753404351daf3b5cca7/Kits/FidelityFX/signedbin",
        },
        members: &[
            Member::new(
                "amd_fidelityfx_loader_dx12.dll",
                "",
                "e2191d3c0828be45eb8affd4e3ec0378f2293adc345b772a7170edcf3b021ecb",
            ),
            Member::new(
                "amd_fidelityfx_upscaler_dx12.dll",
                "",
                "aad4fccccb29084a655f9a4f9f613bd22c8c03fb4a0f8840148cc6543b4ccace",
            ),
            Member::new(
                "amd_fidelityfx_framegeneration_dx12.dll",
                "",
                "e6843252f58b0341a0d80f6a20bc0d840643ee95bc48c22cac08745344577bb6",
            ),
        ],
    },
    Package {
        id: "xess",
        title: "Intel XeSS 3.0.2",
        detail: "XeSS upscaling and frame generation.",
        folder: "xess",
        source: Source::Archive {
            url: "https://github.com/intel/xess/releases/download/v3.0.2/XeSS_SDK_3.0.2.zip",
            pin: Some("88b8a373f30e33f3558a77a93e634f11b8132fc3047ea1a8edeead32b8471990"),
        },
        members: &[
            Member::new(
                "libxess.dll",
                "bin/libxess.dll",
                "251659dd84a3e84de67c886a4186e01f3eca49b00641906fe38bb6b807e5d5b7",
            ),
            Member::new(
                "libxess_fg.dll",
                "bin/libxess_fg.dll",
                "ec5e0c65e075570c6ede72618bb666d0be0c2e10b2ea9762c0fe8cb8e375ab27",
            ),
            Member::new(
                "libxell.dll",
                "bin/libxell.dll",
                "d2030dcd694fda8f2ec7e044b13e6db8f0b56d4ba9113a5efad334e3f3ded8c7",
            ),
            Member::new(
                "LICENSE.txt",
                "LICENSE.txt",
                "784be42c39a4a4d03cf85d88e15e59d75828fca773ce45b8dbfffbd7eaf208df",
            ),
        ],
    },
    Package {
        id: "streamline",
        title: "NVIDIA Streamline 2.14.16",
        detail: "DLSS frame generation and NVIDIA Reflex.",
        folder: "streamline",
        source: Source::Archive {
            url: "https://github.com/NVIDIA-RTX/Streamline/releases/download/v2.14.16/streamline-sdk-v2.14.16.zip",
            pin: Some("32041e51db0cab709a271b72a352281b690c2abbd669a827809401a5dd23956b"),
        },
        // Member pins come from the archive verified against the release pin above.
        members: &[
            Member::new(
                "sl.interposer.dll",
                "bin/x64/sl.interposer.dll",
                "b1d7395aebd7b9722841d64dcf7433680020b6a8e421f851c16d5ba0c2182edf",
            ),
            Member::new(
                "sl.common.dll",
                "bin/x64/sl.common.dll",
                "38eea3b4209afc455636ea372b5933d65fcc13becec6c84d101dcfc4d8648f75",
            ),
            Member::new(
                "sl.dlss_g.dll",
                "bin/x64/sl.dlss_g.dll",
                "3ed9538df724993bea8a050195a6a78b9c8c8a566d5b05ade477aab3c390e90f",
            ),
            Member::new(
                "sl.reflex.dll",
                "bin/x64/sl.reflex.dll",
                "443577e869352436ff7ec8f4d9c90418d3e95368436ce219261e0f4f07a38122",
            ),
            Member::new(
                "sl.pcl.dll",
                "bin/x64/sl.pcl.dll",
                "5698c38e722318681f215c9fe68e45b9bedd51378acc699d8eee26e961e57770",
            ),
            Member::new(
                "nvngx_dlssg.dll",
                "bin/x64/nvngx_dlssg.dll",
                "8d59d49b36410dd6b62fef2503a5871d347415bd85d943fa0848563a95dd50c7",
            ),
        ],
    },
    Package {
        id: "mfg",
        title: "Universal MFG-Unlocker 1.7.3",
        detail: "Enables DLSS frame generation on RTX 20, 30 and 40 series cards.",
        folder: "mfg",
        source: Source::Archive {
            url: "https://github.com/dashdogy/MFG-Unlocker/releases/download/v1.7.3/MFGUnlocker-v1.7.3.zip",
            pin: Some("004a22747fd00aa0ea906b5d9a6f2f7ef35578631b7f3849da73cba811cd1222"),
        },
        members: &[Member::new(
            "MFGUnlocker.dll",
            "MFGUnlocker.dll",
            "ae31d1d40ad47c017e7a61c94b40ee828475ebc544bf4a84711c70b7fa46db7c",
        )],
    },
];

#[derive(Clone, Copy, PartialEq, Serialize)]
enum State {
    Verified,
    Installed,
    Missing,
}

impl State {
    fn needs_explicit_install(self) -> bool {
        self != State::Verified
    }

    fn needs_bulk_install(self) -> bool {
        self == State::Missing
    }
}

#[derive(Serialize)]
pub struct Status {
    id: &'static str,
    title: &'static str,
    detail: &'static str,
    folder: &'static str,
    status: State,
    missing: Vec<&'static str>,
    mismatched: Vec<&'static str>,
}

impl Status {
    fn needs_file(&self, member: &Member, automatic: bool) -> bool {
        self.missing.contains(&member.name)
            || (!automatic && self.mismatched.contains(&member.name))
    }

    pub(crate) fn verification(&self) -> String {
        let state = match self.status {
            State::Verified => "verified",
            State::Missing => "missing",
            State::Installed => "unverified",
        };
        let mut summary = format!("{}: {state}", self.id);
        if !self.missing.is_empty() {
            summary.push_str(&format!(" (missing: {})", self.missing.join(", ")));
        }
        if !self.mismatched.is_empty() {
            summary.push_str(&format!(" (hash mismatch or unreadable: {})", self.mismatched.join(", ")));
        }
        summary
    }
}

#[derive(Clone, Serialize)]
struct Progress<'a> {
    id: &'static str,
    message: &'a str,
    bytes: u64,
    total: Option<u64>,
}

fn progress(app: &AppHandle, package: &Package, message: &str, bytes: u64, total: Option<u64>) {
    let _ = app.emit(
        "runtime-progress",
        Progress {
            id: package.id,
            message,
            bytes,
            total,
        },
    );
}

fn hash(source: impl Read, limit: u64) -> Result<String> {
    let mut hash = Sha256::new();
    let bytes = std::io::copy(&mut source.take(limit + 1), &mut hash)?;
    ensure!(bytes <= limit, "File exceeds the download limit");
    Ok(format!("{:x}", hash.finalize()))
}

fn verify(actual: &str, expected: &str, file: &str) -> Result<()> {
    ensure!(
        actual.eq_ignore_ascii_case(expected),
        "SHA-256 mismatch for {file}. Expected {expected}, received {actual}"
    );
    Ok(())
}

fn status(root: &Path, package: &Package) -> Status {
    let dir = root.join(package.folder);
    let mut missing = Vec::new();
    let mut mismatched = Vec::new();
    for member in package.members {
        let file = dir.join(member.name);
        if !file.is_file() {
            missing.push(member.name);
        } else if !File::open(file)
            .ok()
            .and_then(|file| hash(file, member.size_limit()).ok())
            .is_some_and(|actual| actual.eq_ignore_ascii_case(member.sha256))
        {
            mismatched.push(member.name);
        }
    }
    let status = if !missing.is_empty() {
        State::Missing
    } else if !mismatched.is_empty() {
        State::Installed
    } else {
        State::Verified
    };
    Status {
        id: package.id,
        title: package.title,
        detail: package.detail,
        folder: package.folder,
        status,
        missing,
        mismatched,
    }
}

pub fn list(root: Option<&Path>) -> Vec<Status> {
    PACKAGES
        .iter()
        .filter(|p| crate::platform::runtime_allowed(p.id))
        .map(|package| {
            if let Some(root) = root {
                status(root, package)
            } else {
                Status {
                    id: package.id,
                    title: package.title,
                    detail: package.detail,
                    folder: package.folder,
                    status: State::Missing,
                    missing: package.members.iter().map(|file| file.name).collect(),
                    mismatched: Vec::new(),
                }
            }
        })
        .collect()
}

// reqwest's outer display often contains only the URL. Classify the causes
// without sending network details or URL parameters to the UI (#819).
fn transfer_problem(error: &(dyn std::error::Error + 'static)) -> String {
    let mut cause = Some(error);
    let mut connection = false;
    while let Some(err) = cause {
        if let Some(request) = err.downcast_ref::<reqwest::Error>() {
            if let Some(code) = request.status() {
                return format!("HTTP error {}.", code.as_u16());
            }
            if request.is_timeout() {
                return "Connection timed out.".into();
            }
            connection |= request.is_connect();
        } else {
            let text = err.to_string().to_ascii_lowercase();
            if text.contains("certificate") || text.contains("unknownissuer") {
                return "Certificate verification failed.".into();
            }
            if text.contains("dns") || text.contains("failed to lookup address") {
                return "DNS lookup failed.".into();
            }
            if err.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut) {
                return "Connection timed out.".into();
            }
        }
        cause = err.source();
    }
    if connection { "Connection failed." } else { "Network request failed." }.into()
}

#[derive(Debug)]
pub(crate) struct InstallCancelled;

impl std::fmt::Display for InstallCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Runtime installation canceled")
    }
}

impl std::error::Error for InstallCancelled {}

// One lease spans the webview's per-package IPC calls, including verification
// between downloads. A new batch invalidates any outstanding older lease.
#[derive(Clone)]
pub(crate) struct InstallBatch {
    pub(crate) automatic: bool,
    deadline: Instant,
    cancel: tokio_util::sync::CancellationToken,
}

impl InstallBatch {
    pub(crate) fn new(automatic: bool) -> Self {
        Self {
            automatic,
            deadline: Instant::now() + Duration::from_secs(if automatic { 300 } else { 900 }),
            cancel: Default::default(),
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
    }

    pub(crate) fn remaining(&self) -> Result<Duration> {
        ensure!(!self.cancel.is_cancelled(), InstallCancelled);
        let left = self.deadline.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero(), "Connection timed out.");
        Ok(left)
    }
}

fn download(
    report: impl Fn(&str, u64, Option<u64>),
    client: &Client,
    package: &Package,
    dir: &Path,
    url: &str,
    name: &str,
    batch: &InstallBatch,
) -> Result<NamedTempFile> {
    let problem = |error: &reqwest::Error| {
        anyhow::anyhow!("Could not download {}. {}", package.title, transfer_problem(error))
    };
    // Cancel even a stalled connection/read. Dropping the future also drops its
    // temporary file. Disk work runs on the existing blocking installer thread.
    let transfer = async {
        let request = client.get(url).timeout(batch.remaining()?);
        let mut response = request.send().await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| problem(&error))?;
        let total = response.content_length();
        let limit = package.download_limit();
        ensure!(total.is_none_or(|bytes| bytes <= limit), "{name} exceeds the download size limit");
        let mut file = NamedTempFile::new_in(dir)?;
        let mut bytes = 0;
        let mut last = Instant::now();
        report(name, 0, total);
        while let Some(chunk) = response.chunk().await.map_err(|error| problem(&error))? {
            batch.remaining()?;
            bytes += chunk.len() as u64;
            ensure!(bytes <= limit, "{name} exceeds the download size limit");
            file.write_all(&chunk)?;
            if last.elapsed() >= Duration::from_millis(100) {
                report(name, bytes, total);
                last = Instant::now();
            }
        }
        report(name, bytes, total);
        file.seek(SeekFrom::Start(0))?;
        Ok(file)
    };
    tauri::async_runtime::block_on(batch.cancel.run_until_cancelled(transfer))
        .context(InstallCancelled)?
}

fn stage(mut source: impl Read, parent: &Path, member: &Member) -> Result<NamedTempFile> {
    // Stage on the runtime filesystem so persisting into a subdirectory is atomic.
    let mut output = NamedTempFile::new_in(parent)?;
    let limit = member.size_limit();
    let bytes = std::io::copy(&mut source.by_ref().take(limit + 1), &mut output)?;
    ensure!(
        bytes <= limit,
        "{} exceeds the file size limit",
        member.name
    );
    output.seek(SeekFrom::Start(0))?;
    verify(&hash(&mut output, limit)?, member.sha256, member.name)?;
    output.as_file().sync_all()?;
    Ok(output)
}

type Staged<'a> = Vec<(&'a Member, NamedTempFile)>;

fn extract<'a>(
    mut archive: impl Read + Seek,
    parent: &Path,
    package: &'a Package,
    missing: Option<&[&str]>,
) -> Result<Staged<'a>> {
    if let Source::Archive { pin: Some(pin), .. } = package.source {
        verify(
            &hash(&mut archive, package.download_limit())?,
            pin,
            "the runtime archive",
        )?;
        archive.seek(SeekFrom::Start(0))?;
    }
    let mut archive = ZipArchive::new(archive).context("Opening the runtime archive")?;
    package
        .members
        .iter()
        .filter(|member| missing.is_none_or(|names| names.contains(&member.name)))
        .map(|member| {
            let entry = archive
                .by_name(member.in_archive)
                .with_context(|| format!("Finding {} in the runtime archive", member.in_archive))?;
            Ok((member, stage(entry, parent, member)?))
        })
        .collect()
}

struct InstalledFile {
    destination: PathBuf,
    backup: Option<tempfile::TempPath>,
}

impl InstalledFile {
    fn rollback(self) -> Result<()> {
        let path = self.destination;
        if let Some(mut backup) = self.backup {
            // If a newly installed DLL is already locked, leave the original
            // recoverable and report its location rather than dropping it.
            backup.disable_cleanup(true);
            fs::rename(&backup, &path)
                .with_context(|| format!("Restoring {} from {}", path.display(), backup.display()))
        } else {
            fs::remove_file(&path).with_context(|| format!("Removing {}", path.display()))
        }
    }
}

fn install_member(
    destination: &Path,
    file: NamedTempFile,
    automatic: bool,
    journal: &mut Vec<InstalledFile>,
) -> Result<()> {
    let parent = destination.parent().context("Missing runtime directory")?;
    fs::create_dir_all(parent)?;
    // Even a manual repair can race with a file arriving during the download.
    let backup = match file.persist_noclobber(destination) {
        Ok(_) => None,
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            if automatic {
                return Ok(());
            }
            let metadata = fs::symlink_metadata(destination)?;
            ensure!(metadata.is_file(), "Expected a regular file");
            #[cfg(windows)]
            ensure!(
                !metadata.permissions().readonly(),
                "Runtime file is read-only"
            );
            // Keep the old DLL in place until replacement. A hard link would
            // share the DLL's Windows delete lock and could strand the backup.
            let backup = NamedTempFile::new_in(parent)?.into_temp_path();
            fs::copy(destination, &backup)?;
            e.file.persist(destination)?;
            Some(backup)
        }
        Err(e) => return Err(e.error.into()),
    };
    journal.push(InstalledFile {
        destination: destination.to_owned(),
        backup,
    });
    Ok(())
}

fn guarded_commit(dir: &Path, staged: Staged<'_>, batch: Option<&InstallBatch>) -> Result<()> {
    // Block shutdown only while replacing files and restoring or retiring backups.
    let _transaction = crate::updater::begin_file_transaction()?;
    commit(dir, staged, batch)
}

fn commit(dir: &Path, staged: Staged<'_>, batch: Option<&InstallBatch>) -> Result<()> {
    // Check cancellation/deadline once before committing any file so a batch
    // cannot stop midway through a multi-DLL package (e.g. Streamline) and
    // leave a presence marker on disk without its companion DLLs.
    if let Some(batch) = batch {
        batch.remaining()?;
    }
    let automatic = batch.is_some_and(|batch| batch.automatic);
    let mut journal = Vec::with_capacity(staged.len());
    for (member, file) in staged {
        let destination = dir.join(member.name);
        if let Err(error) = install_member(&destination, file, automatic, &mut journal) {
            let mut error = error.context(format!("Installing {}", destination.display()));
            for installed in journal.into_iter().rev() {
                if let Err(failure) = installed.rollback() {
                    error = error.context(format!("Rollback failed: {failure:#}"));
                }
            }
            return Err(error);
        }
    }
    Ok(())
}

fn lookup(id: &str) -> Result<&'static Package> {
    PACKAGES
        .iter()
        .find(|package| package.id == id && crate::platform::runtime_allowed(id))
        .context("Unknown runtime package")
}

// IPC accepts package IDs only. Resolve the existing directory again here,
// including junctions, instead of trusting a path assembled by the webview.
fn component_dir(root: &Path, id: Option<&str>) -> Result<PathBuf> {
    let Some(id) = id else { return Ok(root.to_owned()) };
    let target = root.join(lookup(id)?.folder);
    if !target.try_exists()? {
        return Ok(root.to_owned());
    }
    ensure!(
        target.is_dir() && target.canonicalize()?.starts_with(root.canonicalize()?),
        "Component folder is outside the installation"
    );
    Ok(target)
}

#[tauri::command]
pub(crate) fn open_runtime_folder(larp_exe: PathBuf, id: Option<String>) -> crate::Reply<()> {
    crate::reply((|| {
        crate::platform::validate_runtime(&larp_exe)?;
        let root = crate::process::runtime_dir(&larp_exe)?;
        ensure!(root.is_absolute(), "Select an absolute installation path");
        crate::platform::open(component_dir(&root, id.as_deref())?.as_os_str())
    })())
}

// Keep the two NR directories distinct even if one is a junction to the
// other. Deny directory renames but allow staging and renaming files inside.
fn prepare_dir(root: &Path, package: &Package) -> Result<(PathBuf, Option<File>)> {
    let dir = root.join(package.folder);
    fs::create_dir_all(&dir)?;
    #[cfg(windows)]
    if package.is_nr() {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        let guard = File::options()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(&dir)?;
        let meta = guard.metadata()?;
        ensure!(
            meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
            "Cannot install Neural Rendering into a linked directory"
        );
        // Also reject a link in the opposite direction, from the other
        // package to this otherwise ordinary directory.
        let other = root.join(if package.id == "dlss-nr" {
            "dlss-nr-compat"
        } else {
            "dlss"
        });
        ensure!(
            !other.try_exists()? || !same_file::is_same_file(&dir, other)?,
            "Neural Rendering requires separate runtime directories"
        );
        return Ok((dir, Some(guard)));
    }
    Ok((dir, None))
}

fn install_one(
    app: &AppHandle,
    client: &Client,
    root: &Path,
    package: &Package,
    current: &Status,
    batch: &InstallBatch,
) -> Result<()> {
    let (dir, _guard) = prepare_dir(root, package)?;
    let report = |message: &str, bytes, total| progress(app, package, message, bytes, total);
    let missing = batch.automatic.then_some(current.missing.as_slice());
    let staged = match package.source {
        Source::Archive { url, .. } => {
            let file = download(
                report,
                client,
                package,
                &dir,
                url,
                if package.is_nr() {
                    "Downloading…"
                } else {
                    "Downloading official archive"
                },
                batch,
            )?;
            progress(app, package, "Verifying archive files", 0, None);
            extract(file, &dir, package, missing)?
        }
        Source::Files { base } => {
            let mut staged = Vec::new();
            for member in package.members.iter().filter(|member| current.needs_file(member, batch.automatic)) {
                let file = download(
                    report,
                    client,
                    package,
                    &dir,
                    &format!("{base}/{}", member.name),
                    member.name,
                    batch,
                )?;
                staged.push((member, stage(file, &dir, member)?));
            }
            staged
        }
    };
    progress(app, package, "Installing verified files", 0, None);
    guarded_commit(&dir, staged, Some(batch))
}

fn bulk_packages() -> impl Iterator<Item = &'static Package> {
    PACKAGES
        .iter()
        .filter(|p| !p.is_nr() && crate::platform::runtime_allowed(p.id))
}

pub fn install(app: &AppHandle, root: &Path, id: Option<&str>, batch: &InstallBatch) -> Result<()> {
    let automatic = batch.automatic;
    batch.remaining()?;
    let client = Client::builder()
        .https_only(true)
        // Play waits for the DLL writer to release the install lock. These limit
        // connecting and each stalled read; `deadline` bounds the whole transfer.
        .connect_timeout(Duration::from_secs(if automatic { 5 } else { 15 }))
        .read_timeout(Duration::from_secs(if automatic { 45 } else { 900 }))
        .user_agent("VODKA Launcher/0.7.8")
        .build()?;
    if let Some(id) = id {
        let package = lookup(id)?;
        let current = status(root, package);
        let needed = if automatic {
            current.status.needs_bulk_install()
        } else {
            current.status.needs_explicit_install()
        };
        if needed {
            install_one(app, &client, root, package, &current, batch)?;
        }
        return Ok(());
    }
    let mut errors = Vec::new();
    for package in bulk_packages() {
        let current = status(root, package);
        if current.status.needs_bulk_install()
            && let Err(error) = install_one(app, &client, root, package, &current, batch)
        {
            if error.is::<InstallCancelled>() {
                return Err(error);
            }
            errors.push(format!("{}: {error:#}", package.title));
        }
    }
    ensure!(errors.is_empty(), "{}", errors.join("\n"));
    Ok(())
}

pub fn import(app: &AppHandle, root: &Path, id: &str, files: &[PathBuf]) -> Result<()> {
    let package = lookup(id)?;
    ensure!(!files.is_empty(), "Choose at least one runtime file");
    let (dir, _guard) = prepare_dir(root, package)?;
    let mut staged = Vec::new();
    for file in files {
        let display = file
            .file_name()
            .context("Missing file name")?
            .to_string_lossy();
        progress(app, package, &format!("Verifying {display}"), 0, None);
        let mut source = File::open(file).with_context(|| format!("Opening {}", file.display()))?;
        let actual = hash(&mut source, package.download_limit())?;
        source.seek(SeekFrom::Start(0))?;
        if let Some(member) = package
            .members
            .iter()
            .find(|member| actual.eq_ignore_ascii_case(member.sha256))
        {
            staged.push((member, stage(source, &dir, member)?));
        } else if matches!(package.source, Source::Archive { .. }) {
            staged.extend(extract(source, &dir, package, None).with_context(|| {
                format!(
                    "{} is not a verified file or archive for {}",
                    display, package.title
                )
            })?);
        } else {
            bail!(
                "SHA-256 mismatch: {display} does not match a file for {}",
                package.title
            );
        }
    }
    guarded_commit(&dir, staged, None)
}

#[cfg(test)]
mod tests_contract;

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_MEMBERS: &[Member] = &[
        Member::new("player.dll", "custom", "unmatched"),
        Member::new("missing.dll", "stock", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
    ];

    #[test]
    fn transaction_contention_rejects_downloads_and_imports_before_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let _held = crate::updater::begin_file_transaction().unwrap();
        for batch in [Some(InstallBatch::new(true)), Some(InstallBatch::new(false)), None] {
            let member = &TEST_MEMBERS[1];
            let file = stage(&b"abc"[..], dir, member).unwrap();
            let error = guarded_commit(dir, vec![(member, file)], batch.as_ref()).unwrap_err();
            assert!(error.to_string().contains("in progress"));
            assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        }
    }

    #[test]
    fn mixed_package_only_stages_missing_members_automatically() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let package = Package {
            id: "fixture", title: "fixture", detail: "", folder: "",
            source: Source::Archive { url: "", pin: None },
            members: TEST_MEMBERS,
        };
        fs::write(dir.join("player.dll"), b"custom").unwrap();
        let current = status(dir, &package);
        assert!(current.status.needs_bulk_install());
        assert!(!current.needs_file(&TEST_MEMBERS[0], true));
        assert!(current.needs_file(&TEST_MEMBERS[0], false));
        assert!(current.needs_file(&TEST_MEMBERS[1], true));

        // The ZIP intentionally omits the player's DLL. Trying to even open
        // that member would fail, before any files could be committed.
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("stock", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"abc").unwrap();
        let archive = zip.finish().unwrap();
        let staged = extract(archive, dir, &package, Some(&current.missing)).unwrap();
        assert_eq!(staged.len(), 1);
        commit(dir, staged, Some(&InstallBatch::new(true))).unwrap();
        assert_eq!(fs::read(dir.join("player.dll")).unwrap(), b"custom");
        assert_eq!(fs::read(dir.join("missing.dll")).unwrap(), b"abc");
        let refreshed = status(dir, &package);
        assert!(!refreshed.status.needs_bulk_install());
        assert!(refreshed.status.needs_explicit_install());
    }

    #[test]
    fn a_dll_created_during_transfer_is_only_replaced_by_manual_repair() {
        let temp = tempfile::tempdir().unwrap();
        let member = &TEST_MEMBERS[1];
        let target = temp.path().join(member.name);
        let staged = || vec![(member, stage(&b"abc"[..], temp.path(), member).unwrap())];
        let downloaded = staged();
        fs::write(&target, b"player").unwrap();
        commit(temp.path(), downloaded, Some(&InstallBatch::new(true))).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"player");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
        commit(temp.path(), staged(), Some(&InstallBatch::new(false))).unwrap();
        assert_eq!(fs::read(target).unwrap(), b"abc");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    fn failed_second_member_rolls_back_replacements_and_creations() {
        for (existing, automatic) in [(true, false), (false, false), (false, true), (true, true)] {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path();
            let first = &TEST_MEMBERS[1];
            let second = Member::new("blocked/second.dll", "", first.sha256);
            let target = dir.join(first.name);
            if existing {
                fs::write(&target, b"original").unwrap();
            }
            fs::write(dir.join("blocked"), b"fixture").unwrap();
            let staged = [first, &second]
                .into_iter()
                .map(|member| (member, stage(&b"abc"[..], dir, member).unwrap()))
                .collect();
            let error = commit(dir, staged, Some(&InstallBatch::new(automatic))).unwrap_err();
            assert!(error.to_string().contains("second.dll"), "{error:#}");
            if existing {
                assert_eq!(fs::read(&target).unwrap(), b"original");
            } else {
                assert!(!target.exists());
            }
            assert_eq!(fs::read(dir.join("blocked")).unwrap(), b"fixture");
            assert_eq!(
                fs::read_dir(dir).unwrap().count(),
                1 + usize::from(existing)
            );
        }
    }

    #[test]
    #[cfg(windows)]
    fn locked_second_dll_restores_the_original_package() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let first = &TEST_MEMBERS[1];
        let second = Member::new("second.dll", "", first.sha256);
        fs::write(dir.join(first.name), b"first").unwrap();
        fs::write(dir.join(second.name), b"second").unwrap();
        let lock = File::options()
            .read(true)
            .share_mode(0)
            .open(dir.join(second.name))
            .unwrap();
        let staged = [first, &second]
            .into_iter()
            .map(|member| (member, stage(&b"abc"[..], dir, member).unwrap()))
            .collect();
        let error = commit(dir, staged, None).unwrap_err();
        assert!(error.to_string().contains("second.dll"), "{error:#}");
        drop(lock);
        assert_eq!(fs::read(dir.join(first.name)).unwrap(), b"first");
        assert_eq!(fs::read(dir.join(second.name)).unwrap(), b"second");
        assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
    }

    #[test]
    fn manual_and_automatic_batches_share_one_deadline_across_members() {
        for (automatic, seconds) in [(false, 900), (true, 300)] {
            let start = Instant::now();
            let batch = InstallBatch::new(automatic);
            assert!(batch.deadline >= start + Duration::from_secs(seconds));
            assert!(batch.remaining().unwrap() <= Duration::from_secs(seconds));
            assert_eq!(batch.deadline, batch.clone().deadline);
        }
    }

    #[test]
    fn shared_deadline_and_cancellation_prevent_commit_and_drop_staged_files() {
        let temp = tempfile::tempdir().unwrap();
        let mut batch = InstallBatch::new(true);
        batch.deadline = Instant::now();
        let next = batch.clone();
        assert_eq!(batch.deadline, next.deadline);
        assert!(next.remaining().is_err());
        let canceled = InstallBatch::new(true);
        canceled.clone().cancel();
        for lease in [next, canceled] {
            let file = NamedTempFile::new_in(temp.path()).unwrap();
            assert!(commit(temp.path(), vec![(&TEST_MEMBERS[0], file)], Some(&lease)).is_err());
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn cancel_interrupts_a_stalled_response_and_removes_the_download() {
        use std::net::TcpListener;
        let temp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut buf = [0; 2048];
            let _ = stream.read(&mut buf).unwrap();
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 200\r\n\r\n").unwrap();
            let _ = stream.read(&mut buf);
        });
        let batch = InstallBatch::new(true);
        let client = Client::builder().no_proxy().build().unwrap();
        let result = download(|_, _, _| batch.cancel(), &client, lookup("sdl").unwrap(),
            temp.path(), &url, "fixture", &batch);
        let error = result.unwrap_err();
        assert!(error.is::<InstallCancelled>());
        assert!(error.to_string().contains("canceled"));
        server.join().unwrap();
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn download_errors_show_a_stable_reason_without_network_details() {
        use std::io::{Error, ErrorKind};
        let tls = Error::other(Error::other("invalid peer certificate: UnknownIssuer"));
        assert_eq!(transfer_problem(&tls), "Certificate verification failed.");
        assert_eq!(transfer_problem(&Error::other("DNS error for private-host")), "DNS lookup failed.");
        assert_eq!(transfer_problem(&Error::from(ErrorKind::TimedOut)), "Connection timed out.");
        assert_eq!(transfer_problem(&Error::other("transport details")), "Network request failed.");
    }

    #[test]
    fn sdl_license_matches_get_runtimes_layout() {
        let temp = tempfile::tempdir().unwrap();
        let sdl = lookup("sdl").unwrap();
        let license = sdl
            .members
            .iter()
            .find(|m| m.in_archive == "LICENSE.txt")
            .unwrap();
        assert_eq!(license.name, "sdl3-license.txt");

        fs::write(temp.path().join("SDL3.dll"), b"placeholder").unwrap();
        fs::write(temp.path().join("LICENSE.txt"), b"unrelated").unwrap();
        assert_eq!(status(temp.path(), sdl).missing, ["sdl3-license.txt"]);
        fs::write(temp.path().join("sdl3-license.txt"), b"placeholder").unwrap();
        let installed = status(temp.path(), sdl);
        assert!(installed.missing.is_empty());
        assert!(installed.mismatched.contains(&"sdl3-license.txt"));
    }

    #[test]
    fn commit_creates_nested_runtime_directories() {
        let temp = tempfile::tempdir().unwrap();
        let member = Member::new(
            "dlssg_sm86/backend/sample.dll",
            "",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        );
        let staged = stage(&b"abc"[..], temp.path(), &member).unwrap();
        commit(temp.path(), vec![(&member, staged)], None).unwrap();
        assert_eq!(
            fs::read(temp.path().join(member.name)).unwrap().as_slice(),
            b"abc"
        );
    }

    #[test]
    fn invalid_runtime_file_never_replaces_an_installed_file() {
        let temp = tempfile::tempdir().unwrap();
        let old = temp.path().join("sample.dll");
        fs::write(&old, "original").unwrap();
        let member = Member::new(
            "sample.dll",
            "",
            "d00b5b0ab29c3ca101b70c3a5ecb3a01b7ef33766a3383a28a18623083e6123e",
        );
        assert!(stage("modified".as_bytes(), temp.path(), &member).is_err());
        assert_eq!(fs::read_to_string(old).unwrap(), "original");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
