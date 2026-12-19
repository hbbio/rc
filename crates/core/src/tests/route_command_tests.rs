use super::*;

fn select_tree_path(app: &mut AppState, path: &Path) {
    let Some(Route::Tree(tree)) = app.routes.last_mut() else {
        panic!("top route should be tree");
    };
    assert!(
        tree.select_path(path),
        "tree should contain {}",
        path.display()
    );
}

fn take_single_run_job_request(app: &mut AppState) -> JobRequest {
    let commands = app.take_pending_worker_commands();
    let mut move_request = None;
    for command in commands {
        if let WorkerCommand::Run(job) = command
            && matches!(&job.request, JobRequest::Move { .. })
        {
            assert!(
                move_request.is_none(),
                "move should queue only one move request per dialog submission"
            );
            move_request = Some(job.request);
        }
    }
    move_request.expect("move should dispatch run worker command")
}

fn set_active_panel_cursor_to_path(app: &mut AppState, target: &Path) {
    let index = app
        .active_panel()
        .entries
        .iter()
        .position(|entry| entry.path == *target)
        .unwrap_or_else(|| panic!("target should exist in active panel: {}", target.display()));
    app.active_panel_mut().cursor = index;
}

#[test]
fn copy_selected_path_queues_its_absolute_clipboard_text() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-copy-selected-path-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");
    let selected = root.join("selected file.txt");
    fs::write(&selected, "data").expect("selected fixture should be writable");

    let mut app = app_with_loaded_panels(root.clone());
    set_active_panel_cursor_to_path(&mut app, &selected);
    app.apply(AppCommand::EnterXMap)
        .expect("xmap mode should activate");
    app.apply(AppCommand::CopySelectedPath)
        .expect("clipboard request should be queued");

    assert_eq!(app.key_context(), KeyContext::FileManager);
    assert_eq!(
        app.take_pending_clipboard_copy_requests(),
        vec![ClipboardCopyRequest {
            text: selected
                .to_str()
                .expect("temporary path should be valid UTF-8")
                .to_string(),
            success_message: "Copied selected path to clipboard",
        }]
    );
    assert!(app.status_line.contains("Copying selected path"));

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn copy_selected_parent_from_a_relative_initial_path_uses_its_resolved_path() {
    let current_dir = env::current_dir().expect("current directory should resolve");
    let expected_parent = current_dir
        .parent()
        .expect("test directory should have a parent")
        .to_path_buf();
    let mut app = AppState::new(PathBuf::from(".")).expect("app should initialize");

    assert_eq!(app.active_panel().cwd, current_dir);
    app.active_panel_mut()
        .refresh()
        .expect("relative panel listing should refresh");
    let selected = app
        .active_panel()
        .selected_entry()
        .expect("parent entry should be selected");
    assert!(selected.is_parent());
    assert_eq!(selected.path, expected_parent);

    app.apply(AppCommand::CopySelectedPath)
        .expect("parent path should be queued for copying");

    assert_eq!(
        app.take_pending_clipboard_copy_requests(),
        vec![ClipboardCopyRequest {
            text: expected_parent
                .to_str()
                .expect("parent path should be valid UTF-8")
                .to_string(),
            success_message: "Copied selected path to clipboard",
        }]
    );
}

