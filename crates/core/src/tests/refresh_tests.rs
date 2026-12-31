use super::*;

#[test]
fn automatic_refresh_waits_for_scans_and_preserves_live_selection_and_tags() {
    let root = env::temp_dir().join(format!(
        "rc-auto-refresh-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    for name in ["a", "b", "c"] {
        fs::write(root.join(name), name).unwrap();
    }
    let mut app = AppState::new(root.clone()).unwrap();
    app.refresh_panels();
    drain_background(&mut app);
    let panel = ActivePanel::Left;
    app.panels[0].cursor = 1;
    app.panels[0].tagged.insert(root.join("b"));
    assert!(app.refresh_directory_if_idle(panel));
    let pending = app.take_pending_worker_commands();
    let request_id = pending
        .iter()
        .find_map(|command| match command {
            WorkerCommand::Run(job) => match job.request {
                JobRequest::RefreshPanel { request_id, .. } => Some(request_id),
                _ => None,
            },
            _ => None,
        })
        .unwrap();
    app.restore_pending_worker_commands(pending);
    let job_id = app.panel_refresh_job_id(panel);
    assert!(!app.refresh_directory_if_idle(panel));
    assert_eq!(app.panel_refresh_job_id(panel), job_id);

    app.handle_panel_entries_chunk(PanelEntriesChunk {
        panel,
        cwd: root.clone(),
        source: PanelListingSource::Directory,
        sort_mode: app.panels[0].sort_mode,
        filter: app.panels[0].filter.clone(),
        request_id,
        entries: vec![FileEntry::file(
            String::from("partial"),
            root.join("partial"),
            0,
            None,
        )],
    });
    assert!(
        app.panels[0]
            .entries
            .iter()
            .any(|entry| entry.path == root.join("b"))
    );
    assert!(
        !app.panels[0]
            .entries
            .iter()
            .any(|entry| entry.name == "partial")
    );
    app.panels[0].cursor = app.panels[0]
        .entries
        .iter()
        .position(|entry| entry.path == root.join("c"))
        .unwrap();
    fs::write(root.join("aa"), "new entry before the selection").unwrap();
    drain_background(&mut app);
    assert_eq!(app.panels[0].selected_entry().unwrap().path, root.join("c"));
    assert!(app.panels[0].tagged.contains(&root.join("b")));
    assert!(
        app.panels[0]
            .entries
            .iter()
            .any(|entry| entry.path == root.join("aa"))
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn automatic_refresh_does_not_execute_panelize_commands() {
    let root = env::temp_dir();
    let mut app = AppState::new(root.clone()).unwrap();
    app.panels[0].source = PanelListingSource::Panelize {
        command: String::from("must not run"),
    };
    assert!(app.refresh_directory_if_idle(ActivePanel::Left));
    assert!(app.take_pending_worker_commands().is_empty());
}

#[test]
fn directory_changes_during_panelize_refresh_metadata_without_restarting_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut app = AppState::new(root.to_owned()).unwrap();
    app.start_panelize_command(String::from("echo item"));
    let id = app.panel_refresh_job_id(ActivePanel::Left).unwrap();
    let pending = app.take_pending_worker_commands();
    let [WorkerCommand::Run(job)] = pending.as_slice() else {
        panic!("expected a single panelize job");
    };
    let JobRequest::RefreshPanel {
        panel,
        cwd,
        source,
        sort_mode,
        filter,
        request_id,
        ..
    } = &job.request
    else {
        panic!("expected a panel refresh");
    };

    // The worker has already read the old metadata when the terminal exits.
    let item = FileEntry {
        path: root.join("item"),
        ..file_entry("item")
    };
    fs::write(&item.path, "changed").unwrap();
    app.refresh_panels_in_directory(root);
    assert_eq!(app.panel_refresh_job_id(*panel), Some(id));
    assert!(app.panel_refresh_job_id(ActivePanel::Right).is_some());
    app.refresh_panels();
    assert_eq!(app.panel_refresh_job_id(*panel), Some(id));

    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel: *panel,
        cwd: cwd.clone(),
        source: source.clone(),
        sort_mode: *sort_mode,
        filter: filter.clone(),
        request_id: *request_id,
        disk_usage: None,
        result: Ok(PanelRefreshResult {
            panelized_entries: Some(vec![item.clone()].into()),
            ..panel_refresh_result(vec![item])
        }),
    });
    drain_background(&mut app);
    assert_eq!(app.active_panel().entries[0].size, 7);
    assert_eq!(app.active_panel().panelize_command(), Some("echo item"));
}

