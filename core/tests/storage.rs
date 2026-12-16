use poltergeist_core::{
    Application, ApplicationActivity, Store, WebsiteAutomationTarget, Workflow,
};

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

    assert_eq!(store.schema_version().unwrap(), 6);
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

        assert_eq!(store.schema_version().unwrap(), 6);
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

#[test]
fn applications_can_be_listed_updated_and_deleted() {
    let store = Store::in_memory().unwrap();

    let mut expected = Application {
        id: "browser-001".into(),
        name: "Firefox".into(),
        executable: "firefox".into(),
        arguments_json: "[]".into(),
        enabled: true,
        created_at: "2026-12-15T00:00:00Z".into(),
    };

    store.create_application(&expected).unwrap();

    assert_eq!(store.list_applications().unwrap(), vec![expected.clone()]);

    expected.name = "Firefox Developer Edition".into();
    expected.executable = "firefox-developer-edition".into();
    expected.arguments_json = r#"["--new-window"]"#.into();
    expected.enabled = false;

    assert!(store.update_application(&expected).unwrap());

    let saved = store.get_application("browser-001").unwrap().unwrap();
    assert_eq!(saved, expected);
    assert_eq!(saved.created_at, "2026-12-15T00:00:00Z");

    assert!(!store
        .update_application(&Application {
            id: "missing".into(),
            name: "Missing".into(),
            executable: "missing".into(),
            arguments_json: "[]".into(),
            enabled: true,
            created_at: "2026-12-15T00:00:00Z".into(),
        })
        .unwrap());

    assert!(store.delete_application("browser-001").unwrap());
    assert!(!store.delete_application("browser-001").unwrap());
    assert!(store.list_applications().unwrap().is_empty());
}

#[test]
fn workflows_can_be_listed_updated_and_deleted() {
    let store = Store::in_memory().unwrap();
    let mut expected = workflow();

    store.create_workflow(&expected).unwrap();
    assert_eq!(store.list_workflows().unwrap(), vec![expected.clone()]);

    expected.name = "Updated website check".into();
    expected.description = "Verify the configured page and expected content".into();
    expected.enabled = false;
    expected.updated_at = "2026-12-16T00:00:00Z".into();

    assert!(store.update_workflow(&expected).unwrap());
    assert_eq!(store.get_workflow(&expected.id).unwrap(), Some(expected));

    let mut missing = workflow();
    missing.id = "missing-workflow".into();
    assert!(!store.update_workflow(&missing).unwrap());

    assert!(store.delete_workflow("workflow-001").unwrap());
    assert!(!store.delete_workflow("workflow-001").unwrap());
    assert!(store.list_workflows().unwrap().is_empty());
    assert_eq!(store.workflow_count().unwrap(), 0);
}

#[test]
fn workflow_steps_are_ordered_and_cascade_on_workflow_deletion() {
    let store = Store::in_memory().unwrap();
    store.create_workflow(&workflow()).unwrap();

    let later_step = poltergeist_core::WorkflowStep {
        id: "step-002".into(),
        workflow_id: "workflow-001".into(),
        position: 2,
        action_type: "verify_text".into(),
        parameters_json: r#"{"text":"Welcome"}"#.into(),
        created_at: "2026-12-15T00:02:00Z".into(),
    };

    let first_step = poltergeist_core::WorkflowStep {
        id: "step-001".into(),
        workflow_id: "workflow-001".into(),
        position: 1,
        action_type: "navigate".into(),
        parameters_json: r#"{"url":"https://example.com"}"#.into(),
        created_at: "2026-12-15T00:01:00Z".into(),
    };

    store.create_workflow_step(&later_step).unwrap();
    store.create_workflow_step(&first_step).unwrap();

    assert_eq!(
        store.list_workflow_steps("workflow-001").unwrap(),
        vec![first_step, later_step]
    );

    assert!(store.delete_workflow_step("step-001").unwrap());
    assert!(!store.delete_workflow_step("step-001").unwrap());
    assert_eq!(store.list_workflow_steps("workflow-001").unwrap().len(), 1);

    assert!(store.delete_workflow("workflow-001").unwrap());
    assert!(store
        .list_workflow_steps("workflow-001")
        .unwrap()
        .is_empty());
}