#[test]
fn copy_selected_path_reports_an_empty_panel_without_queuing_output() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-copy-selected-path-empty-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");
    let mut app = AppState::new(root.clone()).expect("app should initialize");

    app.apply(AppCommand::CopySelectedPath)
        .expect("empty clipboard command should be handled");

    assert!(app.take_pending_clipboard_copy_requests().is_empty());
    assert_eq!(app.status_line, "No entry selected");

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn tree_screen_selects_directory_for_active_panel() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-tree-screen-{stamp}"));
    let branch = root.join("branch");
    fs::create_dir_all(&branch).expect("must create temp tree");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.apply(AppCommand::OpenTree)
        .expect("tree screen should open");
    drain_background(&mut app);
    assert_eq!(app.key_context(), KeyContext::Tree);

    let Some(Route::Tree(tree)) = app.routes.last_mut() else {
        panic!("top route should be tree");
    };
    assert!(tree.select_path(&branch));

    app.apply(AppCommand::TreeOpenEntry)
        .expect("tree open should succeed");
    assert_eq!(app.key_context(), KeyContext::FileManager);
    assert_eq!(app.active_panel().cwd, branch);

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn renmov_single_file_default_name_queues_plain_move() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-renmov-single-move-{stamp}"));
    let destination = root.join("destination");
    fs::create_dir_all(&destination).expect("destination should exist");
    let source_file = root.join("demo.txt");
    fs::write(&source_file, "data").expect("source fixture should be writable");

    let mut app = app_with_loaded_panels(root.clone());
    app.settings_mut().confirmation.confirm_overwrite = false;
    app.apply(AppCommand::SwitchPanel)
        .expect("switch should move focus");
    app.set_active_panel_directory(destination.clone())
        .expect("right panel should move");
    app.apply(AppCommand::SwitchPanel)
        .expect("switch back focus");
    set_active_panel_cursor_to_path(&mut app, &source_file);

    app.apply(AppCommand::Move)
        .expect("move dialog should open");
    let second_default = match app.top_route() {
        Route::Dialog(dialog) => {
            let DialogKind::PairInput(pair_input) = &dialog.kind else {
                panic!("renmov should open pair-input dialog");
            };
            assert!(matches!(
                dialog.action(),
                Some(PendingDialogAction::RenMov(_))
            ));
            pair_input.second_value.clone()
        }
        _ => panic!("renmov should open dialog"),
    };
    app.finish_dialog(DialogResult::PairInputSubmitted {
        first: destination.to_string_lossy().into_owned(),
        second: second_default,
    });

    let request = take_single_run_job_request(&mut app);
    let JobRequest::Move {
        sources,
        destination_dir,
        destination_names,
        ..
    } = request
    else {
        panic!("move command should dispatch move request");
    };
    assert_eq!(sources, vec![source_file.clone()]);
    assert_eq!(destination_dir, destination);
    assert!(
        destination_names.is_none(),
        "unchanged name should use default move request"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[cfg(unix)]
#[test]
fn renmov_single_file_with_wildcards_uses_its_default_as_a_literal_name() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-renmov-single-literal-{stamp}"));
    let destination = root.join("destination");
    fs::create_dir_all(&destination).expect("destination should exist");
    let source_file = root.join("a*b*c");
    fs::write(&source_file, "data").expect("source fixture should be writable");

    let mut app = app_with_loaded_panels(root.clone());
    app.settings_mut().confirmation.confirm_overwrite = false;
    app.apply(AppCommand::SwitchPanel)
        .expect("switch should move focus");
    app.set_active_panel_directory(destination.clone())
        .expect("right panel should move");
    app.apply(AppCommand::SwitchPanel)
        .expect("switch back focus");
    set_active_panel_cursor_to_path(&mut app, &source_file);

    app.apply(AppCommand::Move)
        .expect("move dialog should open");
    app.finish_dialog(DialogResult::PairInputSubmitted {
        first: destination.to_string_lossy().into_owned(),
        second: String::from("renamed.txt"),
    });

    let request = take_single_run_job_request(&mut app);
    let JobRequest::Move {
        sources,
        destination_names,
        ..
    } = request
    else {
        panic!("move command should dispatch move request");
    };
    assert_eq!(sources, vec![source_file]);
    assert_eq!(
        destination_names,
        Some(vec!["renamed.txt".into()]),
        "literal wildcard characters in the source name must not enable pattern matching"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[cfg(unix)]
#[test]
fn renmov_single_file_preserves_literal_whitespace_in_its_default_name() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-renmov-single-whitespace-{stamp}"));
    let destination = root.join("destination");
    fs::create_dir_all(&destination).expect("destination should exist");
    let source_file = root.join(" demo.txt ");
    fs::write(&source_file, "data").expect("source fixture should be writable");

    let mut app = app_with_loaded_panels(root.clone());
    app.settings_mut().confirmation.confirm_overwrite = false;
    app.apply(AppCommand::SwitchPanel)
        .expect("switch should move focus");
    app.set_active_panel_directory(destination.clone())
        .expect("right panel should move");
    app.apply(AppCommand::SwitchPanel)
        .expect("switch back focus");
    set_active_panel_cursor_to_path(&mut app, &source_file);

    app.apply(AppCommand::Move)
        .expect("move dialog should open");
    app.finish_dialog(DialogResult::PairInputSubmitted {
        first: destination.to_string_lossy().into_owned(),
        second: String::from("renamed.txt"),
    });

    let request = take_single_run_job_request(&mut app);
    let JobRequest::Move {
        destination_names, ..
    } = request
    else {
        panic!("move command should dispatch move request");
    };
    assert_eq!(
        destination_names,
        Some(vec!["renamed.txt".into()]),
        "literal whitespace in the source name must be preserved while matching the default"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn renmov_multiple_selection_can_rename_by_wildcard_pattern() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-renmov-multi-rename-{stamp}"));
    let destination = root.join("destination");
    fs::create_dir_all(&destination).expect("destination should exist");
    let source_root = root;
    let first = source_root.join("first.txt");
    let second = source_root.join("second.txt");
    fs::write(&first, "a").expect("first source fixture should be writable");
    fs::write(&second, "b").expect("second source fixture should be writable");

    let mut app = app_with_loaded_panels(source_root.clone());
    app.settings_mut().confirmation.confirm_overwrite = false;
    app.apply(AppCommand::SwitchPanel)
        .expect("switch should move focus");
    app.set_active_panel_directory(destination.clone())
        .expect("right panel should move");
    app.apply(AppCommand::SwitchPanel)
        .expect("switch back focus");
    set_active_panel_cursor_to_path(&mut app, &first);
    app.apply(AppCommand::ToggleTag)
        .expect("first item should be taggable");
    set_active_panel_cursor_to_path(&mut app, &second);
    app.apply(AppCommand::ToggleTag)
        .expect("second item should be taggable");

    app.apply(AppCommand::Move)
        .expect("move dialog should open");
    let Route::Dialog(dialog) = app.top_route() else {
        panic!("renmov should open dialog");
    };
    assert!(matches!(
        dialog.action(),
        Some(PendingDialogAction::RenMov(_))
    ));
    app.finish_dialog(DialogResult::PairInputSubmitted {
        first: destination.to_string_lossy().into_owned(),
        second: String::from("*.txt.bak"),
    });

    let request = take_single_run_job_request(&mut app);
    let JobRequest::Move {
        sources,
        destination_dir,
        destination_names,
        ..
    } = request
    else {
        panic!("move command should dispatch move request");
    };
    assert_eq!(
        sources,
        vec![first.clone(), second.clone()],
        "tagged operation order should be preserved"
    );
    assert_eq!(destination_dir, destination);
    assert_eq!(
        destination_names.expect("pattern rename should provide names"),
        vec!["first.txt.bak", "second.txt.bak"]
    );

    fs::remove_dir_all(&source_root).expect("must remove temp root");
}

#[test]
fn closing_tree_cancels_its_exact_build_job() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-tree-close-cancel-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp tree");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.apply(AppCommand::OpenTree)
        .expect("tree screen should open");
    let tree_job_id = match app.top_route() {
        Route::Tree(tree) => tree.scan_job_id().expect("tree scan should be pending"),
        _ => panic!("top route should be tree"),
    };

    app.apply(AppCommand::CloseTree)
        .expect("tree screen should close");
    assert_eq!(app.key_context(), KeyContext::FileManager);
    let commands = app.take_pending_worker_commands();
    assert!(commands.iter().any(|command| matches!(
        command,
        WorkerCommand::Cancel(job_id) if *job_id == tree_job_id
    )));

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn stale_tree_completion_cannot_replace_reopened_tree() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-tree-stale-{stamp}"));
    let branch = root.join("branch");
    fs::create_dir_all(&branch).expect("must create temp tree");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.apply(AppCommand::OpenTree)
        .expect("first tree screen should open");
    let first_job_id = match app.top_route() {
        Route::Tree(tree) => tree.scan_job_id().expect("tree scan should be pending"),
        _ => panic!("top route should be tree"),
    };
    app.apply(AppCommand::CloseTree)
        .expect("first tree screen should close");
    app.apply(AppCommand::OpenTree)
        .expect("second tree screen should open");
    let second_job_id = match app.top_route() {
        Route::Tree(tree) => tree.scan_job_id().expect("tree scan should be pending"),
        _ => panic!("top route should be tree"),
    };
    assert_ne!(first_job_id, second_job_id);

    let cancel_flag = AtomicBool::new(false);
    let stale_event = build_tree_ready_event(first_job_id, root.clone(), 4, 64, &cancel_flag)
        .expect("stale tree event should build");
    app.handle_background_event(stale_event);
    let Route::Tree(tree) = app.top_route() else {
        panic!("reopened tree should remain active");
    };
    assert!(tree.is_loading(), "stale result must not finish new tree");
    assert_eq!(tree.entries().len(), 1, "stale entries must be ignored");

    let current_event = build_tree_ready_event(second_job_id, root.clone(), 4, 64, &cancel_flag)
        .expect("current tree event should build");
    app.handle_background_event(current_event);
    let Route::Tree(tree) = app.top_route() else {
        panic!("reopened tree should remain active");
    };
    assert!(!tree.is_loading());
    assert!(tree.entries().iter().any(|entry| entry.path == branch));

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn tree_build_failure_is_retained_by_the_active_route() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-tree-failure-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp tree");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.apply(AppCommand::OpenTree)
        .expect("tree screen should open");
    let job_id = match app.top_route() {
        Route::Tree(tree) => tree.scan_job_id().expect("tree scan should be pending"),
        _ => panic!("top route should be tree"),
    };
    app.handle_job_event(JobEvent::Finished {
        id: job_id,
        result: Err(JobError::from_io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "tree fixture denied",
        ))),
    });

    let Route::Tree(tree) = app.top_route() else {
        panic!("tree route should remain active after failure");
    };
    assert!(matches!(
        tree.load_state(),
        TreeLoadState::Failed(message) if message.contains("tree fixture denied")
    ));
    assert!(app.status_line.contains("Directory tree failed"));

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn tree_commands_navigate_search_rescan_and_forget_cached_subtrees() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-tree-actions-{stamp}"));
    let alpha = root.join("alpha");
    let alpha_child = alpha.join("child");
    let beta = root.join("beta");
    fs::create_dir_all(&alpha_child).expect("must create alpha subtree");
    fs::create_dir_all(&beta).expect("must create beta subtree");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.apply(AppCommand::OpenTree)
        .expect("tree screen should open");
    drain_background(&mut app);

    app.apply(AppCommand::Navigate(
        NavigationTarget::Tree,
        NavigationMotion::Right,
    ))
    .expect("right should select first child");
    assert_eq!(
        match app.top_route() {
            Route::Tree(tree) => tree.selected_entry().map(|entry| &entry.path),
            _ => None,
        },
        Some(&alpha)
    );
    app.apply(AppCommand::Navigate(
        NavigationTarget::Tree,
        NavigationMotion::Down,
    ))
    .expect("down should select next sibling");
    assert_eq!(
        match app.top_route() {
            Route::Tree(tree) => tree.selected_entry().map(|entry| &entry.path),
            _ => None,
        },
        Some(&beta)
    );
    app.apply(AppCommand::TreeSearchAppend('a'))
        .expect("incremental search should run");
    assert_eq!(
        match app.top_route() {
            Route::Tree(tree) => tree.selected_entry().map(|entry| &entry.path),
            _ => None,
        },
        Some(&alpha)
    );
    app.apply(AppCommand::TreeSearchBackspace)
        .expect("search should clear");
    app.apply(AppCommand::TreeToggleNavigation)
        .expect("navigation mode should toggle");
    assert!(matches!(
        app.top_route(),
        Route::Tree(tree) if tree.navigation_mode() == TreeNavigationMode::Static
    ));

    let added = alpha.join("added");
    fs::create_dir_all(&added).expect("must create rescan fixture");
    select_tree_path(&mut app, &alpha);
    app.apply(AppCommand::TreeRescan)
        .expect("first selected rescan should queue");
    let first_rescan = match app.top_route() {
        Route::Tree(tree) => tree.scan_job_id().expect("rescan should be pending"),
        _ => panic!("top route should be tree"),
    };
    app.apply(AppCommand::TreeRescan)
        .expect("second selected rescan should supersede first");
    let second_rescan = match app.top_route() {
        Route::Tree(tree) => tree.scan_job_id().expect("rescan should be pending"),
        _ => panic!("top route should be tree"),
    };
    assert_ne!(first_rescan, second_rescan);
    let commands = app.take_pending_worker_commands();
    assert!(commands.iter().any(|command| matches!(
        command,
        WorkerCommand::Cancel(job_id) if *job_id == first_rescan
    )));
    assert!(commands.iter().any(|command| matches!(
        command,
        WorkerCommand::Run(job)
            if job.id == second_rescan
                && matches!(&job.request, JobRequest::BuildTree { root, .. } if root == &alpha)
    )));
    app.restore_pending_worker_commands(commands);
    drain_background(&mut app);
    assert!(matches!(
        app.top_route(),
        Route::Tree(tree) if tree.entries().iter().any(|entry| entry.path == added)
    ));

    select_tree_path(&mut app, &alpha);
    app.apply(AppCommand::TreeForget)
        .expect("forget should remove cached subtree");
    assert!(matches!(
        app.top_route(),
        Route::Tree(tree)
            if tree.entries().iter().all(|entry| entry.path != alpha && entry.path != alpha_child)
    ));

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn tree_filesystem_actions_use_existing_jobs_and_refresh_the_cache() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let sandbox = env::temp_dir().join(format!("rc-tree-file-actions-{stamp}"));
    let root = sandbox.join("root");
    let destination = sandbox.join("destination");
    let copy_source = root.join("copy-source");
    let move_source = root.join("move-source");
    let mkdir_parent = root.join("mkdir-parent");
    let delete_target = root.join("delete-target");
    for path in [
        &copy_source,
        &move_source,
        &mkdir_parent,
        &delete_target,
        &destination,
    ] {
        fs::create_dir_all(path).expect("must create tree operation fixture");
    }

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.settings_mut().confirmation.confirm_overwrite = false;
    app.panels[1].cwd = destination.clone();
    app.panels[1]
        .refresh()
        .expect("passive panel destination should load");
    app.apply(AppCommand::OpenTree)
        .expect("tree screen should open");
    drain_background(&mut app);

    select_tree_path(&mut app, &copy_source);
    app.apply(AppCommand::TreeCopy)
        .expect("tree copy dialog should open");
    app.apply(AppCommand::DialogAccept)
        .expect("tree copy destination should submit");
    drain_background(&mut app);
    assert!(destination.join("copy-source").is_dir());
    assert!(copy_source.is_dir(), "copy must preserve the source");

    select_tree_path(&mut app, &move_source);
    app.apply(AppCommand::TreeMove)
        .expect("tree move dialog should open");
    app.apply(AppCommand::DialogAccept)
        .expect("tree move destination should submit");
    drain_background(&mut app);
    assert!(destination.join("move-source").is_dir());
    assert!(!move_source.exists());
    assert!(matches!(
        app.top_route(),
        Route::Tree(tree) if tree.entries().iter().all(|entry| entry.path != move_source)
    ));

    select_tree_path(&mut app, &mkdir_parent);
    app.apply(AppCommand::TreeMkdir)
        .expect("tree mkdir dialog should open");
    for ch in "child".chars() {
        app.apply(AppCommand::DialogInputChar(ch))
            .expect("mkdir name should be editable");
    }
    app.apply(AppCommand::DialogAccept)
        .expect("tree mkdir should submit");
    drain_background(&mut app);
    let created = mkdir_parent.join("child");
    assert!(created.is_dir());
    assert!(matches!(
        app.top_route(),
        Route::Tree(tree) if tree.entries().iter().any(|entry| entry.path == created)
    ));
    assert_eq!(
        app.active_panel().cwd,
        root,
        "tree mkdir should update the tree without navigating the underlying panel"
    );

    select_tree_path(&mut app, &delete_target);
    app.apply(AppCommand::TreeDelete)
        .expect("tree delete confirmation should open");
    app.apply(AppCommand::DialogAccept)
        .expect("tree delete should confirm");
    drain_background(&mut app);
    assert!(!delete_target.exists());
    assert!(matches!(
        app.top_route(),
        Route::Tree(tree) if tree.entries().iter().all(|entry| entry.path != delete_target)
    ));

    fs::remove_dir_all(&sandbox).expect("must remove temp sandbox");
}