#[test]
fn automatic_tree_refresh_waits_for_an_active_scan_then_rescans_the_affected_subtree() {
    let root = env::temp_dir().join(format!(
        "rc-auto-tree-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let child = root.join("child");
    fs::create_dir_all(&child).unwrap();
    fs::create_dir(root.join("sibling")).unwrap();
    let mut app = AppState::new(root.clone()).unwrap();
    app.apply(AppCommand::OpenTree).unwrap();
    let original_job = app.directory_tree().unwrap().scan_job_id();
    assert!(!app.refresh_tree_if_idle(std::slice::from_ref(&child)));
    assert_eq!(app.directory_tree().unwrap().scan_job_id(), original_job);
    drain_background(&mut app);
    fs::create_dir(child.join("new")).unwrap();
    assert!(app.refresh_tree_if_idle(std::slice::from_ref(&child)));
    let pending = app.take_pending_worker_commands();
    assert!(
        pending
            .iter()
            .any(|command| matches!(command, WorkerCommand::Run(job)
        if matches!(&job.request, JobRequest::BuildTree { root, .. } if root == &child)))
    );
    app.restore_pending_worker_commands(pending);
    drain_background(&mut app);
    let tree = app.directory_tree().unwrap();
    assert!(tree.entries().iter().any(|e| e.path == child.join("new")));
    assert!(
        tree.entries()
            .iter()
            .any(|e| e.path == root.join("sibling"))
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn directory_refresh_updates_both_panels_showing_the_shell_working_directory() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-shared-directory-{stamp}"));
    fs::create_dir_all(&root).expect("refresh fixture should be creatable");
    let mut app = AppState::new(root.clone()).expect("app should initialize");

    app.refresh_panels_in_directory(&root);

    assert!(
        app.panel_refresh_job_id_at(ActivePanel::Left.index())
            .is_some()
    );
    assert!(
        app.panel_refresh_job_id_at(ActivePanel::Right.index())
            .is_some(),
        "the passive panel must refresh when it shows the shell working directory"
    );

    fs::remove_dir_all(root).expect("temporary directory should be removed");
}

#[test]
fn directory_refresh_leaves_a_panel_showing_another_directory_untouched() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-independent-directory-{stamp}"));
    let other = root.join("other");
    fs::create_dir_all(&other).expect("refresh fixture should be creatable");
    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.panels[ActivePanel::Right.index()] =
        PanelState::new(other).expect("other panel should initialize");

    app.refresh_panels_in_directory(&root);

    assert!(
        app.panel_refresh_job_id_at(ActivePanel::Left.index())
            .is_some()
    );
    assert!(
        app.panel_refresh_job_id_at(ActivePanel::Right.index())
            .is_none()
    );

    fs::remove_dir_all(root).expect("temporary directory should be removed");
}

#[cfg(unix)]
#[test]
fn directory_refresh_supersedes_an_alias_refresh_while_its_identity_is_cleared() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-in-flight-alias-{stamp}"));
    let real = root.join("real");
    let alias = root.join("alias");
    fs::create_dir_all(&real).expect("refresh fixture should be creatable");
    fs::write(real.join("before.txt"), "before").expect("initial entry should be writable");
    std::os::unix::fs::symlink(&real, &alias).expect("panel alias should be creatable");

    let mut app = AppState::new(real.clone()).expect("app should initialize");
    app.panels[ActivePanel::Right.index()].cwd = alias;
    for panel in &mut app.panels {
        panel.set_home_directory(Some(real.clone()));
    }
    app.refresh_panels();
    drain_background(&mut app);
    let canonical_real = fs::canonicalize(&real).expect("real directory should canonicalize");
    assert_eq!(
        app.panels[ActivePanel::Right.index()].canonical_cwd(),
        Some(canonical_real.as_path()),
        "precondition: the passive panel should resolve to the active directory"
    );

    app.queue_panel_refresh(ActivePanel::Right);
    assert!(
        app.panels[ActivePanel::Right.index()]
            .canonical_cwd()
            .is_none(),
        "an in-flight refresh should temporarily clear the displayed identity"
    );
    let stale_job = app
        .take_pending_worker_commands()
        .into_iter()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            matches!(
                &job.request,
                JobRequest::RefreshPanel {
                    panel: ActivePanel::Right,
                    ..
                }
            )
            .then_some(*job)
        })
        .expect("passive refresh should have been dispatched");
    let stale_job_id = stale_job.id;
    let JobRequest::RefreshPanel {
        panel,
        cwd,
        source,
        sort_mode,
        filter,
        request_id,
        ..
    } = stale_job.request
    else {
        unreachable!("the extracted job must be a panel refresh");
    };
    let stale_entries = read_entries_with_visibility(&cwd, sort_mode, true)
        .expect("stale listing should be readable");
    fs::write(real.join("after.txt"), "after").expect("shell mutation should be writable");

    app.refresh_panels_in_directory(&real);

    let replacement_job_id = app
        .panel_refresh_job_id_at(ActivePanel::Right.index())
        .expect("the passive alias should receive a replacement refresh");
    assert_ne!(replacement_job_id, stale_job_id);
    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel,
        cwd,
        source,
        sort_mode,
        filter,
        request_id,
        disk_usage: None,
        result: Ok(panel_refresh_result(stale_entries)),
    });
    assert!(
        app.panels[ActivePanel::Right.index()].loading,
        "the superseded pre-command completion must be rejected"
    );

    drain_background(&mut app);
    assert!(
        app.panels[ActivePanel::Right.index()]
            .entries
            .iter()
            .any(|entry| entry.name == "after.txt"),
        "the replacement refresh should observe the shell mutation"
    );

    fs::remove_dir_all(root).expect("temporary directory should be removed");
}

