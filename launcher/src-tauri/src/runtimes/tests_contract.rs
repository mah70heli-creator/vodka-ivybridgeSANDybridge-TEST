use super::*;
use serde_json::{json, to_value};

#[test]
#[cfg(windows)]
fn windows_catalog_is_ordered_and_lookup_accepts_only_exact_package_ids() {
    let expected = [
        ("agility", "D3D12", "archive", "D3D12Core.dll LICENSE.txt"),
        ("sdl", "", "archive", "SDL3.dll sdl3-license.txt"),
        ("dlss", "dlss", "files", "nvngx_dlss.dll"),
        ("dlss-rr", "dlss", "files", "nvngx_dlssd.dll"),
        ("dlss-latewarp", "dlss", "files", "nvngx_latewarp.dll"),
        ("dlss-nr", "dlss", "pinned", "nvngx_dlssnr.dll"),
        (
            "dlss-nr-compat",
            "dlss-nr-compat",
            "pinned",
            "nvngx_dlssnr.dll",
        ),
        (
            "dlss-int8",
            "dlss-int8",
            "pinned",
            "dlssg_sm86.dll dlssg_sm86/backend/sm86_backend.dll dlssg_sm86/kernels/fg_kernels.dll \
          dlssg_sm86/runtime/nvngx_dlssg.dll dlssg_sm86/sr/nvngx_dlss.dll dlssg_sm86/sr/sr_kernels.dll \
          dlssg_sm86/rr/nvngx_dlssd.dll dlssg_sm86/rr/rr_kernels.dll THIRD_PARTY_NOTICES.txt",
        ),
        (
            "fsr",
            "fsr",
            "files",
            "amd_fidelityfx_loader_dx12.dll amd_fidelityfx_upscaler_dx12.dll amd_fidelityfx_framegeneration_dx12.dll",
        ),
        (
            "xess",
            "xess",
            "pinned",
            "libxess.dll libxess_fg.dll libxell.dll LICENSE.txt",
        ),
        (
            "streamline",
            "streamline",
            "pinned",
            "sl.interposer.dll sl.common.dll sl.dlss_g.dll sl.reflex.dll sl.pcl.dll nvngx_dlssg.dll",
        ),
        ("mfg", "mfg", "pinned", "MFGUnlocker.dll"),
    ];
    let temp = tempfile::tempdir().unwrap();
    let missing = list(None);
    assert_eq!(
        to_value(&missing).unwrap(),
        to_value(list(Some(temp.path()))).unwrap()
    );
    assert_eq!(missing.len(), expected.len());
    assert_eq!(PACKAGES.len(), expected.len());
    let valid_hash = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    for (item, (id, folder, policy, names)) in missing.iter().zip(expected) {
        assert_eq!((item.id, item.folder), (id, folder));
        assert_eq!(to_value(item.status).unwrap(), "Missing");
        assert_eq!(item.missing, names.split_whitespace().collect::<Vec<_>>());
        assert!(item.mismatched.is_empty());

        let package = lookup(id).unwrap();
        assert_eq!((package.id, package.folder), (id, folder));
        let (url, source) = match package.source {
            Source::Files { base } => (base, "files"),
            Source::Archive { url, pin: None } => (url, "archive"),
            Source::Archive {
                url,
                pin: Some(pin),
            } => {
                assert!(valid_hash(pin), "{id}");
                (url, "pinned")
            }
        };
        assert!(url.starts_with("https://"));
        assert_eq!(source, policy, "{id}");
        for member in package.members {
            assert!(valid_hash(member.sha256), "{id}/{}", member.name);
            assert_eq!(member.in_archive.is_empty(), policy == "files");
        }
    }
    for id in ["", "all", "SDL", "sdl ", "../sdl", "unknown"] {
        assert!(lookup(id).is_err(), "{id}");
    }
}

#[cfg(windows)]
#[test]
fn nr_packages_are_explicit_only_and_pin_distinct_members() {
    let signed = lookup("dlss-nr").unwrap();
    let compat = lookup("dlss-nr-compat").unwrap();
    assert_eq!(
        signed.members[0].in_archive,
        "OptiScaler/streamline/nvngx_dlssnr.dll"
    );
    assert_eq!(compat.members[0].in_archive, "nvngx_dlssnr.dll");
    assert_ne!(signed.members[0].sha256, compat.members[0].sha256);
    assert!(bulk_packages().any(|p| p.id == "dlss"));
    for package in [signed, compat] {
        assert!(!bulk_packages().any(|p| p.id == package.id));
        assert_eq!(package.download_limit(), 745_405_590);
        assert!(package.members[0].size_limit() >= 276_162_560);
        let temp = tempfile::tempdir().unwrap();
        let (dir, _guard) = prepare_dir(temp.path(), package).unwrap();
        assert!(fs::rename(&dir, temp.path().join("moved")).is_err());
        let error = extract(std::io::Cursor::new(b"changed"), &dir, package, None)
            .err()
            .unwrap();
        assert!(error.to_string().contains("SHA-256 mismatch"));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let fixture = NamedTempFile::new_in(&dir).unwrap();
        commit(&dir, vec![(&package.members[0], fixture)], None).unwrap();
    }
    let int8 = lookup("dlss-int8").unwrap();
    assert_eq!(int8.download_limit(), MAX_DOWNLOAD);
    assert_eq!(int8.members[0].size_limit(), MAX_MEMBER);
}