#[test]
fn tree_destructive_actions_protect_the_scan_root() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-tree-root-protection-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");
    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.apply(AppCommand::OpenTree)
        .expect("tree screen should open");
    drain_background(&mut app);

    for (command, expected_status) in [
        (AppCommand::TreeForget, "cannot be forgotten"),
        (AppCommand::TreeMove, "cannot be moved"),
        (AppCommand::TreeDelete, "cannot be deleted"),
    ] {
        app.apply(command).expect("root protection should apply");
        assert!(app.status_line.contains(expected_status));
        assert!(matches!(app.top_route(), Route::Tree(_)));
    }
    assert!(app.take_pending_worker_commands().is_empty());

    fs::remove_dir_all(&root).expect("must remove temp root");
}

fn submit_hotlist_entry(app: &mut AppState, label: &str, path: &Path) {
    app.finish_dialog(DialogResult::PairInputSubmitted {
        first: label.to_string(),
        second: path.to_string_lossy().into_owned(),
    });
}

#[test]
fn hotlist_supports_add_edit_confirmed_remove_and_open() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-hotlist-{stamp}"));
    let branch = root.join("branch");
    fs::create_dir_all(&branch).expect("must create temp tree");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.apply(AppCommand::OpenHotlist)
        .expect("hotlist should open");
    app.apply(AppCommand::HotlistAddCurrentDirectory)
        .expect("hotlist add should succeed");
    assert_eq!(app.key_context(), KeyContext::Input);
    submit_hotlist_entry(&mut app, "Project root", &root);
    let canonical_root = fs::canonicalize(&root).expect("root should canonicalize");
    assert_eq!(
        app.hotlist(),
        std::slice::from_ref(&HotlistEntry::new("Project root", canonical_root.clone()))
    );

    {
        let panel = app.active_panel_mut();
        panel.cwd = branch.clone();
        panel.refresh().expect("panel should refresh");
    }
    app.apply(AppCommand::HotlistAddCurrentDirectory)
        .expect("hotlist add should succeed");
    submit_hotlist_entry(&mut app, "Branch", &branch);
    let canonical_branch = fs::canonicalize(&branch).expect("branch should canonicalize");
    assert_eq!(
        app.hotlist(),
        &[
            HotlistEntry::new("Project root", canonical_root.clone()),
            HotlistEntry::new("Branch", canonical_branch.clone()),
        ]
    );

    app.hotlist_cursor = 0;
    app.apply(AppCommand::HotlistEditSelected)
        .expect("hotlist edit should open");
    submit_hotlist_entry(&mut app, "Workspace", &root);
    assert_eq!(app.hotlist()[0].label, "Workspace");

    app.apply(AppCommand::HotlistRemoveSelected)
        .expect("hotlist removal confirmation should open");
    assert!(matches!(app.top_route(), Route::Dialog(_)));
    app.finish_dialog(DialogResult::ConfirmDeclined);
    assert_eq!(app.hotlist().len(), 2);
    app.apply(AppCommand::HotlistRemoveSelected)
        .expect("hotlist removal confirmation should reopen");
    app.finish_dialog(DialogResult::ConfirmAccepted);
    assert_eq!(
        app.hotlist(),
        std::slice::from_ref(&HotlistEntry::new("Branch", canonical_branch.clone()))
    );
    assert_eq!(app.hotlist_cursor, 0);

    app.hotlist_cursor = 0;
    app.apply(AppCommand::HotlistOpenEntry)
        .expect("hotlist open should succeed");
    assert_eq!(app.key_context(), KeyContext::FileManager);
    assert_eq!(app.active_panel().cwd, canonical_branch);

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn hotlist_rejects_duplicate_labels_paths_and_invalid_directories() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-hotlist-validation-{stamp}"));
    let branch = root.join("branch");
    let file = root.join("file.txt");
    fs::create_dir_all(&branch).expect("must create temp tree");
    fs::write(&file, "not a directory").expect("must create file fixture");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.apply(AppCommand::OpenHotlist)
        .expect("hotlist should open");
    app.apply(AppCommand::HotlistAddCurrentDirectory)
        .expect("hotlist add should open");
    submit_hotlist_entry(&mut app, "Alpha", &root);
    assert_eq!(app.hotlist().len(), 1);

    app.apply(AppCommand::HotlistAddCurrentDirectory)
        .expect("second add should open");
    app.finish_dialog(DialogResult::PairInputSubmitted {
        first: String::from("   "),
        second: branch.to_string_lossy().into_owned(),
    });
    assert!(app.status_line.contains("label cannot be empty"));
    assert_eq!(app.key_context(), KeyContext::Input);

    app.finish_dialog(DialogResult::PairInputSubmitted {
        first: String::from("Beta"),
        second: String::from("  "),
    });
    assert!(app.status_line.contains("directory cannot be empty"));
    assert_eq!(app.key_context(), KeyContext::Input);

    submit_hotlist_entry(&mut app, " alpha ", &branch);
    assert!(app.status_line.contains("label already exists"));
    assert_eq!(app.key_context(), KeyContext::Input);
    assert_eq!(app.hotlist().len(), 1);

    submit_hotlist_entry(&mut app, "Beta", &root.join("."));
    assert!(app.status_line.contains("directory already exists"));
    assert_eq!(app.key_context(), KeyContext::Input);

    submit_hotlist_entry(&mut app, "Beta", &root.join("missing"));
    assert!(app.status_line.contains("does not exist"));
    assert_eq!(app.key_context(), KeyContext::Input);

    submit_hotlist_entry(&mut app, "Beta", &file);
    assert!(app.status_line.contains("not a directory"));
    assert_eq!(app.key_context(), KeyContext::Input);

    submit_hotlist_entry(&mut app, "Beta", &branch);
    assert_eq!(app.key_context(), KeyContext::Hotlist);
    assert_eq!(app.hotlist().len(), 2);

    app.hotlist_cursor = 1;
    app.apply(AppCommand::HotlistEditSelected)
        .expect("hotlist edit should open");
    submit_hotlist_entry(&mut app, "ALPHA", &branch);
    assert!(app.status_line.contains("label already exists"));
    assert_eq!(app.key_context(), KeyContext::Input);
    submit_hotlist_entry(&mut app, "Beta", &branch);
    assert_eq!(app.key_context(), KeyContext::Hotlist);

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn hotlist_removal_can_skip_confirmation_and_clamps_cursor() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-hotlist-remove-{stamp}"));
    let first = root.join("first");
    let second = root.join("second");
    fs::create_dir_all(&first).expect("must create first directory");
    fs::create_dir_all(&second).expect("must create second directory");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.settings_mut().configuration.hotlist = vec![
        HotlistEntry::new("First", first),
        HotlistEntry::new("Second", second),
    ];
    app.settings_mut().confirmation.confirm_hotlist_delete = false;
    app.apply(AppCommand::OpenHotlist)
        .expect("hotlist should open");
    app.hotlist_cursor = 1;
    app.apply(AppCommand::HotlistRemoveSelected)
        .expect("hotlist removal should succeed");

    assert_eq!(app.hotlist().len(), 1);
    assert_eq!(app.hotlist_cursor, 0);
    assert_eq!(app.key_context(), KeyContext::Hotlist);

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn opening_missing_hotlist_entry_keeps_route_and_explains_failure() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-hotlist-open-missing-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.settings_mut().configuration.hotlist =
        vec![HotlistEntry::new("Missing", root.join("missing"))];
    app.apply(AppCommand::OpenHotlist)
        .expect("hotlist should open");
    app.apply(AppCommand::HotlistOpenEntry)
        .expect("hotlist open should report failure");

    assert!(app.status_line.contains("does not exist"));
    assert_eq!(app.key_context(), KeyContext::Hotlist);

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn stale_hotlist_edit_cannot_overwrite_a_changed_entry() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-hotlist-stale-edit-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    app.settings_mut().configuration.hotlist = vec![HotlistEntry::new("Original", root.clone())];
    app.apply(AppCommand::OpenHotlist)
        .expect("hotlist should open");
    app.apply(AppCommand::HotlistEditSelected)
        .expect("hotlist editor should open");
    app.settings_mut().configuration.hotlist[0].label = String::from("Externally changed");
    submit_hotlist_entry(&mut app, "Replacement", &root);

    assert_eq!(app.hotlist()[0].label, "Externally changed");
    assert!(app.status_line.contains("selection changed"));
    assert_eq!(app.key_context(), KeyContext::Hotlist);

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn xmap_mode_applies_to_next_file_manager_command_only() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-xmap-mode-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");

    let mut app = AppState::new(root.clone()).expect("app should initialize");
    assert_eq!(app.key_context(), KeyContext::FileManager);
    app.apply(AppCommand::EnterXMap)
        .expect("xmap mode should activate");
    assert_eq!(app.key_context(), KeyContext::FileManagerXMap);
    app.apply(AppCommand::Navigate(
        NavigationTarget::FileManager,
        NavigationMotion::Down,
    ))
    .expect("next command should execute");
    assert_eq!(app.key_context(), KeyContext::FileManager);

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn resolve_external_editor_command_prefers_editor_over_visual() {
    let editor = resolve_external_editor_command_with_lookup(
        Some("  hx --wait  "),
        |name| match name {
            "EDITOR" => Some(String::from("  nvim  ")),
            "VISUAL" => Some(String::from("vim")),
            _ => None,
        },
        |_| false,
    );
    assert_eq!(editor, Some(String::from("hx --wait")));
}