#[test]
fn workflow_steps_require_an_existing_workflow() {
    let store = Store::in_memory().unwrap();

    let step = poltergeist_core::WorkflowStep {
        id: "orphan-step".into(),
        workflow_id: "missing-workflow".into(),
        position: 1,
        action_type: "navigate".into(),
        parameters_json: "{}".into(),
        created_at: "2026-12-15T00:00:00Z".into(),
    };

    assert!(store.create_workflow_step(&step).is_err());
}

#[test]
fn workflow_step_positions_must_be_unique_per_workflow() {
    let store = Store::in_memory().unwrap();
    store.create_workflow(&workflow()).unwrap();

    let first = poltergeist_core::WorkflowStep {
        id: "step-a".into(),
        workflow_id: "workflow-001".into(),
        position: 1,
        action_type: "navigate".into(),
        parameters_json: "{}".into(),
        created_at: "2026-12-15T00:00:00Z".into(),
    };

    let mut duplicate_position = first.clone();
    duplicate_position.id = "step-b".into();

    store.create_workflow_step(&first).unwrap();
    assert!(store.create_workflow_step(&duplicate_position).is_err());
}

fn sample_schedule() -> poltergeist_core::Schedule {
    poltergeist_core::Schedule {
        id: "schedule-001".into(),
        workflow_id: "workflow-001".into(),
        interval_seconds: 600,
        enabled: true,
        next_run_at: Some("2026-12-16T10:00:00Z".into()),
        created_at: "2026-12-15T00:00:00Z".into(),
    }
}

fn sample_monitoring_target() -> poltergeist_core::MonitoringTarget {
    poltergeist_core::MonitoringTarget {
        id: "monitor-001".into(),
        name: "Example website".into(),
        url: "https://example.com".into(),
        check_interval_seconds: 300,
        enabled: true,
        expected_state_json: r#"{"status":"online"}"#.into(),
        created_at: "2026-12-15T00:00:00Z".into(),
    }
}

#[test]
fn schedules_can_be_created_retrieved_listed_updated_and_deleted() {
    let store = Store::in_memory().unwrap();
    store.create_workflow(&workflow()).unwrap();

    let mut expected = sample_schedule();
    store.create_schedule(&expected).unwrap();

    assert_eq!(
        store.get_schedule(&expected.id).unwrap(),
        Some(expected.clone())
    );
    assert_eq!(store.list_schedules(false).unwrap(), vec![expected.clone()]);
    assert_eq!(store.list_schedules(true).unwrap(), vec![expected.clone()]);

    expected.interval_seconds = 900;
    expected.enabled = false;
    expected.next_run_at = None;

    assert!(store.update_schedule(&expected).unwrap());
    assert_eq!(store.get_schedule(&expected.id).unwrap(), Some(expected));
    assert!(store.list_schedules(true).unwrap().is_empty());
    assert_eq!(store.list_schedules(false).unwrap().len(), 1);

    assert!(!store.delete_schedule("missing-schedule").unwrap());
    assert!(store.delete_schedule("schedule-001").unwrap());
    assert!(!store.delete_schedule("schedule-001").unwrap());
    assert!(store.list_schedules(false).unwrap().is_empty());
}

#[test]
fn schedules_require_an_existing_workflow_and_cascade_on_delete() {
    let store = Store::in_memory().unwrap();

    assert!(store.create_schedule(&sample_schedule()).is_err());

    store.create_workflow(&workflow()).unwrap();
    store.create_schedule(&sample_schedule()).unwrap();

    assert!(store.delete_workflow("workflow-001").unwrap());
    assert_eq!(store.get_schedule("schedule-001").unwrap(), None);
}

