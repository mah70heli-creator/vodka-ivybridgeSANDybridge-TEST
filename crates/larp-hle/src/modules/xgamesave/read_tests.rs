use std::ptr::null;

use super::*;
use legacy_tests::Fixture;

#[test]
fn blob_sizes_cannot_wrap_at_four_gib() {
    let max = u64::from(u32::MAX);
    assert_eq!(blob_size(0), Ok(0));
    assert_eq!(blob_size(max), Ok(u32::MAX));
    for len in [max + 1, max + 2, u64::MAX] {
        assert_eq!(blob_size(len), Err(NO_ACCESS));
    }
}

#[test]
fn read_requires_the_size_seen_during_discovery() {
    let fixture = Fixture::new();
    let path = fixture.0.join("payload");
    std::fs::write(&path, b"abc").unwrap();
    let expected = path.metadata().unwrap().len();
    assert_eq!(read_payload(&path, expected).unwrap(), b"abc");
    std::fs::write(&path, b"abcd").unwrap();
    assert_eq!(read_payload(&path, expected), Err(NO_ACCESS));
    std::fs::write(&path, b"ab").unwrap();
    assert_eq!(read_payload(&path, expected), Err(NO_ACCESS));
    assert_eq!(read_payload(&path, 0), Err(NO_ACCESS));
    std::fs::write(&path, b"").unwrap();
    assert_eq!(read_payload(&path, 0).unwrap(), b"");
    assert_eq!(read_payload(&path, 1 << 32), Err(NO_ACCESS));
}

extern "system" fn record(info: *const BlobInfo, context: *mut c_void) -> bool {
    // SAFETY: report_blobs passes a live record and our exclusive output vector.
    unsafe { (*context.cast::<Vec<u32>>()).push((*info).size) };
    true
}

#[test]
fn oversized_match_fails_before_callbacks_but_other_prefixes_work() {
    let version = || Version {
        dir: PathBuf::new(),
        highest: 1,
        name: "slot".into(),
        display: String::new(),
        blobs: vec!["ok-a".into(), "large".into(), "ok-b".into()],
        blob_sizes: vec![3, 1 << 32, 0],
    };
    let mut sizes = Vec::<u32>::new();
    let context = (&raw mut sizes).cast();
    assert_eq!(report_blobs(version(), "", context, record), NO_ACCESS);
    assert!(sizes.is_empty());
    assert_eq!(report_blobs(version(), "ok-", context, record), S_OK);
    assert_eq!(sizes, [3, 0]);
}

#[test]
fn oversized_duplicate_fails_enumeration_and_read_all() {
    let fixture = Fixture::new();
    let dir = container_dir(&fixture.0, "slot");
    commit(
        &dir,
        1,
        "slot",
        "",
        &[("a", Source::Data(b"abc")), ("a", Source::Data(b"d"))],
    )
    .unwrap();
    let mut version = current(&dir).unwrap().unwrap();
    // Simulate the discovered length without creating a 4 GiB file.
    version.blob_sizes[1] = 1 << 32;
    assert_eq!(read_version(&version, None), Err(NO_ACCESS));
    assert_eq!(
        read_version(&version, Some(vec!["a".into()])).unwrap(),
        [("a".to_owned(), b"abc".to_vec())]
    );
    let mut sizes = Vec::<u32>::new();
    let context = (&raw mut sizes).cast();
    assert_eq!(report_blobs(version, "", context, record), NO_ACCESS);
    assert!(sizes.is_empty());
}