#[test]
fn resolve_external_editor_command_uses_env_then_path_probe() {
    let editor = resolve_external_editor_command_with_lookup(
        None,
        |name| match name {
            "EDITOR" => Some(String::from("  ")),
            "VISUAL" => Some(String::from(" code --wait ")),
            _ => None,
        },
        |_| false,
    );
    assert_eq!(editor, Some(String::from("code --wait")));

    let probed =
        resolve_external_editor_command_with_lookup(None, |_| None, |name| matches!(name, "vim"));
    assert_eq!(probed, Some(String::from("vim")));

    let missing = resolve_external_editor_command_with_lookup(None, |_| None, |_| false);
    assert_eq!(missing, None);
}

#[cfg(unix)]
#[test]
fn executable_candidate_requires_execute_bit() {
    use std::os::unix::fs::PermissionsExt;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time should be monotonic")
        .as_nanos();
    let root = env::temp_dir().join(format!("rc-editor-path-probe-{stamp}"));
    fs::create_dir_all(&root).expect("must create temp root");
    let editor = root.join("vim");
    fs::write(&editor, "#!/bin/sh\n").expect("editor fixture should be writable");

    fs::set_permissions(&editor, fs::Permissions::from_mode(0o644))
        .expect("permissions should be writable");
    assert!(
        !executable_candidate_exists(&root, "vim"),
        "non-executable files should not satisfy PATH probing"
    );

    fs::set_permissions(&editor, fs::Permissions::from_mode(0o755))
        .expect("permissions should be writable");
    assert!(
        executable_candidate_exists(&root, "vim"),
        "executable files should satisfy PATH probing"
    );

    fs::remove_dir_all(&root).expect("must remove temp root");
}