#[test]
fn monitoring_targets_can_be_created_retrieved_listed_updated_and_deleted() {
    let store = Store::in_memory().unwrap();

    let mut expected = sample_monitoring_target();
    store.create_monitoring_target(&expected).unwrap();

    assert_eq!(
        store.get_monitoring_target(&expected.id).unwrap(),
        Some(expected.clone())
    );
    assert_eq!(
        store.list_monitoring_targets(false).unwrap(),
        vec![expected.clone()]
    );
    assert_eq!(
        store.list_monitoring_targets(true).unwrap(),
        vec![expected.clone()]
    );

    expected.name = "Updated website".into();
    expected.url = "https://example.org/status".into();
    expected.check_interval_seconds = 120;
    expected.enabled = false;
    expected.expected_state_json = r#"{"status":"online","contains":"Welcome"}"#.into();

    assert!(store.update_monitoring_target(&expected).unwrap());
    assert_eq!(
        store.get_monitoring_target(&expected.id).unwrap(),
        Some(expected)
    );
    assert!(store.list_monitoring_targets(true).unwrap().is_empty());
    assert_eq!(store.list_monitoring_targets(false).unwrap().len(), 1);

    assert!(!store.delete_monitoring_target("missing-monitor").unwrap());
    assert!(store.delete_monitoring_target("monitor-001").unwrap());
    assert!(!store.delete_monitoring_target("monitor-001").unwrap());
    assert!(store.list_monitoring_targets(false).unwrap().is_empty());
}

#[test]
fn duplicate_schedule_and_monitoring_ids_are_rejected() {
    let store = Store::in_memory().unwrap();
    store.create_workflow(&workflow()).unwrap();

    let schedule = sample_schedule();
    store.create_schedule(&schedule).unwrap();
    assert!(store.create_schedule(&schedule).is_err());

    let target = sample_monitoring_target();
    store.create_monitoring_target(&target).unwrap();
    assert!(store.create_monitoring_target(&target).is_err());
}

fn sample_permission() -> poltergeist_core::Permission {
    poltergeist_core::Permission {
        id: "permission-001".into(),
        resource_type: "application".into(),
        resource_id: "browser-001".into(),
        capability: "launch".into(),
        granted: true,
        updated_at: "2026-12-15T00:00:00Z".into(),
    }
}

fn sample_execution_record() -> poltergeist_core::ExecutionRecord {
    poltergeist_core::ExecutionRecord {
        id: "execution-001".into(),
        workflow_id: Some("workflow-001".into()),
        status: "running".into(),
        started_at: "2026-12-15T10:00:00Z".into(),
        finished_at: None,
        result_json: "{}".into(),
    }
}

#[test]
fn permissions_can_be_created_retrieved_listed_updated_and_deleted() {
    let store = Store::in_memory().unwrap();
    let mut expected = sample_permission();

    store.set_permission(&expected).unwrap();

    assert_eq!(
        store
            .get_permission("application", "browser-001", "launch")
            .unwrap(),
        Some(expected.clone())
    );
    assert_eq!(store.list_permissions().unwrap(), vec![expected.clone()]);

    // Setting the same resource/capability key updates the grant rather
    // than creating a second permission record.
    expected.id = "permission-replacement-id".into();
    expected.granted = false;
    expected.updated_at = "2026-12-16T00:00:00Z".into();

    store.set_permission(&expected).unwrap();

    let saved = store
        .get_permission("application", "browser-001", "launch")
        .unwrap()
        .unwrap();

    assert_eq!(saved.id, "permission-001");
    assert!(!saved.granted);
    assert_eq!(saved.updated_at, "2026-12-16T00:00:00Z");
    assert_eq!(store.list_permissions().unwrap().len(), 1);

    assert_eq!(
        store
            .get_permission("application", "missing", "launch")
            .unwrap(),
        None
    );

    assert!(!store.delete_permission("missing-permission").unwrap());
    assert!(store.delete_permission("permission-001").unwrap());
    assert!(!store.delete_permission("permission-001").unwrap());
    assert!(store.list_permissions().unwrap().is_empty());
}

#[test]
fn permissions_are_unique_per_resource_and_capability() {
    let store = Store::in_memory().unwrap();

    let first = sample_permission();
    store.set_permission(&first).unwrap();

    let mut different_capability = first.clone();
    different_capability.id = "permission-002".into();
    different_capability.capability = "close".into();

    let mut different_resource = first.clone();
    different_resource.id = "permission-003".into();
    different_resource.resource_id = "browser-002".into();

    store.set_permission(&different_capability).unwrap();
    store.set_permission(&different_resource).unwrap();

    assert_eq!(store.list_permissions().unwrap().len(), 3);
}