#[cfg(unix)]
#[test]
fn directory_refresh_includes_real_path_while_alias_identity_job_is_in_flight() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-identity-only-alias-{stamp}"));
    let real = root.join("real");
    let alias = root.join("alias");
    fs::create_dir_all(&real).expect("refresh fixture should be creatable");
    fs::write(real.join("before.txt"), "before").expect("initial entry should be writable");
    std::os::unix::fs::symlink(&real, &alias).expect("panel alias should be creatable");

    let mut app = AppState::new(alias.clone()).expect("app should initialize");
    app.panels[ActivePanel::Right.index()].cwd = real.clone();
    for panel in &mut app.panels {
        panel.set_home_directory(Some(real.clone()));
    }
    app.refresh_panels();
    drain_background(&mut app);

    app.queue_panel_identity_resolution(ActivePanel::Left);
    assert!(
        !app.active_panel().loading,
        "identity-only resolution must not mark the panel as loading"
    );
    assert!(app.active_panel().canonical_cwd().is_none());
    let identity_job = app
        .take_pending_worker_commands()
        .into_iter()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            matches!(&job.request, JobRequest::ResolvePanelIdentity { .. }).then_some(*job)
        })
        .expect("identity-only job should have been dispatched");
    let identity_job_id = identity_job.id;
    let JobRequest::ResolvePanelIdentity {
        panel,
        cwd,
        request_id,
        ..
    } = identity_job.request
    else {
        unreachable!("the extracted job must resolve panel identity");
    };
    fs::write(real.join("after.txt"), "after").expect("shell mutation should be writable");

    app.refresh_panels_in_directory(&alias);

    assert_ne!(
        app.panel_refresh_job_id_at(ActivePanel::Left.index()),
        Some(identity_job_id),
        "the identity-only request should be superseded by a full refresh"
    );
    assert!(
        app.panel_refresh_job_id_at(ActivePanel::Right.index())
            .is_some(),
        "the real-path panel must be refreshed while the alias identity is unresolved"
    );
    app.handle_background_event(BackgroundEvent::PanelIdentityResolved {
        panel,
        cwd,
        request_id,
        result: Ok(PanelPathIdentity {
            canonical_cwd: Some(real.clone()),
            canonical_home_directory: Some(real.clone()),
        }),
    });
    assert!(
        app.active_panel().loading,
        "the superseded identity-only completion must not finish the replacement refresh"
    );

    drain_background(&mut app);
    assert!(
        app.panels[ActivePanel::Right.index()]
            .entries
            .iter()
            .any(|entry| entry.name == "after.txt"),
        "the real-path panel should observe the shell mutation"
    );

    fs::remove_dir_all(root).expect("temporary directory should be removed");
}