#[test]
fn windows_direct_execution_excludes_association_backed_pathext_formats() {
    for extension in ["COM", "exe", "Bat", "cmd"] {
        assert!(windows_extension_is_directly_runnable(Some(extension)));
    }
    for extension in ["VBS", "VBE", "JS", "JSE", "WSF", "WSH", "MSC", "PS1"] {
        assert!(
            !windows_extension_is_directly_runnable(Some(extension)),
            "{extension} requires an interpreter or file association"
        );
    }
    assert!(!windows_extension_is_directly_runnable(None));
}

#[test]
fn app_command_mapping_is_context_aware() {
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenHelp),
        Some(AppCommand::OpenHelp)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Help, &KeyCommand::Quit),
        Some(AppCommand::CloseHelp)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Help, &KeyCommand::HelpBack),
        Some(AppCommand::HelpBack)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenUserMenu),
        Some(AppCommand::OpenUserMenu)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenMenuBar),
        Some(AppCommand::OpenMenuBar)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManagerXMap, &KeyCommand::PanelInfo),
        Some(AppCommand::SetOtherPanelView(PanelViewMode::Info))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManagerXMap, &KeyCommand::PanelQuickView),
        Some(AppCommand::SetOtherPanelView(PanelViewMode::QuickView))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManagerXMap, &KeyCommand::CopySelectedPath),
        Some(AppCommand::CopySelectedPath)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Menu, &KeyCommand::CursorUp),
        Some(AppCommand::Navigate(
            NavigationTarget::Menu,
            NavigationMotion::Up,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Menu, &KeyCommand::CursorDown),
        Some(AppCommand::Navigate(
            NavigationTarget::Menu,
            NavigationMotion::Down,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Menu, &KeyCommand::CursorLeft),
        Some(AppCommand::Navigate(
            NavigationTarget::Menu,
            NavigationMotion::Left,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Menu, &KeyCommand::CursorRight),
        Some(AppCommand::Navigate(
            NavigationTarget::Menu,
            NavigationMotion::Right,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Menu, &KeyCommand::DialogAccept),
        Some(AppCommand::MenuAccept)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Menu, &KeyCommand::DialogCancel),
        Some(AppCommand::CloseMenu)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::CursorUp),
        Some(AppCommand::Navigate(
            NavigationTarget::FileManager,
            NavigationMotion::Up,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::CursorLeft),
        Some(AppCommand::Navigate(
            NavigationTarget::FileManager,
            NavigationMotion::Left,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::CursorRight),
        Some(AppCommand::Navigate(
            NavigationTarget::FileManager,
            NavigationMotion::Right,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenEntry),
        Some(AppCommand::OpenEntry)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::ViewEntry),
        Some(AppCommand::ViewEntry)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::EditEntry),
        Some(AppCommand::EditEntry)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::QuickCd),
        Some(AppCommand::OpenQuickCd)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Listbox, &KeyCommand::CursorUp),
        Some(AppCommand::DialogListboxUp)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Input, &KeyCommand::CursorUp),
        Some(AppCommand::DialogListboxUp)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Input, &KeyCommand::CursorDown),
        Some(AppCommand::DialogListboxDown)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Listbox, &KeyCommand::OpenInputDialog),
        Some(AppCommand::PanelizePresetAdd)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Listbox, &KeyCommand::OpenConfirmDialog),
        Some(AppCommand::PanelizePresetEdit)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Listbox, &KeyCommand::Delete),
        Some(AppCommand::PanelizePresetRemove)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::DialogAccept),
        Some(AppCommand::DialogAccept)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::ToggleTag),
        Some(AppCommand::ToggleTag)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::SortNext),
        Some(AppCommand::SortNext)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::CycleListingFormat),
        Some(AppCommand::CycleListingFormat)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenListingFormat),
        Some(AppCommand::OpenListingFormat)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenSortOrder),
        Some(AppCommand::OpenSortOrder)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenPanelFilter),
        Some(AppCommand::OpenPanelFilter)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::Copy),
        Some(AppCommand::Copy)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::Move),
        Some(AppCommand::Move)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::Delete),
        Some(AppCommand::Delete)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::CancelJob),
        Some(AppCommand::CancelJob)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenJobs),
        Some(AppCommand::OpenJobsScreen)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenFindDialog),
        Some(AppCommand::OpenFindDialog)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FindResults, &KeyCommand::CursorDown),
        Some(AppCommand::Navigate(
            NavigationTarget::FindResults,
            NavigationMotion::Down,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FindResults, &KeyCommand::OpenEntry),
        Some(AppCommand::FindResultsOpenEntry)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FindResults, &KeyCommand::OpenPanelizeDialog),
        Some(AppCommand::FindResultsPanelize)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FindResults, &KeyCommand::CancelJob),
        Some(AppCommand::CancelJob)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FindResults, &KeyCommand::FindAgain),
        Some(AppCommand::FindResultsAgain)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FindResults, &KeyCommand::FindTogglePause),
        Some(AppCommand::FindResultsTogglePause)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FindDialog, &KeyCommand::OpenTree),
        Some(AppCommand::FindDialogBrowse)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FindResults, &KeyCommand::Quit),
        Some(AppCommand::CloseFindResults)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenTree),
        Some(AppCommand::OpenTree)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::CursorUp),
        Some(AppCommand::Navigate(
            NavigationTarget::Tree,
            NavigationMotion::Up,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::OpenEntry),
        Some(AppCommand::TreeOpenEntry)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::CursorLeft),
        Some(AppCommand::Navigate(
            NavigationTarget::Tree,
            NavigationMotion::Left,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::Reread),
        Some(AppCommand::TreeRescan)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::Forget),
        Some(AppCommand::TreeForget)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::ToggleNavigation),
        Some(AppCommand::TreeToggleNavigation)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::Copy),
        Some(AppCommand::TreeCopy)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::Move),
        Some(AppCommand::TreeMove)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::OpenInputDialog),
        Some(AppCommand::TreeMkdir)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::Delete),
        Some(AppCommand::TreeDelete)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::Search),
        Some(AppCommand::TreeSearchNext)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::DialogBackspace),
        Some(AppCommand::TreeSearchBackspace)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Tree, &KeyCommand::Quit),
        Some(AppCommand::CloseTree)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenHotlist),
        Some(AppCommand::OpenHotlist)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenPanelizeDialog),
        Some(AppCommand::OpenPanelizeDialog)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::OpenSkinDialog),
        Some(AppCommand::OpenSkinDialog)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManager, &KeyCommand::EnterXMap),
        Some(AppCommand::EnterXMap)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Hotlist, &KeyCommand::AddHotlist),
        Some(AppCommand::HotlistAddCurrentDirectory)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::FileManagerXMap, &KeyCommand::AddHotlist),
        Some(AppCommand::HotlistAddCurrentDirectory)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Hotlist, &KeyCommand::EditHotlist),
        Some(AppCommand::HotlistEditSelected)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Hotlist, &KeyCommand::RemoveHotlist),
        Some(AppCommand::HotlistRemoveSelected)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Hotlist, &KeyCommand::OpenEntry),
        Some(AppCommand::HotlistOpenEntry)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Hotlist, &KeyCommand::Quit),
        Some(AppCommand::CloseHotlist)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Jobs, &KeyCommand::CursorUp),
        Some(AppCommand::Navigate(
            NavigationTarget::Jobs,
            NavigationMotion::Up,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Jobs, &KeyCommand::CursorDown),
        Some(AppCommand::Navigate(
            NavigationTarget::Jobs,
            NavigationMotion::Down,
        ))
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Jobs, &KeyCommand::CloseJobs),
        Some(AppCommand::CloseJobsScreen)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Viewer, &KeyCommand::Quit),
        Some(AppCommand::CloseViewer)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Viewer, &KeyCommand::Search),
        Some(AppCommand::ViewerSearchForward)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Viewer, &KeyCommand::SearchBackward),
        Some(AppCommand::ViewerSearchBackward)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Viewer, &KeyCommand::SearchContinue),
        Some(AppCommand::ViewerSearchContinue)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Viewer, &KeyCommand::SearchContinueBackward),
        Some(AppCommand::ViewerSearchContinueBackward)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Viewer, &KeyCommand::Goto),
        Some(AppCommand::ViewerGoto)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Viewer, &KeyCommand::ToggleWrap),
        Some(AppCommand::ViewerToggleWrap)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::Viewer, &KeyCommand::ToggleHex),
        Some(AppCommand::ViewerToggleHex)
    );
    assert_eq!(
        AppCommand::from_key_command(KeyContext::ViewerHex, &KeyCommand::ToggleHex),
        Some(AppCommand::ViewerToggleHex)
    );
}