#[test]
fn execution_completion_rejects_empty_status_and_timestamp() {
    let store = Store::in_memory().unwrap();
    store.create_workflow(&workflow()).unwrap();

    let record = sample_execution_record();
    store.create_execution_record(&record).unwrap();

    assert!(store
        .finish_execution("execution-001", "   ", "2026-12-15T10:00:05Z", "{}")
        .is_err());

    assert!(store
        .finish_execution("execution-001", "success", "   ", "{}")
        .is_err());

    let unchanged = store
        .get_execution_record("execution-001")
        .unwrap()
        .unwrap();

    assert_eq!(unchanged.status, "running");
    assert_eq!(unchanged.finished_at, None);
    assert_eq!(unchanged.result_json, "{}");
}

#[test]
fn execution_records_can_be_created_retrieved_listed_and_finished_once() {
    let store = Store::in_memory().unwrap();
    store.create_workflow(&workflow()).unwrap();

    let expected = sample_execution_record();
    store.create_execution_record(&expected).unwrap();

    assert_eq!(
        store.get_execution_record(&expected.id).unwrap(),
        Some(expected.clone())
    );
    assert_eq!(
        store.list_execution_records(10).unwrap(),
        vec![expected.clone()]
    );

    assert!(store
        .finish_execution(
            "execution-001",
            "success",
            "2026-12-15T10:00:05Z",
            r#"{"verified":true}"#
        )
        .unwrap());

    let finished = store
        .get_execution_record("execution-001")
        .unwrap()
        .unwrap();
    assert_eq!(finished.status, "success");
    assert_eq!(
        finished.finished_at.as_deref(),
        Some("2026-12-15T10:00:05Z")
    );
    assert_eq!(finished.result_json, r#"{"verified":true}"#);
    assert_eq!(finished.started_at, expected.started_at);

    assert!(!store
        .finish_execution(
            "execution-001",
            "failed",
            "2026-12-15T10:00:06Z",
            r#"{"error":"late update"}"#
        )
        .unwrap());

    assert!(!store
        .finish_execution("missing-execution", "success", "2026-12-15T10:00:05Z", "{}")
        .unwrap());

    assert_eq!(store.list_execution_records(0).unwrap().len(), 0);
}

#[test]
fn execution_records_are_retained_when_workflow_is_deleted() {
    let store = Store::in_memory().unwrap();
    store.create_workflow(&workflow()).unwrap();
    store
        .create_execution_record(&sample_execution_record())
        .unwrap();

    assert!(store.delete_workflow("workflow-001").unwrap());

    let saved = store
        .get_execution_record("execution-001")
        .unwrap()
        .unwrap();

    assert_eq!(saved.workflow_id, None);
    assert_eq!(saved.status, "running");
    assert_eq!(store.list_execution_records(10).unwrap().len(), 1);
}

#[test]
fn execution_records_reject_unknown_workflow_ids() {
    let store = Store::in_memory().unwrap();

    let mut record = sample_execution_record();
    record.workflow_id = Some("missing-workflow".into());

    assert!(store.create_execution_record(&record).is_err());
}

#[test]
fn large_execution_results_are_compressed_and_transparently_loaded() {
    let store = Store::in_memory().unwrap();
    store.create_workflow(&workflow()).unwrap();

    let expected = sample_execution_record();
    store.create_execution_record(&expected).unwrap();

    let result = format!(r#"{{"payload":"{}"}}"#, "x".repeat(12_000));

    assert!(store
        .finish_execution(&expected.id, "success", "2026-12-15T10:00:05Z", &result)
        .unwrap());

    let loaded = store.get_execution_record(&expected.id).unwrap().unwrap();
    assert_eq!(loaded.result_json, result);

    let listed = store.list_execution_records(10).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].result_json, result);
}

#[test]
fn version_one_database_migrates_without_losing_execution_records() {
    let path = std::env::temp_dir().join(format!(
        "poltergeist-v1-migration-{}.sqlite3",
        std::process::id()
    ));
    let artifact_path = path.with_extension("artifacts");

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&artifact_path);

    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "
                CREATE TABLE execution_history (
                    id TEXT PRIMARY KEY NOT NULL,
                    workflow_id TEXT,
                    status TEXT NOT NULL,
                    started_at TEXT NOT NULL,
                    finished_at TEXT,
                    result_json TEXT NOT NULL DEFAULT '{}'
                );

                INSERT INTO execution_history
                    (id, workflow_id, status, started_at, finished_at, result_json)
                VALUES
                    ('legacy-execution', NULL, 'success',
                     '2026-12-14T10:00:00Z',
                     '2026-12-14T10:00:05Z',
                     '{\"legacy\":true}');

                PRAGMA user_version = 1;
                ",
            )
            .unwrap();
    }

    {
        let store = Store::open(&path).unwrap();

        assert_eq!(store.schema_version().unwrap(), 6);

        let legacy = store
            .get_execution_record("legacy-execution")
            .unwrap()
            .unwrap();

        assert_eq!(legacy.status, "success");
        assert_eq!(legacy.result_json, r#"{"legacy":true}"#);
    }

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("sqlite3-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite3-shm"));
    let _ = std::fs::remove_dir_all(artifact_path);
}