#[cfg(unix)]
#[test]
fn reread_invalidates_canonical_paths_and_observes_symlink_retarget() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-path-identity-{stamp}"));
    let home = root.join("home");
    let outside = root.join("outside");
    fs::create_dir_all(&home).expect("home fixture should be creatable");
    fs::create_dir_all(&outside).expect("outside fixture should be creatable");
    fs::write(home.join("home.txt"), "home").expect("home entry should be creatable");
    fs::write(outside.join("outside.txt"), "outside").expect("outside entry should be creatable");
    let alias = root.join("panel-path");
    std::os::unix::fs::symlink(&home, &alias).expect("panel symlink should be creatable");

    let mut app = AppState::new(alias.clone()).expect("app should initialize");
    for panel in &mut app.panels {
        panel.set_home_directory(Some(home.clone()));
    }
    app.refresh_panels();
    drain_background(&mut app);

    let canonical_home = fs::canonicalize(&home).expect("home should canonicalize");
    assert_eq!(
        app.active_panel().canonical_cwd(),
        Some(canonical_home.as_path()),
        "initial refresh should identify the alias as home"
    );
    assert_eq!(
        app.active_panel().canonical_home_directory(),
        Some(canonical_home.as_path())
    );

    fs::remove_file(&alias).expect("old panel symlink should be removable");
    std::os::unix::fs::symlink(&outside, &alias).expect("panel symlink should be retargetable");
    app.refresh_active_panel();

    assert!(
        app.active_panel().canonical_cwd().is_none(),
        "reread must invalidate the previous filesystem identity immediately"
    );
    assert!(
        app.active_panel().canonical_home_directory().is_none(),
        "canonical home must be paired with the same completed refresh"
    );

    drain_background(&mut app);
    let canonical_outside = fs::canonicalize(&outside).expect("outside should canonicalize");
    assert_eq!(
        app.active_panel().canonical_cwd(),
        Some(canonical_outside.as_path()),
        "completed reread should observe the retargeted symlink"
    );
    assert!(
        app.active_panel()
            .canonical_cwd()
            .and_then(|cwd| cwd.strip_prefix(&canonical_home).ok())
            .is_none(),
        "retargeted path must no longer be identified as inside home"
    );

    fs::remove_dir_all(root).expect("temporary directory should be removed");
}