fn renmov_fixture() -> (tempfile::TempDir, AppState) {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("report.txt");
    fs::write(&file, "report").unwrap();
    let other = root.path().join("other");
    fs::create_dir(&other).unwrap();
    let mut app = app_with_loaded_panels(root.path().to_owned());
    app.settings_mut().confirmation.confirm_overwrite = false;
    app.panels[1].cwd = other;
    set_active_panel_cursor_to_path(&mut app, &file);
    (root, app)
}

fn renmov_type(app: &mut AppState, text: &str) {
    for ch in text.chars() {
        app.apply(AppCommand::DialogInputChar(ch)).unwrap();
    }
}

fn select_panelized_paths(app: &mut AppState, paths: &[&str]) {
    let panel = app.active_panel_mut();
    panel.source = PanelListingSource::FindResults {
        query: String::from("*"),
        base_dir: panel.cwd.clone(),
        paths: paths.iter().map(PathBuf::from).collect(),
    };
    panel.refresh().unwrap();
    assert_eq!(panel.entries.len(), paths.len());
    if paths.len() > 1 {
        for index in 0..paths.len() {
            panel.cursor = index;
            panel.toggle_tag_on_cursor();
        }
    }
}

#[test]
fn renmov_panelized_file_moves_to_panel_cwd_when_both_panels_match() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("sub")).unwrap();
    let source = root.path().join("sub/a.txt");
    fs::write(&source, "nested").unwrap();
    let mut app = app_with_loaded_panels(root.path().to_owned());
    app.settings_mut().confirmation.confirm_overwrite = false;
    select_panelized_paths(&mut app, &["sub/a.txt"]);

    app.apply(AppCommand::Move).unwrap();
    assert_eq!(app.renmov_preview().unwrap().action, Some("Move"));
    app.apply(AppCommand::DialogAccept).unwrap();
    drain_background(&mut app);

    assert!(!source.exists());
    assert_eq!(fs::read(root.path().join("a.txt")).unwrap(), b"nested");
}