#[test]
fn storage_cleanup_dry_run_does_not_delete_artifacts_or_change_history() {
    let store = Store::in_memory().unwrap();
    store.create_workflow(&workflow()).unwrap();

    let mut record = sample_execution_record();
    record.id = "old-execution".into();
    store.create_execution_record(&record).unwrap();

    let result = format!(r#"{{"payload":"{}"}}"#, "z".repeat(12_000));
    assert!(store
        .finish_execution("old-execution", "success", "2000-01-01T00:00:00Z", &result)
        .unwrap());

    let preview = store.cleanup_artifacts(30, true).unwrap();

    assert_eq!(preview.expired_artifacts, 1);
    assert_eq!(preview.removed_artifacts, 0);
    assert!(preview.reclaimable_bytes > 0);

    let loaded = store
        .get_execution_record("old-execution")
        .unwrap()
        .unwrap();
    assert_eq!(loaded.result_json, result);
    assert_eq!(store.storage_usage().unwrap().artifact_count, 1);
}

#[test]
fn storage_cleanup_expires_payload_but_preserves_execution_history() {
    let store = Store::in_memory().unwrap();
    store.create_workflow(&workflow()).unwrap();

    let mut record = sample_execution_record();
    record.id = "old-execution".into();
    store.create_execution_record(&record).unwrap();

    let result = format!(r#"{{"payload":"{}"}}"#, "y".repeat(12_000));
    assert!(store
        .finish_execution("old-execution", "success", "2000-01-01T00:00:00Z", &result)
        .unwrap());

    let cleaned = store.cleanup_artifacts(30, false).unwrap();

    assert_eq!(cleaned.expired_artifacts, 1);
    assert_eq!(cleaned.removed_artifacts, 1);
    assert_eq!(store.storage_usage().unwrap().artifact_count, 0);

    let history = store
        .get_execution_record("old-execution")
        .unwrap()
        .unwrap();
    assert_eq!(history.status, "success");
    assert_eq!(history.result_json, r#"{"_artifact_expired":true}"#);
}

#[test]
fn storage_cleanup_removes_orphaned_artifact_files() {
    let store = Store::in_memory().unwrap();

    // An artifact with no execution_artifacts database reference is an orphan.
    let root = std::env::temp_dir().join(format!(
        "poltergeist-memory-artifacts-{}-0",
        std::process::id()
    ));

    // Use the public in-memory store inventory for the report. The artifact
    // directory is isolated per store; create a separate persistent store
    // below so its artifact directory is known and stable.
    drop(store);

    let db_path = std::env::temp_dir().join(format!(
        "poltergeist-orphan-cleanup-{}.sqlite3",
        std::process::id()
    ));
    let artifact_root = db_path.with_extension("artifacts");
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_dir_all(&artifact_root);

    {
        let persistent = Store::open(&db_path).unwrap();
        let artifacts = poltergeist_core::ArtifactStore::new(&artifact_root).unwrap();
        artifacts
            .write("unreferenced-file", b"orphan data")
            .unwrap();

        let preview = persistent.cleanup_artifacts(0, true).unwrap();
        assert_eq!(preview.orphaned_artifacts, 1);
        assert_eq!(preview.removed_artifacts, 0);

        let cleaned = persistent.cleanup_artifacts(0, false).unwrap();
        assert_eq!(cleaned.orphaned_artifacts, 1);
        assert_eq!(cleaned.removed_artifacts, 1);
        assert_eq!(persistent.storage_usage().unwrap().artifact_count, 0);
    }

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("sqlite3-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("sqlite3-shm"));
    let _ = std::fs::remove_dir_all(artifact_root);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn storage_settings_default_to_safe_values() {
    let store = Store::in_memory().unwrap();

    assert_eq!(
        store.get_storage_settings().unwrap(),
        poltergeist_core::StorageSettings::default()
    );
}

#[test]
fn storage_settings_can_be_updated_and_persisted() {
    let path = std::env::temp_dir().join(format!(
        "poltergeist-settings-persistence-{}.sqlite3",
        std::process::id()
    ));
    let artifact_path = path.with_extension("artifacts");

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&artifact_path);

    let expected = poltergeist_core::StorageSettings {
        retention_days: 14,
        max_storage_bytes: 512 * 1024 * 1024,
    };

    {
        let store = Store::open(&path).unwrap();
        store.update_storage_settings(&expected).unwrap();
        assert_eq!(store.get_storage_settings().unwrap(), expected);
    }

    {
        let store = Store::open(&path).unwrap();
        assert_eq!(store.get_storage_settings().unwrap(), expected);
        assert_eq!(store.schema_version().unwrap(), 6);
    }

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("sqlite3-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite3-shm"));
    let _ = std::fs::remove_dir_all(artifact_path);
}

#[test]
fn zero_storage_budget_means_unlimited() {
    let store = Store::in_memory().unwrap();

    store
        .update_storage_settings(&poltergeist_core::StorageSettings {
            retention_days: 0,
            max_storage_bytes: 0,
        })
        .unwrap();

    let status = store.storage_budget_status().unwrap();
    assert_eq!(status.max_storage_bytes, 0);
    assert_eq!(status.over_budget_bytes, 0);
}

#[test]
fn storage_budget_status_reports_over_budget_bytes() {
    let path = std::env::temp_dir().join(format!(
        "poltergeist-budget-test-{}.sqlite3",
        std::process::id()
    ));
    let artifact_path = path.with_extension("artifacts");

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&artifact_path);

    {
        let store = Store::open(&path).unwrap();
        let artifacts = poltergeist_core::ArtifactStore::new(&artifact_path).unwrap();

        artifacts
            .write("budget-test-artifact", b"some artifact data")
            .unwrap();

        store
            .update_storage_settings(&poltergeist_core::StorageSettings {
                retention_days: 30,
                max_storage_bytes: 1,
            })
            .unwrap();

        let status = store.storage_budget_status().unwrap();
        assert!(status.used_bytes > 0);
        assert_eq!(status.max_storage_bytes, 1);
        assert_eq!(status.over_budget_bytes, status.used_bytes - 1);

        artifacts.delete("budget-test-artifact").unwrap();
    }

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("sqlite3-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite3-shm"));
    let _ = std::fs::remove_dir_all(artifact_path);
}

#[test]
fn website_automation_targets_can_be_created_listed_updated_and_deleted() {
    let store = Store::in_memory().unwrap();

    let mut target = WebsiteAutomationTarget {
        application_id: None,
        id: "website-001".into(),
        name: "Example website".into(),
        url: "https://example.com".into(),
        enabled: false,
        created_at: "2026-12-16T00:00:00Z".into(),
    };

    store.create_website_target(&target).unwrap();

    assert_eq!(
        store.get_website_target(&target.id).unwrap(),
        Some(target.clone())
    );
    assert_eq!(
        store.list_website_targets(false).unwrap(),
        vec![target.clone()]
    );
    assert!(store.list_website_targets(true).unwrap().is_empty());

    target.enabled = true;
    target.name = "Updated example".into();

    assert!(store.update_website_target(&target).unwrap());
    assert_eq!(
        store.list_website_targets(true).unwrap(),
        vec![target.clone()]
    );

    assert!(!store
        .update_website_target(&WebsiteAutomationTarget {
            application_id: None,
            id: "missing".into(),
            name: "Missing".into(),
            url: "https://missing.example".into(),
            enabled: true,
            created_at: "2026-12-16T00:00:00Z".into(),
        })
        .unwrap());

    assert!(store.delete_website_target("website-001").unwrap());
    assert!(!store.delete_website_target("website-001").unwrap());
    assert!(store.list_website_targets(false).unwrap().is_empty());
}

#[test]
fn duplicate_website_target_ids_are_rejected() {
    let store = Store::in_memory().unwrap();

    let target = WebsiteAutomationTarget {
        application_id: None,
        id: "website-duplicate".into(),
        name: "Example".into(),
        url: "https://example.com".into(),
        enabled: false,
        created_at: "2026-12-16T00:00:00Z".into(),
    };

    store.create_website_target(&target).unwrap();
    assert!(store.create_website_target(&target).is_err());
}

#[test]
fn enabled_applications_are_limited_to_five() {
    let store = Store::in_memory().unwrap();

    for index in 0..5 {
        store
            .create_application(&Application {
                id: format!("app-{index}"),
                name: format!("Application {index}"),
                executable: format!("app-{index}.desktop"),
                arguments_json: "[]".into(),
                enabled: true,
                created_at: "2026-12-16T00:00:00Z".into(),
            })
            .unwrap();
    }

    let sixth = Application {
        id: "app-5".into(),
        name: "Application 5".into(),
        executable: "app-5.desktop".into(),
        arguments_json: "[]".into(),
        enabled: true,
        created_at: "2026-12-16T00:00:00Z".into(),
    };
    assert!(store.create_application(&sixth).is_err());

    let mut disabled = sixth.clone();
    disabled.enabled = false;
    store.create_application(&disabled).unwrap();

    assert!(store.update_application(&sixth).is_err());

    let mut first = store.get_application("app-0").unwrap().unwrap();
    first.enabled = false;
    assert!(store.update_application(&first).unwrap());
    assert!(store.update_application(&sixth).unwrap());

    assert_eq!(
        store
            .list_applications()
            .unwrap()
            .iter()
            .filter(|app| app.enabled)
            .count(),
        5
    );
}

#[test]
fn website_target_can_be_associated_with_a_browser_application() {
    let store = Store::in_memory().unwrap();

    let browser = Application {
        id: "org.mozilla.firefox.desktop".into(),
        name: "Firefox".into(),
        executable: "org.mozilla.firefox.desktop".into(),
        arguments_json: "[]".into(),
        enabled: true,
        created_at: "2026-12-16T00:00:00Z".into(),
    };
    store.create_application(&browser).unwrap();

    let target = WebsiteAutomationTarget {
        id: "website-firefox".into(),
        application_id: Some(browser.id.clone()),
        name: "Example".into(),
        url: "https://example.com".into(),
        enabled: true,
        created_at: "2026-12-16T00:00:00Z".into(),
    };

    store.create_website_target(&target).unwrap();
    assert_eq!(store.get_website_target(&target.id).unwrap(), Some(target));
}

#[test]
fn application_activity_can_be_recorded_listed_and_cleared() {
    let store = Store::in_memory().unwrap();

    let application_launch = ApplicationActivity {
        id: "activity-app-1".into(),
        application_id: "org.example.Editor.desktop".into(),
        application_name: "Example Editor".into(),
        url: None,
        action: "application_launch".into(),
        outcome: "success".into(),
        details: "Application launch request accepted".into(),
        occurred_at: "2026-12-16T10:00:00Z".into(),
    };

    let website_open = ApplicationActivity {
        id: "activity-web-1".into(),
        application_id: "org.mozilla.firefox.desktop".into(),
        application_name: "Firefox".into(),
        url: Some("https://example.com".into()),
        action: "website_open".into(),
        outcome: "failure".into(),
        details: "Browser launch request failed".into(),
        occurred_at: "2026-12-16T10:01:00Z".into(),
    };

    store
        .create_application_activity(&application_launch)
        .unwrap();
    store.create_application_activity(&website_open).unwrap();

    let history = store.list_application_activity(10).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0], website_open);
    assert_eq!(history[1], application_launch);

    assert_eq!(store.clear_application_activity().unwrap(), 2);
    assert!(store.list_application_activity(10).unwrap().is_empty());
}

#[test]
fn application_activity_survives_application_removal() {
    let store = Store::in_memory().unwrap();

    let activity = ApplicationActivity {
        id: "activity-retained".into(),
        application_id: "removed-app.desktop".into(),
        application_name: "Removed application".into(),
        url: None,
        action: "application_launch".into(),
        outcome: "success".into(),
        details: String::new(),
        occurred_at: "2026-12-16T10:00:00Z".into(),
    };

    store.create_application_activity(&activity).unwrap();

    assert_eq!(store.list_application_activity(10).unwrap(), vec![activity]);
}
