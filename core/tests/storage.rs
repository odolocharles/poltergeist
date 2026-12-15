use poltergeist_core::{Application, Store, Workflow};

fn workflow() -> Workflow {
    Workflow {
        id: "workflow-001".into(),
        name: "Website health check".into(),
        description: "Check that a configured website loads".into(),
        enabled: true,
        created_at: "2026-12-15T00:00:00Z".into(),
        updated_at: "2026-12-15T00:00:00Z".into(),
    }
}

#[test]
fn database_initializes_expected_schema() {
    let store = Store::in_memory().unwrap();

    assert_eq!(store.schema_version().unwrap(), 1);
    assert_eq!(store.workflow_count().unwrap(), 0);
}

#[test]
fn workflow_can_be_saved_and_loaded() {
    let store = Store::in_memory().unwrap();
    let expected = workflow();

    store.create_workflow(&expected).unwrap();

    assert_eq!(store.get_workflow("workflow-001").unwrap(), Some(expected));
    assert_eq!(store.workflow_count().unwrap(), 1);
}

#[test]
fn application_can_be_saved_and_loaded() {
    let store = Store::in_memory().unwrap();

    let expected = Application {
        id: "browser-001".into(),
        name: "Firefox".into(),
        executable: "firefox".into(),
        arguments_json: "[]".into(),
        enabled: true,
        created_at: "2026-12-15T00:00:00Z".into(),
    };

    store.create_application(&expected).unwrap();

    assert_eq!(
        store.get_application("browser-001").unwrap(),
        Some(expected)
    );
}

#[test]
fn database_persists_records_after_reopening() {
    let path = std::env::temp_dir().join(format!(
        "poltergeist-storage-test-{}.sqlite3",
        std::process::id()
    ));

    let _ = std::fs::remove_file(&path);

    {
        let store = Store::open(&path).unwrap();
        store.create_workflow(&workflow()).unwrap();
    }

    {
        let store = Store::open(&path).unwrap();

        assert_eq!(store.schema_version().unwrap(), 1);
        assert_eq!(store.workflow_count().unwrap(), 1);
        assert_eq!(
            store.get_workflow("workflow-001").unwrap().unwrap().name,
            "Website health check"
        );
    }

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("sqlite3-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite3-shm"));
}

#[test]
fn duplicate_workflow_ids_are_rejected() {
    let store = Store::in_memory().unwrap();

    store.create_workflow(&workflow()).unwrap();

    assert!(store.create_workflow(&workflow()).is_err());
}
