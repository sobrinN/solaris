use std::fs;
use std::path::PathBuf;

use axum::http::StatusCode;
use solaris_agent_runtime::AgentError;
use solaris_core_ir::{AgentRole, AspectPreset, EngineEvent, Project, ProjectEngine, load_project};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::state::{AppState, ProjectMutationError, ProjectPersistMode, ServerConfig};

fn test_state_with_project(prefix: &str) -> (PathBuf, AppState, String, String) {
    let dir = std::env::temp_dir().join(format!("solaris_{prefix}_{}", Uuid::new_v4()));
    let state = AppState::initialize(&ServerConfig {
        workspace_dir: dir.clone(),
        ..ServerConfig::default()
    })
    .expect("init state");
    let project = Project::new_default("Helper Test", AspectPreset::Landscape16x9);
    let pid = project.id.clone();
    let track_id = project.tracks[0].id.clone();
    state
        .inner
        .projects
        .try_write()
        .expect("fresh state write lock")
        .insert(pid.clone(), ProjectEngine::new(project));
    (dir, state, pid, track_id)
}

#[tokio::test]
async fn mutate_project_preserves_http_and_agent_error_conversions() {
    let (dir, state, pid, _) = test_state_with_project("mutate_err");

    let not_found = state
        .mutate_project::<(), _>("missing-proj", ProjectPersistMode::None, |_| unreachable!())
        .await
        .unwrap_err();
    assert_eq!(
        not_found.into_http_error(),
        (
            StatusCode::NOT_FOUND,
            "project 'missing-proj' not found".to_string()
        )
    );

    let core_err = state
        .mutate_project(&pid, ProjectPersistMode::None, |engine| {
            Ok(((), engine.undo()?))
        })
        .await
        .unwrap_err();
    assert_eq!(core_err.into_http_error().0, StatusCode::BAD_REQUEST);

    assert!(matches!(
        ProjectMutationError::NotFound("p1".into()).into_agent_error(),
        AgentError::ToolError(msg) if msg == "project 'p1' not found"
    ));
    let core_agent_err = state
        .mutate_project(&pid, ProjectPersistMode::None, |engine| {
            Ok(((), engine.redo()?))
        })
        .await
        .unwrap_err()
        .into_agent_error();
    assert!(matches!(core_agent_err, AgentError::ToolError(_)));

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn mutate_project_persist_modes_and_lock_skip_semantics() {
    let (dir, state, pid, track_id) = test_state_with_project("mutate_persist");
    let mut rx = state.inner.events_tx.subscribe();

    // None: emits event, skips persist lock creation and disk flush.
    state
        .mutate_project(&pid, ProjectPersistMode::None, |engine| {
            Ok((
                (),
                engine.acquire_track_lock(&track_id, "agent-1", AgentRole::Razor)?,
            ))
        })
        .await
        .expect("acquire track lock");
    assert!(
        !state
            .inner
            .project_persist_locks
            .lock()
            .unwrap()
            .contains_key(&pid),
        "ProjectPersistMode::None must not create a persist lock"
    );
    assert!(!state.project_file_path(&pid).exists());
    assert_eq!(state.project_disk_flushes(), 0);
    let _ = rx.try_recv().expect("track lock event emitted");

    // Immediate: persists synchronously to disk before returning.
    let updated = state
        .mutate_project(&pid, ProjectPersistMode::Immediate, |engine| {
            let ev = engine.update_metadata(Some("Immediate Name".into()), None)?;
            Ok((engine.project_arc(), ev))
        })
        .await
        .expect("immediate persist");
    assert_eq!(updated.name, "Immediate Name");
    assert_eq!(state.project_disk_flushes(), 1);
    assert_eq!(
        load_project(&state.project_file_path(&pid)).unwrap().name,
        "Immediate Name"
    );
    let _ = rx.try_recv().expect("immediate event emitted");

    // Debounced: enqueues background persistence and flushes on demand.
    let updated2 = state
        .mutate_project(&pid, ProjectPersistMode::Debounced, |engine| {
            let ev = engine.update_metadata(Some("Debounced Name".into()), None)?;
            Ok((engine.project_arc(), ev))
        })
        .await
        .expect("debounced persist");
    assert!(updated2.revision > updated.revision);
    let _ = rx.try_recv().expect("debounced event emitted");
    state.flush_project(&pid).await;
    assert_eq!(
        load_project(&state.project_file_path(&pid)).unwrap().name,
        "Debounced Name"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn mutate_project_releases_write_lock_before_emit_and_preserves_ticket_order() {
    let (dir, state, pid, track_id) = test_state_with_project("mutate_order");
    let mut rx = state.inner.events_tx.subscribe();

    // Reserve an earlier emit ticket to hold publication in the per-project sequencer.
    let prior_ticket = state.reserve_project_emit(&pid);
    state
        .mutate_project(&pid, ProjectPersistMode::None, |engine| {
            Ok((
                (),
                engine.acquire_track_lock(&track_id, "agent-ordered", AgentRole::Razor)?,
            ))
        })
        .await
        .expect("acquire track lock");

    // Write lock is released even while the event is still queued behind prior_ticket.
    assert!(
        state.inner.projects.try_read().is_ok(),
        "projects.write().await must be dropped before emit"
    );
    assert!(
        matches!(rx.try_recv(), Err(broadcast::error::TryRecvError::Empty)),
        "later ticket must wait for earlier ticket"
    );

    prior_ticket.emit(EngineEvent::TrackLockChanged {
        project_id: pid.clone(),
        track_id: track_id.clone(),
        holder_agent_id: None,
        role: None,
    });

    let first = rx.try_recv().unwrap().decode_envelope().unwrap();
    let second = rx.try_recv().unwrap().decode_envelope().unwrap();
    assert!(first.timestamp <= second.timestamp);
    assert!(matches!(
        first.payload,
        EngineEvent::TrackLockChanged {
            holder_agent_id: None,
            ..
        }
    ));
    assert!(matches!(
        second.payload,
        EngineEvent::TrackLockChanged {
            holder_agent_id: Some(ref a),
            ..
        } if a == "agent-ordered"
    ));

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn try_mutate_project_skips_when_missing_or_none_and_emits_when_some() {
    let (dir, state, pid, _) = test_state_with_project("try_mutate");
    let mut rx = state.inner.events_tx.subscribe();

    assert!(
        !state
            .try_mutate_project("missing-proj", ProjectPersistMode::Immediate, |_| {
                unreachable!()
            })
            .await
    );
    assert!(
        !state
            .try_mutate_project(&pid, ProjectPersistMode::Immediate, |_| None)
            .await
    );
    assert_eq!(state.project_disk_flushes(), 0);
    assert!(matches!(
        rx.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));

    assert!(
        state
            .try_mutate_project(&pid, ProjectPersistMode::Immediate, |engine| {
                engine.update_metadata(Some("BestEffort".into()), None).ok()
            })
            .await
    );
    assert_eq!(state.project_disk_flushes(), 1);
    let _ = rx.try_recv().expect("try_mutate event emitted");
    assert_eq!(
        load_project(&state.project_file_path(&pid)).unwrap().name,
        "BestEffort"
    );

    assert!(
        state
            .try_mutate_project(&pid, ProjectPersistMode::Debounced, |engine| {
                engine
                    .update_metadata(Some("BestEffortDebounced".into()), None)
                    .ok()
            })
            .await
    );
    let _ = rx.try_recv().expect("debounced try_mutate event emitted");
    state.flush_project(&pid).await;
    assert_eq!(
        load_project(&state.project_file_path(&pid)).unwrap().name,
        "BestEffortDebounced"
    );

    let _ = fs::remove_dir_all(&dir);
}