#[test]
fn sync_and_async_read_all_keep_duplicate_entries_in_manifest_order() {
    let fixture = Fixture::new();
    let slot = Provider {
        root: fixture.0.clone(),
    }
    .container("slot");
    commit(
        &slot.dir,
        1,
        "slot",
        "",
        &[
            ("z", Source::Data(b"abc")),
            ("a", Source::Data(b"x")),
            ("z", Source::Data(b"yz")),
        ],
    )
    .unwrap();
    let mut sizes = Vec::<u32>::new();
    let context = (&raw mut sizes).cast();
    assert_eq!(
        enumerate_blobs(null(), &slot, null(), context, Some(record)),
        S_OK
    );
    assert_eq!(sizes, [3, 1, 2]);

    for asynchronous in [false, true] {
        let mut count = 0;
        let mut bytes = [0xcc; 3 * BLOB + 12];
        let out = bytes.as_mut_ptr();
        let hr = if asynchronous {
            let mut block = async_tests::block();
            assert_eq!(read_async(null(), &slot, null(), 0, &mut block), S_OK);
            read_result(null(), &mut block, bytes.len(), out, &mut count)
        } else {
            read_blobs(null(), &slot, null(), &mut count, bytes.len(), out)
        };
        assert_eq!(hr, S_OK);
        assert_eq!(count, 3);
        assert_eq!(&bytes[3 * BLOB..], b"z\0abca\0xz\0yz");
        for (header, size) in bytes.chunks_exact(BLOB).zip(&sizes) {
            assert_eq!(header[8..12], size.to_le_bytes());
        }
    }

    let names = vec!["a".into(), "z".into(), "z".into()];
    assert_eq!(
        read(&slot, Some(names)).unwrap(),
        [
            ("a".to_owned(), b"x".to_vec()),
            ("z".to_owned(), b"abc".to_vec()),
            ("z".to_owned(), b"abc".to_vec()),
        ]
    );
}

#[test]
fn sync_and_async_reads_preserve_pointers_and_small_buffer_retries() {
    let fixture = Fixture::new();
    let slot = Provider {
        root: fixture.0.clone(),
    }
    .container("slot");
    commit(
        &slot.dir,
        1,
        "slot",
        "",
        &[("a", Source::Data(b"abc")), ("b", Source::Data(b""))],
    )
    .unwrap();

    let mut block = async_tests::block();
    assert_eq!(read_async(null(), &slot, null(), 0, &mut block), S_OK);
    let mut used = 0;
    assert_eq!(xasync::XAsyncGetResultSize(&mut block, &mut used), S_OK);
    assert_eq!(used, 55);
    for asynchronous in [false, true] {
        let mut bytes = [0xcc; 55];
        let out = bytes.as_mut_ptr();
        let mut count = 0;
        let mut fetch = |size, count: &mut u32| {
            if asynchronous {
                read_result(null(), &mut block, size, out, count)
            } else {
                read_blobs(null(), &slot, null(), count, size, out)
            }
        };
        assert_eq!(fetch(used - 1, &mut count), BUFFER_TOO_SMALL);
        assert_eq!(bytes, [0xcc; 55]);
        assert_eq!(count, 0);
        assert_eq!(fetch(used, &mut count), S_OK);
        assert_eq!(count, 2);
        assert_eq!(&bytes[48..], b"a\0abcb\0");
        for (i, name, len, data) in [(0, 48, 3u32, 50), (1, 53, 0, 55)] {
            let record = &bytes[i * BLOB..][..BLOB];
            assert_eq!(record[..8], (out as usize + name).to_le_bytes());
            assert_eq!(record[8..12], len.to_le_bytes());
            assert_eq!(record[16..], (out as usize + data).to_le_bytes());
        }
    }
}

#[test]
fn failed_batch_leaves_the_output_untouched_and_reports_async_failure_on_completion() {
    let fixture = Fixture::new();
    let slot = Provider {
        root: fixture.0.clone(),
    }
    .container("slot");
    commit(&slot.dir, 1, "slot", "", &[("a", Source::Data(b"abc"))]).unwrap();
    let names = [c"a".as_ptr(), c"missing".as_ptr()];
    let mut count = 2;
    let mut bytes = [0xcc; 64];
    let out = bytes.as_mut_ptr();
    assert_eq!(
        read_blobs(null(), &slot, names.as_ptr(), &mut count, bytes.len(), out),
        BLOB_NOT_FOUND
    );
    assert_eq!(count, 2);
    assert_eq!(bytes, [0xcc; 64]);

    let mut block = async_tests::block();
    assert_eq!(read_async(null(), &slot, names.as_ptr(), count, &mut block), S_OK);
    assert_eq!(xasync::XAsyncGetStatus(&mut block, false), BLOB_NOT_FOUND);
    assert_eq!(
        read_result(null(), &mut block, bytes.len(), out, &mut count),
        BLOB_NOT_FOUND
    );
    assert_eq!(count, 2);
    assert_eq!(bytes, [0xcc; 64]);
}