#[test]
fn reread_coalesces_previous_refresh_for_same_panel() {
    use std::sync::atomic::Ordering as AtomicOrdering;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-reread-cancel-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");
    fs::write(root.join("a.txt"), "a").expect("must create file");

    let mut app = app_with_loaded_panels(root.clone());
    app.refresh_active_panel();
    assert_eq!(app.pending_worker_commands.len(), 1);

    let (first_job_id, first_request_id, first_cancel_flag) = match &app.pending_worker_commands[0]
    {
        WorkerCommand::Run(job) => match &job.request {
            JobRequest::RefreshPanel { request_id, .. } => (job.id, *request_id, job.cancel_flag()),
            _ => panic!("expected refresh-panel job request"),
        },
        _ => panic!("expected worker run command"),
    };
    assert!(
        !first_cancel_flag.load(AtomicOrdering::Relaxed),
        "initial refresh should not be canceled"
    );

    app.refresh_active_panel();
    assert!(
        !first_cancel_flag.load(AtomicOrdering::Relaxed),
        "coalesced refresh should keep the existing queued request active"
    );
    assert!(
        !app.pending_worker_commands.iter().any(
            |command| matches!(command, WorkerCommand::Cancel(job_id) if *job_id == first_job_id)
        ),
        "coalesced refresh should not enqueue an explicit cancellation"
    );

    let (coalesced_job_id, second_request_id, second_cancel_flag) = app
        .pending_worker_commands
        .iter()
        .rev()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            let JobRequest::RefreshPanel { request_id, .. } = &job.request else {
                return None;
            };
            Some((job.id, *request_id, job.cancel_flag()))
        })
        .expect("second refresh command should be queued");
    assert_eq!(
        coalesced_job_id, first_job_id,
        "coalescing should reuse the existing queued refresh job id"
    );
    assert!(
        second_request_id > first_request_id,
        "request ids should advance when a refresh request supersedes the queued one"
    );
    assert!(
        !second_cancel_flag.load(AtomicOrdering::Relaxed),
        "coalesced refresh should remain active"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn stale_panel_refresh_event_is_ignored() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-stale-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");

    let mut app = app_with_loaded_panels(root.clone());
    app.refresh_active_panel();
    app.refresh_active_panel();
    let commands = app.take_pending_worker_commands();
    let refresh_requests: Vec<_> = commands
        .into_iter()
        .filter_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            match job.request {
                JobRequest::RefreshPanel {
                    panel,
                    cwd,
                    source,
                    sort_mode,
                    request_id,
                    ..
                } => Some((panel, cwd, source, sort_mode, request_id)),
                _ => None,
            }
        })
        .collect();
    assert_eq!(
        refresh_requests.len(),
        1,
        "superseded refreshes should coalesce while still queued"
    );

    let (panel, cwd, source, sort_mode, latest_request_id) = refresh_requests[0].clone();
    let stale_request_id = latest_request_id.saturating_sub(1);
    assert!(
        stale_request_id < latest_request_id,
        "stale request id should be older than the latest one"
    );

    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel,
        cwd: cwd.clone(),
        source: source.clone(),
        sort_mode,
        filter: PanelFilter::default(),
        request_id: stale_request_id,
        disk_usage: None,
        result: Ok(panel_refresh_result(Vec::new())),
    });
    assert!(
        app.panels[panel.index()].loading,
        "stale refresh result should not clear loading state"
    );

    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel,
        cwd,
        source,
        sort_mode,
        filter: PanelFilter::default(),
        request_id: latest_request_id,
        disk_usage: None,
        result: Ok(panel_refresh_result(Vec::new())),
    });
    assert!(
        !app.panels[panel.index()].loading,
        "latest refresh result should clear loading state"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn panel_refresh_clears_stale_disk_usage_while_loading_and_after_failure() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-disk-usage-clear-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");

    let mut app = app_with_loaded_panels(root.clone());
    let panel = app.active_panel;
    let panel_index = panel.index();
    app.panels[panel_index].disk_usage = Some(DiskUsageSummary {
        free_bytes: 10,
        total_bytes: 100,
    });

    app.refresh_active_panel();
    assert_eq!(
        app.panels[panel_index].disk_usage, None,
        "queueing a refresh should clear stale disk usage while the panel is loading"
    );

    let (cwd, source, sort_mode, request_id) = app
        .take_pending_worker_commands()
        .into_iter()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            let JobRequest::RefreshPanel {
                panel: request_panel,
                cwd,
                source,
                sort_mode,
                request_id,
                ..
            } = job.request
            else {
                return None;
            };
            (request_panel == panel).then_some((cwd, source, sort_mode, request_id))
        })
        .expect("refresh command should be queued");

    app.panels[panel_index].disk_usage = Some(DiskUsageSummary {
        free_bytes: 20,
        total_bytes: 200,
    });
    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel,
        cwd,
        source,
        sort_mode,
        filter: PanelFilter::default(),
        request_id,
        disk_usage: None,
        result: Err(String::from("permission denied")),
    });
    assert_eq!(
        app.panels[panel_index].disk_usage, None,
        "failed current refresh should not leave old disk usage visible"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn failed_directory_transition_restores_the_complete_previous_panel_state() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-directory-rollback-{stamp}"));
    let destination = root.join("restricted");
    fs::create_dir_all(&destination).expect("destination fixture should be creatable");

    let mut app = app_with_loaded_panels(root.clone());
    let panel = app.active_panel;
    let panel_index = panel.index();
    let destination_index = app.panels[panel_index]
        .entries
        .iter()
        .position(|entry| entry.path == destination)
        .expect("destination should be listed");
    app.panels[panel_index].cursor = destination_index;
    app.panels[panel_index].disk_usage = Some(DiskUsageSummary {
        free_bytes: 25,
        total_bytes: 100,
    });
    let older_directory = root.join("older");
    app.previous_panel_directories[panel_index] = Some(older_directory.clone());
    let previous_panel = app.panels[panel_index].clone();

    app.apply(AppCommand::OpenEntry)
        .expect("opening the selected directory should queue a refresh");
    assert_eq!(app.panels[panel_index].cwd, destination);
    assert!(app.panels[panel_index].loading);

    let (cwd, source, sort_mode, request_id) = app
        .take_pending_worker_commands()
        .into_iter()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            let JobRequest::RefreshPanel {
                panel: request_panel,
                cwd,
                source,
                sort_mode,
                request_id,
                ..
            } = job.request
            else {
                return None;
            };
            (request_panel == panel).then_some((cwd, source, sort_mode, request_id))
        })
        .expect("directory refresh should be queued");

    app.handle_background_event(BackgroundEvent::PanelEntriesChunk {
        panel,
        cwd: cwd.clone(),
        source: source.clone(),
        sort_mode,
        filter: PanelFilter::default(),
        request_id,
        entries: vec![FileEntry::file(
            String::from("partial.txt"),
            destination.join("partial.txt"),
            7,
            None,
        )],
    });
    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel,
        cwd,
        source,
        sort_mode,
        filter: PanelFilter::default(),
        request_id,
        disk_usage: None,
        result: Err(String::from("permission denied")),
    });

    assert_eq!(
        app.panels[panel_index], previous_panel,
        "a failed directory transition must restore the last usable panel atomically"
    );
    assert_eq!(
        app.previous_panel_directories[panel_index],
        Some(older_directory),
        "a failed transition must not corrupt per-panel cd history"
    );
    assert!(app.status_line.contains("permission denied"));

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn failed_directory_refresh_dispatch_rolls_back_the_pending_transition() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-dispatch-rollback-{stamp}"));
    let destination = root.join("destination");
    fs::create_dir_all(&destination).expect("destination fixture should be creatable");

    let mut app = app_with_loaded_panels(root.clone());
    let panel_index = app.active_panel.index();
    let previous_panel = app.panels[panel_index].clone();
    assert!(
        app.set_active_panel_directory(destination)
            .expect("directory transition should be accepted")
    );
    let refresh_job_id = app
        .take_pending_worker_commands()
        .into_iter()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            matches!(job.request, JobRequest::RefreshPanel { .. }).then_some(job.id)
        })
        .expect("directory refresh should be queued");

    app.handle_job_dispatch_failure(refresh_job_id, JobError::dispatch("runtime unavailable"));

    assert_eq!(
        app.panels[panel_index], previous_panel,
        "a transition whose refresh never starts must restore the previous panel"
    );
    assert_eq!(app.panel_refresh_job_id_at(panel_index), None);

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn panel_refresh_chunks_preserve_existing_tags_until_final_result() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-chunk-tags-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");
    let alpha_path = root.join("alpha.txt");
    let beta_path = root.join("beta.txt");
    fs::write(&alpha_path, "alpha").expect("alpha fixture should be writable");
    fs::write(&beta_path, "beta").expect("beta fixture should be writable");

    let mut app = app_with_loaded_panels(root.clone());
    let alpha_index = app
        .active_panel()
        .entries
        .iter()
        .position(|entry| entry.path == alpha_path)
        .expect("alpha entry should be visible");
    app.active_panel_mut().cursor = alpha_index;
    app.apply(AppCommand::ToggleTag)
        .expect("toggle tag should succeed");
    assert!(
        app.active_panel().is_tagged(&alpha_path),
        "precondition: alpha entry should start tagged"
    );

    app.refresh_active_panel();
    let (panel, cwd, source, sort_mode, request_id) = app
        .take_pending_worker_commands()
        .into_iter()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            let JobRequest::RefreshPanel {
                panel,
                cwd,
                source,
                sort_mode,
                request_id,
                ..
            } = job.request
            else {
                return None;
            };
            Some((panel, cwd, source, sort_mode, request_id))
        })
        .expect("refresh command should be queued");

    app.handle_background_event(BackgroundEvent::PanelEntriesChunk {
        panel,
        cwd: cwd.clone(),
        source: source.clone(),
        sort_mode,
        filter: PanelFilter::default(),
        request_id,
        entries: vec![FileEntry::file(
            String::from("beta.txt"),
            beta_path.clone(),
            4,
            None,
        )],
    });
    assert!(
        app.active_panel().is_tagged(&alpha_path),
        "chunk updates should not prune existing tags before final listing"
    );

    let final_entries =
        read_entries_with_visibility(&cwd, sort_mode, true).expect("listing should build");
    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel,
        cwd,
        source,
        sort_mode,
        filter: PanelFilter::default(),
        request_id,
        disk_usage: None,
        result: Ok(panel_refresh_result(final_entries)),
    });
    assert!(
        app.active_panel().is_tagged(&alpha_path),
        "tag should survive final listing when target is still present"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn panel_refresh_chunks_preserve_cursor_until_final_listing() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-chunk-cursor-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");
    for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt"] {
        fs::write(root.join(name), name).expect("fixture should be writable");
    }

    let mut app = app_with_loaded_panels(root.clone());
    let target_path = root.join("f.txt");
    let target_cursor = app
        .active_panel()
        .entries
        .iter()
        .position(|entry| entry.path == target_path)
        .expect("target entry should be visible");
    app.active_panel_mut().cursor = target_cursor;

    app.refresh_active_panel();
    let (panel, cwd, source, sort_mode, request_id) = app
        .take_pending_worker_commands()
        .into_iter()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            let JobRequest::RefreshPanel {
                panel,
                cwd,
                source,
                sort_mode,
                request_id,
                ..
            } = job.request
            else {
                return None;
            };
            Some((panel, cwd, source, sort_mode, request_id))
        })
        .expect("refresh command should be queued");

    app.handle_background_event(BackgroundEvent::PanelEntriesChunk {
        panel,
        cwd: cwd.clone(),
        source: source.clone(),
        sort_mode,
        filter: PanelFilter::default(),
        request_id,
        entries: vec![FileEntry::file(
            String::from("a.txt"),
            root.join("a.txt"),
            1,
            None,
        )],
    });
    assert_eq!(
        app.active_panel().cursor,
        target_cursor,
        "chunk updates should not clamp cursor before final listing arrives"
    );

    let final_entries =
        read_entries_with_visibility(&cwd, sort_mode, true).expect("listing should build");
    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel,
        cwd,
        source,
        sort_mode,
        filter: PanelFilter::default(),
        request_id,
        disk_usage: None,
        result: Ok(panel_refresh_result(final_entries)),
    });
    assert_eq!(
        app.active_panel().cursor,
        target_cursor,
        "final listing should preserve cursor when target index still exists"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn panelize_revert_policy_stays_scoped_to_its_panel() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-panelize-revert-scope-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");
    fs::write(root.join("a.txt"), "a").expect("fixture should be writable");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.start_panelize_command(String::from("echo ignored"));
    app.toggle_active_panel();
    app.refresh_active_panel();

    let mut left_request = None;
    let mut right_request = None;
    for command in app.take_pending_worker_commands() {
        let WorkerCommand::Run(job) = command else {
            continue;
        };
        let JobRequest::RefreshPanel {
            panel,
            cwd,
            source,
            sort_mode,
            request_id,
            ..
        } = job.request
        else {
            continue;
        };
        let request = (cwd, source, sort_mode, request_id);
        if panel == ActivePanel::Left {
            left_request = Some(request);
        } else {
            right_request = Some(request);
        }
    }

    let (left_cwd, left_source, left_sort_mode, left_request_id) =
        left_request.expect("left panel refresh should be queued");
    let (right_cwd, right_source, right_sort_mode, right_request_id) =
        right_request.expect("right panel refresh should be queued");

    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel: ActivePanel::Right,
        cwd: right_cwd,
        source: right_source,
        sort_mode: right_sort_mode,
        filter: PanelFilter::default(),
        request_id: right_request_id,
        disk_usage: None,
        result: Err(String::from("right refresh failed")),
    });
    assert!(
        matches!(
            app.panels[ActivePanel::Left.index()].source,
            PanelListingSource::Panelize { .. }
        ),
        "other-panel refresh failure must not consume pending panelize revert state"
    );

    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel: ActivePanel::Left,
        cwd: left_cwd,
        source: left_source,
        sort_mode: left_sort_mode,
        filter: PanelFilter::default(),
        request_id: left_request_id,
        disk_usage: None,
        result: Err(String::from("left panelize failed")),
    });
    assert!(
        matches!(
            app.panels[ActivePanel::Left.index()].source,
            PanelListingSource::Directory
        ),
        "target-panel panelize failure should restore the previous source"
    );
    assert!(
        app.status_line
            .contains("Panelize failed: left panelize failed"),
        "panelize failure status should be emitted for the target panel"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn failed_panelize_refresh_restores_the_complete_previous_panel_state() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-panelize-full-rollback-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");
    let target = root.join("a.txt");
    fs::write(&target, "a").expect("fixture should be writable");

    let mut app = app_with_loaded_panels(root.clone());
    let target_index = app
        .active_panel()
        .entries
        .iter()
        .position(|entry| entry.path == target)
        .expect("fixture should be listed");
    app.active_panel_mut().cursor = target_index;
    assert!(app.active_panel_mut().toggle_tag_on_cursor());
    let previous = app.active_panel().clone();

    app.start_panelize_command(String::from("failing command"));
    let request = app
        .take_pending_worker_commands()
        .into_iter()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            let JobRequest::RefreshPanel {
                panel,
                cwd,
                source,
                sort_mode,
                request_id,
                ..
            } = job.request
            else {
                return None;
            };
            Some((panel, cwd, source, sort_mode, request_id))
        })
        .expect("panelize refresh should be queued");
    let (panel, cwd, source, sort_mode, request_id) = request;
    app.handle_background_event(BackgroundEvent::PanelEntriesChunk {
        panel,
        cwd: cwd.clone(),
        source: source.clone(),
        sort_mode,
        filter: PanelFilter::default(),
        request_id,
        entries: vec![FileEntry::file(
            String::from("partial.txt"),
            root.join("partial.txt"),
            0,
            None,
        )],
    });
    assert_eq!(
        app.active_panel()
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>(),
        vec![root.join("partial.txt")],
        "a panelize chunk should replace the listing without a directory parent entry"
    );

    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel,
        cwd,
        source,
        sort_mode,
        filter: PanelFilter::default(),
        request_id,
        disk_usage: None,
        result: Err(String::from("command failed after output")),
    });

    let restored = app.active_panel();
    assert_eq!(restored.cwd, previous.cwd);
    assert_eq!(restored.source, previous.source);
    assert_eq!(restored.entries, previous.entries);
    assert_eq!(restored.cursor, previous.cursor);
    assert_eq!(restored.tagged, previous.tagged);
    assert_eq!(restored.disk_usage, previous.disk_usage);
    assert!(!restored.loading);

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn completed_panelize_stream_preserves_the_selected_path_across_final_sort() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-panelize-selection-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.start_panelize_command(String::from("streaming command"));
    let request = app
        .take_pending_worker_commands()
        .into_iter()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            let JobRequest::RefreshPanel {
                panel,
                cwd,
                source,
                sort_mode,
                request_id,
                ..
            } = job.request
            else {
                return None;
            };
            Some((panel, cwd, source, sort_mode, request_id))
        })
        .expect("panelize refresh should be queued");
    let (panel, cwd, source, sort_mode, request_id) = request;
    let zulu = FileEntry::file(String::from("zulu.txt"), root.join("zulu.txt"), 0, None);
    let alpha = FileEntry::file(String::from("alpha.txt"), root.join("alpha.txt"), 0, None);
    app.handle_background_event(BackgroundEvent::PanelEntriesChunk {
        panel,
        cwd: cwd.clone(),
        source: source.clone(),
        sort_mode,
        filter: PanelFilter::default(),
        request_id,
        entries: vec![zulu.clone(), alpha.clone()],
    });
    assert_eq!(
        app.active_panel().selected_entry().map(|entry| &entry.path),
        Some(&zulu.path)
    );

    app.handle_background_event(BackgroundEvent::PanelRefreshed {
        panel,
        cwd,
        source,
        sort_mode,
        filter: PanelFilter::default(),
        request_id,
        disk_usage: None,
        result: Ok(panel_refresh_result(vec![alpha, zulu.clone()])),
    });

    assert_eq!(
        app.active_panel().selected_entry().map(|entry| &entry.path),
        Some(&zulu.path),
        "the final sorted vector should retain the user's streamed selection"
    );
    assert!(app.status_line.contains("Panelize complete: 2 result(s)"));

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn refresh_dispatch_failure_clears_loading_state() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-dispatch-failure-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    let panel_index = app.active_panel.index();
    app.refresh_active_panel();
    assert!(
        app.panels[panel_index].loading,
        "refresh should set panel loading before dispatch"
    );

    let refresh_job_id = app
        .take_pending_worker_commands()
        .into_iter()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            matches!(job.request, JobRequest::RefreshPanel { .. }).then_some(job.id)
        })
        .expect("refresh command should be queued");

    app.handle_job_dispatch_failure(refresh_job_id, JobError::dispatch("runtime queue is full"));
    assert!(
        !app.panels[panel_index].loading,
        "failed refresh dispatch should clear loading state"
    );
    assert_eq!(
        app.panel_refresh_job_id_at(panel_index),
        None,
        "failed refresh dispatch should clear tracked refresh job id"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn refresh_cancel_before_start_clears_loading_state() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-refresh-cancel-before-start-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    let panel_index = app.active_panel.index();
    app.refresh_active_panel();
    assert!(
        app.panels[panel_index].loading,
        "refresh should set panel loading before dispatch"
    );

    let refresh_job_id = app
        .take_pending_worker_commands()
        .into_iter()
        .find_map(|command| {
            let WorkerCommand::Run(job) = command else {
                return None;
            };
            matches!(job.request, JobRequest::RefreshPanel { .. }).then_some(job.id)
        })
        .expect("refresh command should be queued");

    app.handle_job_event(JobEvent::Finished {
        id: refresh_job_id,
        result: Err(JobError::canceled()),
    });
    assert!(
        !app.panels[panel_index].loading,
        "canceled refresh without background event should clear loading state"
    );
    assert_eq!(
        app.panel_refresh_job_id_at(panel_index),
        None,
        "canceled refresh should clear tracked refresh job id"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}
