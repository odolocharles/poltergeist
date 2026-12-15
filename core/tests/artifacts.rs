use poltergeist_core::ArtifactStore;

fn test_directory(label: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "poltergeist-artifacts-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&path);
    path
}

#[test]
fn artifact_round_trip_preserves_data() {
    let root = test_directory("round-trip");
    let store = ArtifactStore::new(&root).unwrap();
    let original = b"Poltergeist local compressed artifact data ".repeat(500);

    let info = store.write("execution-001", &original).unwrap();

    assert_eq!(info.id, "execution-001");
    assert_eq!(info.original_size, original.len() as u64);
    assert!(info.compressed_size > 0);
    assert_eq!(store.read("execution-001").unwrap(), original);

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn artifact_store_reports_usage() {
    let root = test_directory("usage");
    let store = ArtifactStore::new(&root).unwrap();

    let first = vec![b'a'; 10_000];
    let second = vec![b'b'; 5_000];

    let first_info = store.write("first", &first).unwrap();
    let second_info = store.write("second", &second).unwrap();
    let usage = store.usage().unwrap();

    assert_eq!(usage.artifact_count, 2);
    assert_eq!(usage.total_original_bytes, 15_000);
    assert_eq!(
        usage.total_compressed_bytes,
        first_info.compressed_size + second_info.compressed_size
    );
    assert!(usage.total_compressed_bytes < usage.total_original_bytes);

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn artifact_ids_cannot_escape_the_storage_directory() {
    let root = test_directory("safe-id");
    let store = ArtifactStore::new(&root).unwrap();

    assert!(store.write("../outside", b"data").is_err());
    assert!(store.write("", b"data").is_err());
    assert!(store.write("folder/name", b"data").is_err());

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn existing_artifacts_are_not_overwritten() {
    let root = test_directory("no-overwrite");
    let store = ArtifactStore::new(&root).unwrap();

    store.write("fixed-id", b"original").unwrap();
    assert!(store.write("fixed-id", b"replacement").is_err());
    assert_eq!(store.read("fixed-id").unwrap(), b"original");

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn artifact_corruption_is_detected() {
    let root = test_directory("corruption");
    let store = ArtifactStore::new(&root).unwrap();

    store.write("corrupt-me", b"important data").unwrap();

    let path = root.join("corrupt-me.pga");
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(path, bytes).unwrap();

    assert!(store.read("corrupt-me").is_err());

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn artifact_can_be_deleted() {
    let root = test_directory("delete");
    let store = ArtifactStore::new(&root).unwrap();

    store.write("delete-me", b"temporary").unwrap();

    assert!(store.delete("delete-me").unwrap());
    assert!(!store.delete("delete-me").unwrap());
    assert_eq!(store.usage().unwrap().artifact_count, 0);

    std::fs::remove_dir_all(root).unwrap();
}
