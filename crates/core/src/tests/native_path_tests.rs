#![cfg(unix)]
use super::*;
use rc_shell::{decode_path_text, encode_path_text};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

fn native_app(root: &Path) -> (AppState, PathBuf) {
    let mut app = app_with_loaded_panels(root.to_owned());
    let path = root.join(OsString::from_vec(b"raw\xff\\xFF.rs".to_vec()));
    app.panels[0].entries = vec![FileEntry::file(
        encode_path_text(path.file_name().unwrap()),
        path.clone(),
        0,
        None,
    )];
    app.panels[0].cursor = 0;
    app.settings.confirmation.confirm_overwrite = false;
    (app, path)
}

#[test]
fn rename_dialog_defaults_and_submitted_names_preserve_native_paths() {
    let root = tempfile::tempdir().unwrap();
    let (mut app, path) = native_app(root.path());
    app.apply(AppCommand::OpenConfirmDialog).unwrap();
    let Route::Dialog(dialog) = app.top_route() else {
        panic!("rename dialog");
    };
    let DialogKind::PairInput(input) = &dialog.kind else {
        panic!("rename input");
    };
    assert_eq!(
        decode_path_text(&input.second_value),
        path.file_name().unwrap()
    );
    app.apply(AppCommand::DialogAccept).unwrap();
    assert_eq!(app.status_line, "No changes");
    for ch in r"renamed\xFE".chars() {
        app.apply(AppCommand::DialogInputChar(ch)).unwrap();
    }
    app.apply(AppCommand::DialogAccept).unwrap();
    let requests = app.take_pending_worker_commands();
    assert!(requests.iter().any(|request| matches!(request, WorkerCommand::Run(job)
        if matches!(&job.request, JobRequest::Move { sources, destination_dir, destination_names: Some(names), .. }
            if sources == std::slice::from_ref(&path) && destination_dir == root.path()
                && names == &vec![OsString::from_vec(b"renamed\xfe.rs".to_vec())]))));
}

#[test]
fn move_dialog_passes_native_destination_names_to_jobs() {
    let root = tempfile::tempdir().unwrap();
    let (mut app, path) = native_app(root.path());
    let destination = root.path().join(OsString::from_vec(b"folder\xfe".to_vec()));
    app.panels[1].cwd = destination.clone();
    app.apply(AppCommand::Move).unwrap();
    let Route::Dialog(dialog) = app.top_route() else {
        panic!("move dialog");
    };
    let DialogKind::PairInput(input) = &dialog.kind else {
        panic!("move input");
    };
    assert_eq!(
        PathBuf::from(decode_path_text(&input.first_value)),
        destination
    );
    assert_eq!(
        decode_path_text(&input.second_value),
        path.file_name().unwrap()
    );
    app.finish_dialog(DialogResult::PairInputSubmitted {
        first: input.first_value.clone(),
        second: r"renamed\xFD.rs".into(),
    });
    assert!(app.take_pending_worker_commands().iter().any(|request| matches!(request, WorkerCommand::Run(job)
        if matches!(&job.request, JobRequest::Move { sources, destination_dir, destination_names: Some(names), .. }
            if sources == &vec![path.clone()] && destination_dir == &destination
                && names == &vec![OsString::from_vec(b"renamed\xfd.rs".to_vec())]))));
}

fn assert_copy_dialog_default_preserves_destination(name: OsString) {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("copy.txt");
    let destination = root.path().join(name);
    fs::write(&source, b"copy contents").unwrap();
    fs::create_dir(&destination).unwrap();
    let mut app = app_with_loaded_panels(root.path().into());
    app.set_panel_directory(ActivePanel::Right, destination.clone())
        .unwrap();
    drain_background(&mut app);
    app.settings.confirmation.confirm_overwrite = false;
    app.active_panel_mut().cursor = app
        .active_panel()
        .entries
        .iter()
        .position(|entry| entry.path == source)
        .unwrap();
    app.apply(AppCommand::Copy).unwrap();
    app.apply(AppCommand::DialogAccept).unwrap();
    drain_background(&mut app);
    assert_eq!(
        fs::read(destination.join("copy.txt")).unwrap(),
        b"copy contents"
    );
    assert_eq!(fs::read(source).unwrap(), b"copy contents");
}

#[test]
fn copy_dialog_unchanged_default_preserves_literal_backslashes() {
    assert_copy_dialog_default_preserves_destination(OsString::from(r"dest\folder"));
}

#[cfg(target_os = "linux")]
#[test]
fn copy_dialog_unchanged_default_preserves_invalid_utf8() {
    assert_copy_dialog_default_preserves_destination(OsString::from_vec(b"dest\xff".to_vec()));
}

#[test]
fn utf8_panel_spelling_distinguishes_invalid_bytes_from_literal_escape_text() {
    let raw = OsString::from_vec(b"raw\xff".to_vec());
    let literal = OsString::from(r"raw\xFF");
    assert_eq!(FilenameEncoding::Utf8.decode(&raw), r"raw\xFF");
    assert_eq!(FilenameEncoding::Utf8.decode(&literal), r"raw\\xFF");
}

#[test]
fn view_file_and_find_dialog_decode_native_paths() {
    let root = tempfile::tempdir().unwrap();
    let (mut app, path) = native_app(root.path());
    app.apply(AppCommand::ViewFile).unwrap();
    app.finish_dialog(DialogResult::InputSubmitted(encode_path_text(
        path.as_os_str(),
    )));
    assert!(
        app.take_pending_worker_commands()
            .iter()
            .any(|request| matches!(request, WorkerCommand::Run(job)
        if matches!(&job.request, JobRequest::LoadViewer { path: actual } if actual == &path)))
    );
    let spec = FindSpec::new(path.clone());
    let form = crate::dialog::FindDialogState::from_spec(&spec);
    assert_eq!(form.to_spec().start_dir, path);
}

#[cfg(target_os = "linux")]
#[test]
fn filesystem_copy_and_move_jobs_preserve_invalid_utf8_names() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join(OsString::from_vec(b"file\xff".to_vec()));
    let destination = root.path().join(OsString::from_vec(b"dir\xfe".to_vec()));
    fs::write(&source, b"native contents").unwrap();
    fs::create_dir(&destination).unwrap();
    let mut app = app_with_loaded_panels(root.path().to_owned());
    app.queue_worker_job_request(JobRequest::Copy {
        sources: vec![source.clone()],
        destination_dir: destination.clone(),
        overwrite: OverwritePolicy::Overwrite,
    });
    drain_background(&mut app);
    let copied = destination.join(source.file_name().unwrap());
    assert_eq!(fs::read(&copied).unwrap(), b"native contents");
    let renamed = OsString::from_vec(b"renamed\xfd".to_vec());
    app.queue_worker_job_request(JobRequest::Move {
        sources: vec![copied.clone()],
        destination_dir: destination.clone(),
        destination_names: Some(vec![renamed.clone()]),
        overwrite: OverwritePolicy::Overwrite,
    });
    drain_background(&mut app);
    assert!(!copied.exists());
    assert_eq!(
        fs::read(destination.join(renamed)).unwrap(),
        b"native contents"
    );
}