#[cfg(windows)]
#[test]
fn nr_packages_reject_shared_directories() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    // Exercise directory identity without requiring symlink privileges.
    let alias = Package {
        id: "dlss-nr-compat",
        title: "Fixture",
        detail: "",
        folder: "dlss/.",
        source: NR_ARCHIVE,
        members: lookup("dlss-nr-compat").unwrap().members,
    };
    fs::create_dir(root.join("dlss")).unwrap();
    let error = prepare_dir(root, &alias).unwrap_err();
    assert!(error.to_string().contains("separate runtime directories"));
}

#[cfg(windows)]
#[test]
#[ignore = "set VODKA_TEST_NR_ARCHIVE to the pinned standalone ZIP for an offline extraction check"]
fn nr_archive_installs_only_the_selected_dll() {
    let zip = std::env::var_os("VODKA_TEST_NR_ARCHIVE").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for id in ["dlss-nr", "dlss-nr-compat"] {
        let package = lookup(id).unwrap();
        let (dir, _guard) = prepare_dir(root, package).unwrap();
        let staged = extract(File::open(&zip).unwrap(), &dir, package, None).unwrap();
        commit(&dir, staged, None).unwrap();
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
        assert!(status(root, package).status == State::Verified);
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    assert!(status(root, lookup("dlss-nr").unwrap()).status == State::Verified);
}

#[test]
fn missing_takes_precedence_over_mismatched_and_only_matching_content_is_verified() {
    const HASH: &str = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
    const MEMBERS: &[Member] = &[
        Member::new("a.dll", "", HASH),
        Member::new("b.dll", "", HASH),
    ];
    let package = Package {
        id: "test",
        title: "Fixture",
        detail: "Test files",
        folder: "runtime",
        source: Source::Files { base: "" },
        members: MEMBERS,
    };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dir = root.join("runtime");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a.dll"), "wrong").unwrap();
    let read = || to_value(status(root, &package)).unwrap();
    assert_eq!(
        read(),
        json!({
            "id": "test", "title": "Fixture", "detail": "Test files", "folder": "runtime",
            "status": "Missing", "missing": ["b.dll"], "mismatched": ["a.dll"]
        })
    );
    fs::write(dir.join("b.dll"), "abc").unwrap();
    let installed = read();
    assert_eq!(installed["status"], "Installed");
    assert_eq!(installed["missing"], json!([]));
    assert_eq!(installed["mismatched"], json!(["a.dll"]));
    fs::write(dir.join("a.dll"), "abc").unwrap();
    let verified = read();
    assert_eq!(verified["status"], "Verified");
    assert_eq!(verified["mismatched"], json!([]));
}

#[test]
fn only_an_explicit_install_repairs_a_mismatched_package() {
    for (state, explicit, bulk) in [
        (State::Missing, true, true),
        (State::Installed, true, false),
        (State::Verified, false, false),
    ] {
        assert_eq!(state.needs_explicit_install(), explicit);
        assert_eq!(state.needs_bulk_install(), bulk);
    }
}

#[test]
fn runtime_progress_payload() {
    for total in [None, Some(300)] {
        let progress = Progress {
            id: "agility",
            message: "Verifying archive files",
            bytes: 200,
            total,
        };
        assert_eq!(
            to_value(progress).unwrap(),
            json!({
                "id": "agility", "message": "Verifying archive files", "bytes": 200, "total": total
            })
        );
    }
}

#[cfg(target_os="linux")]
#[test]
fn linux_runtime_catalog_and_direct_lookup_exclude_agility(){
 assert!(lookup("agility").is_err());
 assert!(!list(None).iter().any(|p|p.id=="agility"));
 assert!(lookup("sdl").is_ok());
}

#[test]
fn folder_actions_resolve_only_known_components_within_the_install() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    assert_eq!(component_dir(root, None).unwrap(), root);
    assert_eq!(component_dir(root, Some("sdl")).unwrap(), root);
    assert_eq!(component_dir(root, Some("dlss")).unwrap(), root);
    assert!(component_dir(root, Some("../data")).is_err());
    fs::create_dir(root.join("dlss")).unwrap();
    assert_eq!(component_dir(root, Some("dlss")).unwrap(), root.join("dlss"));
    #[cfg(target_os = "linux")]
    {
        let other = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(other.path(), root.join("fsr")).unwrap();
        assert!(component_dir(root, Some("fsr")).is_err());
        assert!(component_dir(root, Some("agility")).is_err());
    }
}