#[cfg(unix)]
#[test]
fn renmov_rejects_overwrite_of_another_selected_source_through_a_directory_alias() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("a.txt");
    let second = root.path().join("a.txt.bak");
    fs::write(&first, "FIRST").unwrap();
    fs::write(&second, "SECOND").unwrap();
    std::os::unix::fs::symlink(root.path(), root.path().join("alias")).unwrap();
    let mut app = app_with_loaded_panels(root.path().to_owned());
    select_panelized_paths(&mut app, &["a.txt", "alias/a.txt.bak"]);
    app.settings_mut().confirmation.confirm_overwrite = true;
    app.set_overwrite_policy(OverwritePolicy::Overwrite);
    app.apply(AppCommand::OpenConfirmDialog).unwrap();
    renmov_type(&mut app, ".bak");
    app.apply(AppCommand::DialogAccept).unwrap();
    app.apply(AppCommand::DialogAccept).unwrap();
    let id = app.jobs.last_job().unwrap().id;
    drain_background(&mut app);

    assert_eq!(fs::read(first).unwrap(), b"FIRST");
    assert_eq!(fs::read(second).unwrap(), b"SECOND");
    assert!(!root.path().join("a.txt.bak.bak").exists());
    let job = app.jobs.job(id).unwrap();
    assert_eq!(job.status, JobStatus::Failed);
    assert!(
        job.last_error
            .as_deref()
            .unwrap()
            .contains("destination is another selected source")
    );
}

#[cfg(unix)]
#[test]
fn renmov_renames_directory_without_reading_descendants() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let old = root.path().join("old");
    let new = root.path().join("new");
    fs::create_dir_all(old.join("private")).unwrap();
    fs::write(old.join("private/file.txt"), "contents").unwrap();
    let mut app = app_with_loaded_panels(root.path().to_owned());
    app.settings_mut().confirmation.confirm_overwrite = false;
    set_active_panel_cursor_to_path(&mut app, &old);
    app.apply(AppCommand::OpenConfirmDialog).unwrap();
    renmov_type(&mut app, "new");
    app.apply(AppCommand::DialogAccept).unwrap();
    let id = app.jobs.last_job().unwrap().id;
    fs::set_permissions(old.join("private"), fs::Permissions::from_mode(0o000)).unwrap();
    drain_background(&mut app);
    let parent = if old.exists() { &old } else { &new };
    fs::set_permissions(parent.join("private"), fs::Permissions::from_mode(0o700)).unwrap();

    let job = app.jobs.job(id).unwrap();
    assert_eq!(job.status, JobStatus::Succeeded, "{:?}", job.last_error);
    assert_eq!(job.progress.as_ref().unwrap().items_total, 1);
    assert!(!old.exists());
    assert_eq!(fs::read(new.join("private/file.txt")).unwrap(), b"contents");
}

#[test]
fn renmov_tab_without_edits_keeps_the_default_move() {
    for tab in [false, true] {
        let (root, mut app) = renmov_fixture();
        app.apply(AppCommand::Move).unwrap();
        if tab {
            app.apply(AppCommand::DialogFocusNext).unwrap();
        }
        assert_eq!(app.renmov_preview().unwrap().action, Some("Move"));
        app.apply(AppCommand::DialogAccept).unwrap();
        drain_background(&mut app);
        assert!(!root.path().join("report.txt").exists());
        assert_eq!(
            fs::read(root.path().join("other/report.txt")).unwrap(),
            b"report"
        );
    }
}

#[test]
fn renmov_name_edit_keeps_extension_and_only_moves_when_explicit() {
    for toggle in [false, true] {
        let (root, mut app) = renmov_fixture();
        app.apply(AppCommand::Move).unwrap();
        app.apply(AppCommand::DialogFocusNext).unwrap();
        renmov_type(&mut app, "annual");
        assert_eq!(app.renmov_preview().unwrap().action, Some("Rename"));
        if toggle {
            assert!(app.handle_renmov_key(KeyChord::new(KeyCode::F(6))));
            assert_eq!(app.renmov_preview().unwrap().action, Some("Move & rename"));
        }
        renmov_type(&mut app, "-report");
        let expected = if toggle {
            "other/annual-report.txt"
        } else {
            "annual-report.txt"
        };
        let path = root.path().join(expected);
        assert_eq!(
            PathBuf::from(rc_shell::decode_path_text(
                &app.renmov_preview().unwrap().detail
            )),
            path
        );
        app.apply(AppCommand::DialogAccept).unwrap();
        let job = app.jobs.last_job().expect("submitted job");
        if toggle {
            assert_eq!(job.kind, JobKind::Move);
            assert!(job.summary.starts_with("move and rename"));
        } else {
            assert_eq!(job.kind, JobKind::Rename);
            assert!(job.summary.starts_with("rename"));
        }
        drain_background(&mut app);
        assert_eq!(fs::read(path).unwrap(), b"report");
        assert!(!root.path().join("report.txt").exists());
    }
}

