//! Run alone in a fresh process. Supply an unmodified compute container with
//! no replacement via LARP_TEST_COMPUTE_CONTAINER, and the usual replacement
//! directory via LARP_SHADER_REPLACE. All cache files are test-owned.

use crate::shader_cache as cache;
use std::fs;

#[test]
#[ignore = "requires a D3D12 adapter and a private compute shader fixture"]
fn failed_publication_survives_preparation_and_live_shader_use() {
    let fixture = std::env::var_os("LARP_TEST_COMPUTE_CONTAINER").expect("compute fixture path");
    let bytes = fs::read(fixture).unwrap();
    let hash = blake3::hash(&bytes).to_hex();
    let root = std::env::temp_dir().join(format!("larp-pso-cache-test-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let dir = root.join("shaders");
    cache::use_shader_cache(dir.clone());
    crate::shader_replace::open().unwrap();
    let device = cache::pipeline_host().unwrap();
    assert_eq!(cache::store_failures(), 0);
    assert_eq!(cache::stats(), (0, 0));

    // Force a publication error after opening the cache without changing
    // drive permissions or simulating a translation failure.
    fs::remove_dir(&dir).unwrap();
    fs::File::create_new(&dir).unwrap();
    let prepare = || {
        super::shader_for_preparation(&bytes, &hash[..16], cache::warm_container(&bytes)).unwrap()
    };
    let prepared = prepare();
    device.compute_pipeline(&prepared).unwrap();
    assert_eq!(cache::store_failures(), 1);
    assert_eq!(cache::stats(), (0, 1));

    let live = super::shader("compute", &bytes);
    let expected = prepared.dxil.as_slice();
    assert_eq!(&*live.dxil_bytes(false, false).unwrap(), expected);
    assert_eq!(cache::store_failures(), 2);
    assert_eq!(live.shed_dxil_if_safe(false), None);
    assert_eq!(&*live.dxil_bytes(false, false).unwrap(), expected);
    assert_eq!(cache::stats(), (0, 2));

    fs::remove_file(&dir).unwrap();
    fs::create_dir(&dir).unwrap();
    assert_eq!(prepare().dxil, expected);
    assert_eq!(cache::stats(), (0, 3));
    assert_eq!(live.shed_dxil_if_safe(false), Some(expected.len() as u64));
    assert_eq!(&*live.dxil_bytes(false, false).unwrap(), expected);
    assert_eq!(cache::stats().1, 3);
    assert!(cache::stats().0 >= 1);
    assert_eq!(cache::store_failures(), 2);
    fs::remove_dir_all(root).unwrap();
}