#[test]
fn renmov_explicit_destination_survives_toggle_and_name_edits() {
    let (root, mut app) = renmov_fixture();
    let chosen = root.path().join("other2");
    fs::create_dir(&chosen).unwrap();
    app.apply(AppCommand::Move).unwrap();
    renmov_type(&mut app, "2");
    assert_eq!(app.renmov_preview().unwrap().action, Some("Move"));
    app.apply(AppCommand::DialogFocusNext).unwrap();
    renmov_type(&mut app, "new");
    assert_eq!(app.renmov_preview().unwrap().action, Some("Move & rename"));
    for action in ["Rename", "Move & rename"] {
        assert!(app.handle_renmov_key(KeyChord::new(KeyCode::F(6))));
        assert_eq!(app.renmov_preview().unwrap().action, Some(action));
    }
    app.apply(AppCommand::DialogAccept).unwrap();
    drain_background(&mut app);
    assert_eq!(fs::read(chosen.join("new.txt")).unwrap(), b"report");
}

#[test]
fn renmov_reverting_name_never_reactivates_the_other_panel() {
    let (root, mut app) = renmov_fixture();
    app.apply(AppCommand::Move).unwrap();
    app.apply(AppCommand::DialogFocusNext).unwrap();
    app.apply(AppCommand::DialogBackspace).unwrap();
    renmov_type(&mut app, "report");
    app.apply(AppCommand::DialogAccept).unwrap();
    assert_eq!(app.renmov_preview().unwrap().detail, "No changes");
    assert!(app.take_pending_worker_commands().is_empty());
    app.apply(AppCommand::DialogCancel).unwrap();
    assert!(root.path().join("report.txt").exists());
}

#[test]
fn renmov_same_directory_focuses_name_and_invalid_edits_stay_open() {
    let (root, mut app) = renmov_fixture();
    app.panels[1].cwd = root.path().to_owned();
    app.apply(AppCommand::Move).unwrap();
    assert_eq!(app.renmov_preview().unwrap().detail, "No changes");
    renmov_type(&mut app, "new/");
    app.apply(AppCommand::DialogAccept).unwrap();
    assert!(app.renmov_preview().unwrap().action.is_none());
    assert!(app.take_pending_worker_commands().is_empty());
    app.apply(AppCommand::DialogBackspace).unwrap();
    app.apply(AppCommand::DialogAccept).unwrap();
    drain_background(&mut app);
    assert!(root.path().join("new.txt").exists());
}

#[test]
fn renmov_cleared_destination_is_in_place_and_honors_overwrite_policy() {
    let (root, mut app) = renmov_fixture();
    app.settings_mut().confirmation.confirm_overwrite = true;
    app.apply(AppCommand::Move).unwrap();
    for _ in rc_shell::encode_path_text(app.panels[1].cwd.as_os_str()).chars() {
        app.apply(AppCommand::DialogBackspace).unwrap();
    }
    app.apply(AppCommand::DialogAccept).unwrap();
    assert_eq!(app.renmov_preview().unwrap().detail, "No changes");
    app.apply(AppCommand::DialogFocusNext).unwrap();
    renmov_type(&mut app, "new");
    app.apply(AppCommand::DialogAccept).unwrap();
    assert!(matches!(app.top_route(), Route::Dialog(d) if d.title == "Overwrite Policy"));
    app.apply(AppCommand::DialogCancel).unwrap();
    assert!(app.take_pending_worker_commands().is_empty());
    assert!(root.path().join("report.txt").exists());
}

#[test]
fn renmov_batch_pattern_preserves_individual_parents() {
    let (root, mut app) = renmov_fixture();
    let second = root.path().join("sub/second.txt");
    fs::create_dir(second.parent().unwrap()).unwrap();
    fs::write(&second, "second").unwrap();
    fs::write(root.path().join("sub/second.txt.bak"), "previous").unwrap();
    select_panelized_paths(&mut app, &["report.txt", "sub/second.txt"]);
    app.set_overwrite_policy(OverwritePolicy::Overwrite);
    app.apply(AppCommand::Move).unwrap();
    app.apply(AppCommand::DialogFocusNext).unwrap();
    renmov_type(&mut app, ".bak");
    let preview = app.renmov_preview().unwrap();
    assert_eq!(preview.action, Some("Rename"));
    assert!(preview.example.unwrap().contains("2 items"));
    assert!(preview.detail.ends_with(".txt.bak"));
    let previous_jobs = app.jobs.jobs().len();
    app.apply(AppCommand::DialogAccept).unwrap();
    assert_eq!(app.jobs.jobs().len(), previous_jobs + 1);
    let id = app.jobs.last_job().unwrap().id;
    drain_background(&mut app);
    let job = app.jobs.job(id).unwrap();
    assert_eq!(job.kind, JobKind::Rename);
    assert_eq!(job.summary, "rename 2 item(s) in place [overwrite]");
    assert_eq!(job.status, JobStatus::Succeeded);
    let progress = job.progress.as_ref().unwrap();
    assert_eq!((progress.items_total, progress.bytes_total), (2, 0));
    assert_eq!(
        fs::read(root.path().join("report.txt.bak")).unwrap(),
        b"report"
    );
    assert_eq!(
        fs::read(root.path().join("sub/second.txt.bak")).unwrap(),
        b"second"
    );
}

#[test]
fn renmov_selects_the_whole_name_for_dotfiles_and_dotted_directories() {
    for (name, directory) in [(".profile", false), ("docs.v1", true)] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(name);
        if directory {
            fs::create_dir(&path).unwrap();
        } else {
            fs::write(&path, "test").unwrap();
        }
        let mut app = app_with_loaded_panels(root.path().to_owned());
        set_active_panel_cursor_to_path(&mut app, &path);
        app.apply(AppCommand::Move).unwrap();
        assert_eq!(app.renmov_preview().unwrap().name_selection, 0..name.len());
        renmov_type(&mut app, "draft");
        assert!(app.renmov_preview().unwrap().detail.ends_with("draft"));
    }
}

#[test]
fn renmov_relative_destination_and_grapheme_edits_match_the_preview() {
    let (root, mut app) = renmov_fixture();
    app.apply(AppCommand::Move).unwrap();
    assert!(app.handle_renmov_key(KeyChord::new(KeyCode::F(6))));
    renmov_type(&mut app, "other");
    app.apply(AppCommand::DialogFocusNext).unwrap();
    renmov_type(&mut app, "abｶﾞ");
    app.apply(AppCommand::DialogBackspace).unwrap();
    assert!(app.handle_renmov_key(KeyChord::new(KeyCode::Left)));
    assert!(app.handle_renmov_key(KeyChord::new(KeyCode::Delete)));
    let expected = root.path().join("other/a.txt");
    assert_eq!(
        PathBuf::from(rc_shell::decode_path_text(
            &app.renmov_preview().unwrap().detail
        )),
        expected
    );
    app.apply(AppCommand::DialogAccept).unwrap();
    drain_background(&mut app);
    assert_eq!(fs::read(expected).unwrap(), b"report");
}
