use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[cfg(unix)]
use nix::errno::Errno;
#[cfg(unix)]
use nix::unistd::{Gid, Uid, chown};

use crate::ArchiveLocation;
use crate::settings::Settings;
use crate::settings_io::{SettingsPaths, save_settings};
use crate::{
    ActivePanel, FileEntry, FindSpec, PanelFilter, PanelListingSource, QuickCdSearchSpec, SortMode,
};

const COPY_BUFFER_SIZE: usize = 64 * 1024;
const STAGE_PREFIX: &str = ".rc-stage-";
const BACKUP_PREFIX: &str = ".rc-backup-";
mod archive_extract;
mod links;
mod metadata;
mod vfs_extract;
pub const JOB_CANCELED_MESSAGE: &str = "job canceled";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct JobId(pub u64);

impl fmt::Display for JobId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobKind {
    FileType,
    Links,
    ChangeMetadata,
    MeasureDirectories,
    Command,
    Copy,
    Move,
    Delete,
    Mkdir,
    Rename,
    PersistSettings,
    RefreshPanel,
    Find,
    QuickCdSearch,
    OpenDesktop,
    LoadViewer,
    LoadQuickView,
    MeasureSelection,
    BuildTree,
}

impl JobKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::FileType => "file-type",
            Self::Links => "links",
            Self::ChangeMetadata => "permissions/ownership",
            Self::MeasureDirectories => "directory-sizes",
            Self::Command => "command",
            Self::Copy => "copy",
            Self::Move => "move",
            Self::Delete => "delete",
            Self::Mkdir => "mkdir",
            Self::Rename => "rename",
            Self::PersistSettings => "persist-settings",
            Self::RefreshPanel => "refresh-panel",
            Self::Find => "find",
            Self::QuickCdSearch => "quick-cd-search",
            Self::OpenDesktop => "open-desktop",
            Self::LoadViewer => "load-viewer",
            Self::LoadQuickView => "load-quick-view",
            Self::MeasureSelection => "measure-selection",
            Self::BuildTree => "build-tree",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OverwritePolicy {
    Overwrite,
    #[default]
    Skip,
    Rename,
}

impl OverwritePolicy {
    pub fn label(self) -> &'static str {
        match self {
            Self::Overwrite => "overwrite",
            Self::Skip => "skip",
            Self::Rename => "rename",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JobRequest {
    Vfs(crate::vfs::tasks::Task),
    LoadActionViewer {
        path: PathBuf,
        options: crate::action_macros::ViewOptions,
    },
    ProbeFileType {
        path: PathBuf,
    },
    CreateLinks {
        kind: crate::LinkKind,
        sources: Vec<PathBuf>,
        destination: PathBuf,
    },
    EditSymlinks {
        paths: Vec<PathBuf>,
        target: PathBuf,
    },
    ChangeMetadata {
        paths: Vec<PathBuf>,
        change: crate::MetadataChange,
    },
    MeasureDirectories {
        paths: Vec<PathBuf>,
        archive: Option<ArchiveLocation>,
    },
    CaptureCommand {
        spec: crate::CommandCaptureSpec,
    },
    /// Copies selected regular members and directory subtrees to the local filesystem.
    ///
    /// Sources are synthetic `location.archive.join(member)` paths. Each selection
    /// is staged before replacing its destination; earlier completed selections
    /// remain committed if a later selection fails or the job is canceled.
    ExtractArchive {
        location: ArchiveLocation,
        sources: Vec<PathBuf>,
        destination_dir: PathBuf,
        overwrite: OverwritePolicy,
    },
    /// Loads a bounded archive preview on a runtime worker.
    ///
    /// `path` is a synthetic archive member identity. `quick_view` identifies the
    /// target panel and request when loading a quick-view preview.
    /// See [`crate::ViewerState::open_archive_cancellable`] for I/O and error behavior.
    LoadArchiveViewer {
        location: ArchiveLocation,
        path: PathBuf,
        quick_view: Option<(ActivePanel, u64)>,
    },
    /// Measures selected synthetic archive paths on a runtime worker.
    ///
    /// The panel and request ID associate the result with the originating selection.
    /// See [`crate::measure_archive_selection`] for indexing costs and error behavior.
    MeasureArchiveSelection {
        location: ArchiveLocation,
        panel: ActivePanel,
        paths: Vec<PathBuf>,
        request_id: u64,
    },
    Copy {
        sources: Vec<PathBuf>,
        destination_dir: PathBuf,
        overwrite: OverwritePolicy,
    },
    /// Move into a shared directory, optionally changing each file name.
    /// With custom names, an empty directory keeps each source in its own
    /// parent. Use `.` to target the process working directory explicitly.
    Move {
        sources: Vec<PathBuf>,
        destination_dir: PathBuf,
        destination_names: Option<Vec<std::ffi::OsString>>,
        overwrite: OverwritePolicy,
    },
    Delete {
        targets: Vec<PathBuf>,
    },
    Mkdir {
        path: PathBuf,
    },
    Rename {
        source: PathBuf,
        destination: PathBuf,
    },
    PersistSettings {
        paths: SettingsPaths,
        snapshot: Box<Settings>,
    },
    RefreshPanel {
        panel: ActivePanel,
        cwd: PathBuf,
        source: PanelListingSource,
        sort_mode: SortMode,
        filename_encoding: crate::FilenameEncoding,
        filter: PanelFilter,
        show_hidden_files: bool,
        cached_panelized_entries: Option<Arc<[FileEntry]>>,
        home_directory: Option<PathBuf>,
        request_id: u64,
    },
    ResolvePanelIdentity {
        panel: ActivePanel,
        cwd: PathBuf,
        home_directory: Option<PathBuf>,
        request_id: u64,
    },
    Find {
        spec: FindSpec,
        max_results: usize,
    },
    QuickCdSearch {
        spec: QuickCdSearchSpec,
        request_id: u64,
    },
    OpenDesktop {
        path: PathBuf,
    },
    LoadViewer {
        path: PathBuf,
    },
    RefreshViewer {
        path: PathBuf,
        nroff: bool,
    },
    LoadQuickView {
        panel: ActivePanel,
        path: PathBuf,
        request_id: u64,
    },
    MeasureSelection {
        panel: ActivePanel,
        paths: Vec<PathBuf>,
        request_id: u64,
    },
    BuildTree {
        root: PathBuf,
        max_depth: usize,
        max_entries: usize,
    },
}

impl JobRequest {
    pub fn kind(&self) -> JobKind {
        match self {
            Self::Vfs(task) => task.kind(),
            Self::LoadActionViewer { .. } => JobKind::LoadViewer,
            Self::ProbeFileType { .. } => JobKind::FileType,
            Self::CreateLinks { .. } | Self::EditSymlinks { .. } => JobKind::Links,
            Self::ChangeMetadata { .. } => JobKind::ChangeMetadata,
            Self::MeasureDirectories { .. } => JobKind::MeasureDirectories,
            Self::CaptureCommand { .. } => JobKind::Command,
            Self::ExtractArchive { .. } => JobKind::Copy,
            Self::LoadArchiveViewer { quick_view, .. } => {
                if quick_view.is_some() {
                    JobKind::LoadQuickView
                } else {
                    JobKind::LoadViewer
                }
            }
            Self::MeasureArchiveSelection { .. } => JobKind::MeasureSelection,
            Self::Copy { .. } => JobKind::Copy,
            Self::Move {
                sources,
                destination_dir,
                destination_names: Some(_),
                ..
            } if destination_dir.is_empty()
                || sources
                    .iter()
                    .all(|path| path.parent() == Some(destination_dir)) =>
            {
                JobKind::Rename
            }
            Self::Move { .. } => JobKind::Move,
            Self::Delete { .. } => JobKind::Delete,
            Self::Mkdir { .. } => JobKind::Mkdir,
            Self::Rename { .. } => JobKind::Rename,
            Self::PersistSettings { .. } => JobKind::PersistSettings,
            Self::RefreshPanel { .. } | Self::ResolvePanelIdentity { .. } => JobKind::RefreshPanel,
            Self::Find { .. } => JobKind::Find,
            Self::QuickCdSearch { .. } => JobKind::QuickCdSearch,
            Self::OpenDesktop { .. } => JobKind::OpenDesktop,
            Self::LoadViewer { .. } | Self::RefreshViewer { .. } => JobKind::LoadViewer,
            Self::LoadQuickView { .. } => JobKind::LoadQuickView,
            Self::MeasureSelection { .. } => JobKind::MeasureSelection,
            Self::BuildTree { .. } => JobKind::BuildTree,
        }
    }

    pub fn item_count(&self) -> usize {
        match self {
            Self::Vfs(task) => task.item_count(),
            Self::LoadActionViewer { .. } => 1,
            Self::ProbeFileType { .. } => 1,
            Self::CreateLinks { sources, .. } => sources.len(),
            Self::EditSymlinks { paths, .. } => paths.len(),
            Self::ChangeMetadata { paths, .. } => paths.len(),
            Self::MeasureDirectories { paths, .. } => paths.len(),
            Self::CaptureCommand { .. } => 1,
            Self::ExtractArchive { sources, .. } => sources.len(),
            Self::LoadArchiveViewer { .. } => 1,
            Self::MeasureArchiveSelection { paths, .. } => paths.len(),
            Self::Copy { sources, .. } => sources.len(),
            Self::Move { sources, .. } => sources.len(),
            Self::Delete { targets } => targets.len(),
            Self::Mkdir { .. } => 1,
            Self::Rename { .. } => 1,
            Self::PersistSettings { .. } => 1,
            Self::RefreshPanel { .. } | Self::ResolvePanelIdentity { .. } => 1,
            Self::Find { .. } => 1,
            Self::QuickCdSearch { .. } => 1,
            Self::OpenDesktop { .. } => 1,
            Self::LoadViewer { .. } | Self::RefreshViewer { .. } => 1,
            Self::LoadQuickView { .. } => 1,
            Self::MeasureSelection { paths, .. } => paths.len(),
            Self::BuildTree { .. } => 1,
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::Vfs(task) => task.summary(),
            Self::LoadActionViewer { path, .. } => format!("view {}", path.display()),
            Self::ProbeFileType { path } => format!("identify {}", path.display()),
            Self::CreateLinks {
                kind,
                sources,
                destination,
            } => format!(
                "{} {} entries -> {}",
                kind.label(),
                sources.len(),
                destination.display()
            ),
            Self::EditSymlinks { paths, target } => {
                format!("edit {} symlinks -> {}", paths.len(), target.display())
            }
            Self::ChangeMetadata { paths, .. } => {
                format!("change permissions/ownership of {} entries", paths.len())
            }
            Self::MeasureDirectories { paths, .. } => {
                format!("measure {} directories", paths.len())
            }
            Self::CaptureCommand { spec } => spec.summary(),
            Self::ExtractArchive {
                sources,
                destination_dir,
                overwrite,
                ..
            } => format!(
                "extract {} archive item(s) -> {} [{}]",
                sources.len(),
                destination_dir.display(),
                overwrite.label()
            ),
            Self::LoadArchiveViewer { path, .. } => {
                format!("view archive member {}", path.display())
            }
            Self::MeasureArchiveSelection { paths, .. } => {
                format!("measure {} selected archive item(s)", paths.len())
            }
            Self::Copy {
                sources,
                destination_dir,
                overwrite,
            } => format!(
                "copy {} item(s) -> {} [{}]",
                sources.len(),
                destination_dir.to_string_lossy(),
                overwrite.label(),
            ),
            Self::Move {
                sources,
                destination_dir,
                overwrite,
                destination_names,
                ..
            } => {
                let kind = self.kind();
                let action = match (kind, destination_names) {
                    (JobKind::Rename, _) => "rename",
                    (_, Some(_)) => "move and rename",
                    _ => "move",
                };
                if let (Some(names), [source]) = (destination_names, sources.as_slice())
                    && let [name] = names.as_slice()
                {
                    let destination = if kind == JobKind::Rename {
                        source.with_file_name(name)
                    } else {
                        destination_dir.join(name)
                    };
                    return format!(
                        "{action} {} -> {} [{}]",
                        rc_shell::encode_path_text(source.file_name().unwrap_or_default()),
                        rc_shell::encode_path_text(destination.as_os_str()),
                        overwrite.label()
                    );
                }
                if kind == JobKind::Rename && destination_dir.is_empty() {
                    return format!(
                        "rename {} item(s) in place [{}]",
                        sources.len(),
                        overwrite.label()
                    );
                }
                format!(
                    "{action} {} item(s) -> {} [{}]",
                    sources.len(),
                    rc_shell::encode_path_text(destination_dir.as_os_str()),
                    overwrite.label(),
                )
            }
            Self::Delete { targets } => format!("delete {} item(s)", targets.len()),
            Self::Mkdir { path } => format!("mkdir {}", path.to_string_lossy()),
            Self::Rename {
                source,
                destination,
            } => format!(
                "rename {} -> {}",
                source.to_string_lossy(),
                destination.to_string_lossy()
            ),
            Self::PersistSettings { paths, .. } => {
                let target = paths
                    .rc_ini_path
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_else(|| String::from("<none>"));
                format!("save setup -> {target}")
            }
            Self::RefreshPanel {
                panel,
                cwd,
                source,
                request_id,
                ..
            } => {
                let source_label = match source {
                    PanelListingSource::Archive(_) => "archive",
                    PanelListingSource::Mounted(_) => "VFS",
                    PanelListingSource::Directory => "directory",
                    PanelListingSource::Panelize { .. } => "panelize",
                    PanelListingSource::FindResults { .. } => "find-results",
                };
                format!(
                    "refresh {:?} panel at {} [{}] (request #{request_id})",
                    panel,
                    cwd.to_string_lossy(),
                    source_label
                )
            }
            Self::ResolvePanelIdentity {
                panel,
                cwd,
                request_id,
                ..
            } => format!(
                "resolve {:?} panel path identity at {} (request #{request_id})",
                panel,
                cwd.to_string_lossy()
            ),
            Self::Find { spec, .. } => {
                format!(
                    "find '{}' ({}) under {}",
                    spec.display_pattern(),
                    spec.name_mode.label(),
                    spec.start_dir.to_string_lossy()
                )
            }
            Self::QuickCdSearch {
                spec, request_id, ..
            } => format!(
                "quick cd '{}' from {} (request #{request_id})",
                spec.query,
                spec.cwd.to_string_lossy()
            ),
            Self::OpenDesktop { path } => {
                format!("open with default application {}", path.to_string_lossy())
            }
            Self::LoadViewer { path } => format!("open viewer {}", path.to_string_lossy()),
            Self::RefreshViewer { path, .. } => format!("refresh viewer {}", path.display()),
            Self::LoadQuickView { panel, path, .. } => format!(
                "preview {} in {} panel",
                path.to_string_lossy(),
                panel.label()
            ),
            Self::MeasureSelection { panel, paths, .. } => format!(
                "measure {} selected item(s) in {} panel",
                paths.len(),
                panel.label()
            ),
            Self::BuildTree {
                root,
                max_depth,
                max_entries,
            } => {
                format!(
                    "build tree for {} [depth={}, entries={}]",
                    root.to_string_lossy(),
                    max_depth,
                    max_entries
                )
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobProgress {
    pub current_path: Option<PathBuf>,
    pub items_total: u64,
    pub items_done: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
}

impl JobProgress {
    pub fn percent(&self) -> u8 {
        let bytes_pct = if self.bytes_total > 0 {
            self.bytes_done
                .saturating_mul(100)
                .saturating_div(self.bytes_total)
        } else {
            0
        };
        let items_pct = if self.items_total > 0 {
            self.items_done
                .saturating_mul(100)
                .saturating_div(self.items_total)
        } else {
            0
        };
        let overall = bytes_pct.max(items_pct).min(100);
        overall as u8
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobStatus {
    Queued,
    Running,
    Succeeded,
    Canceled,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobRetryHint {
    None,
    Retry,
    Elevated,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobErrorCode {
    Canceled,
    PermissionDenied,
    AlreadyExists,
    NotFound,
    InvalidInput,
    Interrupted,
    Unsupported,
    Dispatch,
    PartialMove,
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobError {
    pub code: JobErrorCode,
    pub message: String,
    pub retry_hint: JobRetryHint,
}

pub type JobResult = Result<(), JobError>;

impl JobError {
    pub fn canceled() -> Self {
        Self {
            code: JobErrorCode::Canceled,
            message: String::from(JOB_CANCELED_MESSAGE),
            retry_hint: JobRetryHint::None,
        }
    }

    pub fn dispatch(message: impl Into<String>) -> Self {
        Self {
            code: JobErrorCode::Dispatch,
            message: message.into(),
            retry_hint: JobRetryHint::Retry,
        }
    }

    pub fn from_io(error: io::Error) -> Self {
        if error
            .get_ref()
            .is_some_and(|error| error.is::<PartialMove>())
        {
            return Self {
                code: JobErrorCode::PartialMove,
                message: error.to_string(),
                retry_hint: JobRetryHint::None,
            };
        }
        let kind = error.kind();
        let message = error.to_string();
        match kind {
            io::ErrorKind::PermissionDenied => Self {
                code: JobErrorCode::PermissionDenied,
                message,
                retry_hint: JobRetryHint::Elevated,
            },
            io::ErrorKind::AlreadyExists => Self {
                code: JobErrorCode::AlreadyExists,
                message,
                retry_hint: JobRetryHint::None,
            },
            io::ErrorKind::NotFound => Self {
                code: JobErrorCode::NotFound,
                message,
                retry_hint: JobRetryHint::None,
            },
            io::ErrorKind::InvalidInput => Self {
                code: JobErrorCode::InvalidInput,
                message,
                retry_hint: JobRetryHint::None,
            },
            io::ErrorKind::Unsupported => Self {
                code: JobErrorCode::Unsupported,
                message,
                retry_hint: JobRetryHint::None,
            },
            io::ErrorKind::Interrupted => {
                if is_canceled_message(&message) {
                    Self::canceled()
                } else {
                    Self {
                        code: JobErrorCode::Interrupted,
                        message,
                        retry_hint: JobRetryHint::Retry,
                    }
                }
            }
            _ => Self {
                code: JobErrorCode::Other,
                message,
                retry_hint: JobRetryHint::Retry,
            },
        }
    }

    pub fn from_message(message: impl Into<String>) -> Self {
        let message = message.into();
        let (code, retry_hint) = classify_message_error(&message);
        Self {
            code,
            message,
            retry_hint,
        }
    }

    pub fn is_canceled(&self) -> bool {
        matches!(self.code, JobErrorCode::Canceled)
    }

    pub fn user_message(&self) -> String {
        match self.retry_hint {
            JobRetryHint::None => self.message.clone(),
            JobRetryHint::Retry => format!("{} (retry recommended)", self.message),
            JobRetryHint::Elevated => {
                format!("{} (retry with elevated privileges)", self.message)
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobRecord {
    pub id: JobId,
    pub kind: JobKind,
    pub summary: String,
    pub status: JobStatus,
    pub progress: Option<JobProgress>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct WorkerJob {
    pub id: JobId,
    pub request: JobRequest,
    cancel_flag: Arc<AtomicBool>,
    find_pause_flag: Option<Arc<AtomicBool>>,
}

impl WorkerJob {
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_flag)
    }

    pub fn set_find_pause_flag(&mut self, pause_flag: Arc<AtomicBool>) {
        self.find_pause_flag = Some(pause_flag);
    }

    pub fn find_pause_flag(&self) -> Option<Arc<AtomicBool>> {
        self.find_pause_flag.as_ref().map(Arc::clone)
    }
}

#[derive(Debug)]
pub enum WorkerCommand {
    Run(Box<WorkerJob>),
    Cancel(JobId),
    Shutdown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JobEvent {
    Started { id: JobId },
    Progress { id: JobId, progress: JobProgress },
    Finished { id: JobId, result: JobResult },
}

#[derive(Debug)]
pub struct JobManager {
    next_id: u64,
    jobs: Vec<JobRecord>,
    index_by_id: HashMap<JobId, usize>,
    cancel_flags: HashMap<JobId, Arc<AtomicBool>>,
}

impl Default for JobManager {
    fn default() -> Self {
        Self::new()
    }
}

impl JobManager {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            jobs: Vec::new(),
            index_by_id: HashMap::new(),
            cancel_flags: HashMap::new(),
        }
    }

    pub fn enqueue(&mut self, request: JobRequest) -> WorkerJob {
        let id = JobId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);

        let record = JobRecord {
            id,
            kind: request.kind(),
            summary: request.summary(),
            status: JobStatus::Queued,
            progress: None,
            last_error: None,
        };
        self.index_by_id.insert(id, self.jobs.len());
        self.jobs.push(record);
        self.cancel_flags
            .insert(id, Arc::new(AtomicBool::new(false)));

        WorkerJob {
            id,
            request,
            cancel_flag: self
                .cancel_flags
                .get(&id)
                .expect("job cancellation flag should exist")
                .clone(),
            find_pause_flag: None,
        }
    }

    pub fn handle_event(&mut self, event: &JobEvent) {
        match event {
            JobEvent::Started { id } => {
                if let Some(job) = self.job_mut(*id) {
                    job.status = JobStatus::Running;
                    job.progress = None;
                    job.last_error = None;
                }
            }
            JobEvent::Progress { id, progress } => {
                if let Some(job) = self.job_mut(*id) {
                    job.progress = Some(progress.clone());
                }
            }
            JobEvent::Finished { id, result } => {
                if let Some(job) = self.job_mut(*id) {
                    match result {
                        Ok(()) => {
                            job.status = JobStatus::Succeeded;
                            if let Some(progress) = &mut job.progress {
                                progress.current_path = None;
                                progress.items_done = progress.items_total;
                                progress.bytes_done = progress.bytes_total;
                            }
                            job.last_error = None;
                        }
                        Err(error) => {
                            if error.is_canceled() {
                                job.status = JobStatus::Canceled;
                                job.last_error = None;
                            } else {
                                job.status = JobStatus::Failed;
                                job.last_error = Some(error.message.clone());
                            }
                        }
                    }
                }
                self.cancel_flags.remove(id);
            }
        }
    }

    pub fn request_cancel(&mut self, id: JobId) -> bool {
        let Some(job) = self.jobs.iter().find(|job| job.id == id) else {
            return false;
        };
        if !matches!(job.status, JobStatus::Queued | JobStatus::Running) {
            return false;
        }

        let Some(flag) = self.cancel_flags.get(&id) else {
            return false;
        };
        !flag.swap(true, Ordering::Relaxed)
    }

    pub fn clear_cancel_request(&mut self, id: JobId) -> bool {
        let Some(flag) = self.cancel_flags.get(&id) else {
            return false;
        };
        flag.store(false, Ordering::Relaxed);
        true
    }

    pub(crate) fn replace_queued_request_metadata(
        &mut self,
        id: JobId,
        request: &JobRequest,
    ) -> bool {
        let Some(job) = self.job_mut(id) else {
            return false;
        };
        if job.status != JobStatus::Queued || job.kind != request.kind() {
            return false;
        }
        job.summary = request.summary();
        true
    }

    pub fn newest_cancelable_job_id(&self) -> Option<JobId> {
        self.jobs
            .iter()
            .rev()
            .find(|job| job.status == JobStatus::Running)
            .or_else(|| {
                self.jobs
                    .iter()
                    .rev()
                    .find(|job| job.status == JobStatus::Queued)
            })
            .map(|job| job.id)
    }

    pub fn status_counts(&self) -> JobStatusCounts {
        let mut counts = JobStatusCounts::default();
        for job in &self.jobs {
            match job.status {
                JobStatus::Queued => counts.queued += 1,
                JobStatus::Running => counts.running += 1,
                JobStatus::Succeeded => counts.succeeded += 1,
                JobStatus::Canceled => counts.canceled += 1,
                JobStatus::Failed => counts.failed += 1,
            }
        }
        counts
    }

    pub fn jobs(&self) -> &[JobRecord] {
        &self.jobs
    }

    pub fn job(&self, id: JobId) -> Option<&JobRecord> {
        let index = *self.index_by_id.get(&id)?;
        self.jobs.get(index)
    }

    pub fn last_job(&self) -> Option<&JobRecord> {
        self.jobs.last()
    }

    fn job_mut(&mut self, id: JobId) -> Option<&mut JobRecord> {
        let index = *self.index_by_id.get(&id)?;
        self.jobs.get_mut(index)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct JobStatusCounts {
    pub queued: usize,
    pub running: usize,
    pub succeeded: usize,
    pub canceled: usize,
    pub failed: usize,
}

pub trait FsBackend {
    fn create_dir(&self, path: &Path) -> io::Result<()>;
    fn rename(&self, source: &Path, destination: &Path) -> io::Result<()>;
    fn remove_path(&self, path: &Path) -> io::Result<()> {
        remove_path(path)
    }
    fn persist_settings(&self, paths: &SettingsPaths, snapshot: &Settings) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LocalFsBackend;

impl FsBackend for LocalFsBackend {
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        fs::create_dir(path)
    }

    fn rename(&self, source: &Path, destination: &Path) -> io::Result<()> {
        fs::rename(source, destination)
    }

    fn persist_settings(&self, paths: &SettingsPaths, snapshot: &Settings) -> io::Result<()> {
        save_settings(paths, snapshot)
    }
}

pub fn run_worker(command_rx: Receiver<WorkerCommand>, event_tx: Sender<JobEvent>) {
    let mut queued_jobs = VecDeque::new();
    let mut queued_cancellations = HashSet::new();
    let mut active_worker: Option<ActiveWorker> = None;

    loop {
        reap_finished_worker(&mut active_worker);
        if active_worker.is_none()
            && let Some(mut job) = queued_jobs.pop_front()
        {
            apply_queued_cancellation(&mut job, &mut queued_cancellations);
            active_worker = Some(spawn_active_worker(job, event_tx.clone()));
            continue;
        }

        let command = if active_worker.is_some() {
            match command_rx.recv_timeout(Duration::from_millis(20)) {
                Ok(command) => command,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match command_rx.recv() {
                Ok(command) => command,
                Err(_) => break,
            }
        };

        match command {
            WorkerCommand::Run(job) => {
                let mut job = *job;
                apply_queued_cancellation(&mut job, &mut queued_cancellations);
                if active_worker.is_some() {
                    queued_jobs.push_back(job);
                } else {
                    active_worker = Some(spawn_active_worker(job, event_tx.clone()));
                }
            }
            WorkerCommand::Cancel(id) => {
                if !cancel_active_or_queued_worker(id, &active_worker, &queued_jobs) {
                    queued_cancellations.insert(id);
                }
            }
            WorkerCommand::Shutdown => {
                cancel_all_worker_jobs(&active_worker, &queued_jobs);
                break;
            }
        }
    }

    cancel_all_worker_jobs(&active_worker, &queued_jobs);
    finish_canceled_queued_worker_jobs(&mut queued_jobs, &event_tx);
    if let Some(worker) = active_worker {
        let _ = worker.handle.join();
    }
}

pub fn execute_worker_job(job: WorkerJob, event_tx: &Sender<JobEvent>) {
    let fs_backend = LocalFsBackend;
    run_single_job(job, event_tx, &fs_backend);
}

struct ActiveWorker {
    id: JobId,
    cancel_flag: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

fn spawn_active_worker(job: WorkerJob, event_tx: Sender<JobEvent>) -> ActiveWorker {
    let id = job.id;
    let cancel_flag = Arc::clone(&job.cancel_flag);
    let handle = thread::spawn(move || {
        let fs_backend = LocalFsBackend;
        run_single_job(job, &event_tx, &fs_backend);
    });
    ActiveWorker {
        id,
        cancel_flag,
        handle,
    }
}

fn reap_finished_worker(active_worker: &mut Option<ActiveWorker>) {
    let is_finished = active_worker
        .as_ref()
        .is_some_and(|worker| worker.handle.is_finished());
    if is_finished && let Some(worker) = active_worker.take() {
        let _ = worker.handle.join();
    }
}

fn apply_queued_cancellation(
    job: &mut WorkerJob,
    queued_cancellations: &mut HashSet<JobId>,
) -> bool {
    if queued_cancellations.remove(&job.id) {
        job.cancel_flag.store(true, Ordering::Relaxed);
        return true;
    }
    false
}

fn cancel_active_or_queued_worker(
    id: JobId,
    active_worker: &Option<ActiveWorker>,
    queued_jobs: &VecDeque<WorkerJob>,
) -> bool {
    let mut canceled = false;
    if let Some(worker) = active_worker
        && worker.id == id
    {
        worker.cancel_flag.store(true, Ordering::Relaxed);
        canceled = true;
    }
    for job in queued_jobs {
        if job.id == id {
            job.cancel_flag.store(true, Ordering::Relaxed);
            canceled = true;
        }
    }
    canceled
}

fn cancel_all_worker_jobs(active_worker: &Option<ActiveWorker>, queued_jobs: &VecDeque<WorkerJob>) {
    if let Some(worker) = active_worker {
        worker.cancel_flag.store(true, Ordering::Relaxed);
    }
    for job in queued_jobs {
        job.cancel_flag.store(true, Ordering::Relaxed);
    }
}

fn finish_canceled_queued_worker_jobs(
    queued_jobs: &mut VecDeque<WorkerJob>,
    event_tx: &Sender<JobEvent>,
) {
    while let Some(job) = queued_jobs.pop_front() {
        job.cancel_flag.store(true, Ordering::Relaxed);
        let _ = event_tx.send(JobEvent::Finished {
            id: job.id,
            result: Err(JobError::canceled()),
        });
    }
}

#[cfg(test)]
fn execute_worker_job_with_backend(
    job: WorkerJob,
    event_tx: &Sender<JobEvent>,
    fs_backend: &dyn FsBackend,
) {
    run_single_job(job, event_tx, fs_backend);
}

fn run_single_job(job: WorkerJob, event_tx: &Sender<JobEvent>, fs_backend: &dyn FsBackend) {
    let WorkerJob {
        id,
        request,
        cancel_flag,
        ..
    } = job;
    let _ = event_tx.send(JobEvent::Started { id });

    if let Err(error) = ensure_not_canceled(cancel_flag.as_ref()) {
        let _ = event_tx.send(JobEvent::Finished {
            id,
            result: Err(JobError::from_io(error)),
        });
        return;
    }

    let totals = match measure_request_totals(&request, cancel_flag.as_ref()) {
        Ok(totals) => totals,
        Err(error) => {
            let _ = event_tx.send(JobEvent::Finished {
                id,
                result: Err(JobError::from_io(error)),
            });
            return;
        }
    };

    let mut progress = ProgressTracker::new(id, totals, event_tx, cancel_flag);
    progress.emit();
    if let Err(error) = progress.ensure_not_canceled() {
        let _ = event_tx.send(JobEvent::Finished {
            id,
            result: Err(JobError::from_io(error)),
        });
        return;
    }
    let result = execute_job(request, &mut progress, fs_backend).map_err(JobError::from_io);
    if result.is_ok() {
        progress.mark_done();
    }
    let _ = event_tx.send(JobEvent::Finished { id, result });
}

fn execute_job(
    request: JobRequest,
    progress: &mut ProgressTracker<'_>,
    fs_backend: &dyn FsBackend,
) -> io::Result<()> {
    match request {
        JobRequest::Vfs(crate::vfs::tasks::Task::Copy {
            location,
            sources,
            destination_dir,
            overwrite,
        }) => vfs_extract::extract(
            &crate::vfs::VfsPath::Mounted(location),
            &sources,
            &destination_dir,
            overwrite,
            progress,
        ),
        JobRequest::Vfs(_) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "VFS task requires the runtime adapter",
        )),
        JobRequest::CreateLinks {
            kind,
            sources,
            destination,
        } => links::create_links(kind, &sources, &destination, progress),
        JobRequest::EditSymlinks { paths, target } => {
            links::edit_symlinks(&paths, &target, progress)
        }
        JobRequest::ChangeMetadata { paths, change } => {
            metadata::change_metadata(&paths, &change, progress)
        }
        JobRequest::ExtractArchive {
            location,
            sources,
            destination_dir,
            overwrite,
        } => archive_extract::extract_archive(
            &location,
            &sources,
            &destination_dir,
            overwrite,
            progress,
        )
        .map_err(|error| {
            #[cfg(unix)]
            if error.raw_os_error() == Some(Errno::EILSEQ as i32) {
                return io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!(
                        "destination filesystem cannot represent an archive member name: {error}"
                    ),
                );
            }
            error
        }),
        JobRequest::LoadArchiveViewer { .. } | JobRequest::MeasureArchiveSelection { .. } => {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Archive preview and size jobs are executed by the runtime adapter",
            ))
        }
        JobRequest::Copy {
            sources,
            destination_dir,
            overwrite,
        } => copy_paths(&sources, &destination_dir, overwrite, progress),
        JobRequest::Move {
            ref sources,
            ref destination_dir,
            ref destination_names,
            overwrite,
        } => move_paths(
            sources,
            (request.kind() != JobKind::Rename).then_some(destination_dir.as_path()),
            destination_names.as_deref(),
            overwrite,
            progress,
            fs_backend,
        ),
        JobRequest::Delete { targets } => delete_paths(&targets, progress),
        JobRequest::Mkdir { path } => {
            progress.set_current_path(&path);
            fs_backend.create_dir(&path)?;
            progress.complete_item(&path);
            Ok(())
        }
        JobRequest::Rename {
            source,
            destination,
        } => {
            progress.set_current_path(&source);
            fs_backend.rename(&source, &destination)?;
            progress.complete_item(&destination);
            Ok(())
        }
        JobRequest::PersistSettings { paths, snapshot } => {
            let marker = paths
                .rc_ini_path
                .as_deref()
                .unwrap_or_else(|| Path::new("."));
            progress.set_current_path(marker);
            fs_backend.persist_settings(&paths, snapshot.as_ref())?;
            progress.complete_item(marker);
            Ok(())
        }
        JobRequest::RefreshPanel { .. } | JobRequest::ResolvePanelIdentity { .. } => {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "panel refresh jobs are executed by the runtime adapter",
            ))
        }
        JobRequest::Find { .. } => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "find jobs are executed by the runtime adapter",
        )),
        JobRequest::QuickCdSearch { .. } => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "quick-cd search jobs are executed by the runtime adapter",
        )),
        JobRequest::OpenDesktop { .. } => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "desktop-open jobs are executed by the runtime adapter",
        )),
        JobRequest::LoadViewer { .. }
        | JobRequest::RefreshViewer { .. }
        | JobRequest::CaptureCommand { .. }
        | JobRequest::ProbeFileType { .. }
        | JobRequest::LoadActionViewer { .. } => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "viewer jobs are executed by the runtime adapter",
        )),
        JobRequest::LoadQuickView { .. } => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "quick-view jobs are executed by the runtime adapter",
        )),
        JobRequest::MeasureSelection { .. } | JobRequest::MeasureDirectories { .. } => {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "selection-size jobs are executed by the runtime adapter",
            ))
        }
        JobRequest::BuildTree { .. } => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "tree jobs are executed by the runtime adapter",
        )),
    }
}

fn copy_paths(
    sources: &[PathBuf],
    destination_dir: &Path,
    overwrite: OverwritePolicy,
    progress: &mut ProgressTracker<'_>,
) -> io::Result<()> {
    for source in sources {
        progress.ensure_not_canceled()?;
        let destination = destination_path(source, destination_dir)?;
        let source_totals = measure_path_totals(source, progress.cancel_flag.as_ref())?;
        let Some(destination) =
            resolve_destination(source, destination, overwrite, source_totals, progress)?
        else {
            continue;
        };
        let copy_result = copy_path(source, &destination.path, progress);
        destination.finish(copy_result)?;
    }
    Ok(())
}

fn move_paths(
    sources: &[PathBuf],
    destination_dir: Option<&Path>,
    destination_names: Option<&[std::ffi::OsString]>,
    overwrite: OverwritePolicy,
    progress: &mut ProgressTracker<'_>,
    fs_backend: &dyn FsBackend,
) -> io::Result<()> {
    if let Some(destination_names) = destination_names
        && destination_names.len() != sources.len()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "move rename requires one destination name per source",
        ));
    }

    let move_plan = build_move_plan(sources, destination_dir, destination_names)?;
    validate_move_plan(&move_plan)?;

    for planned_move in move_plan {
        let source = planned_move.source;
        progress.ensure_not_canceled()?;
        let source_totals = if destination_dir.is_none() {
            // Renaming a directory entry requires no access to its contents.
            JobTotals { items: 1, bytes: 0 }
        } else {
            measure_path_totals(source, progress.cancel_flag.as_ref())?
        };
        let destination = if is_case_only_rename(source, &planned_move.destination)? {
            ResolvedDestination {
                path: planned_move.destination,
                overwrite_backup: None,
            }
        } else {
            let Some(destination) = resolve_destination(
                source,
                planned_move.destination,
                overwrite,
                source_totals,
                progress,
            )?
            else {
                continue;
            };
            destination
        };
        move_path(source, destination, source_totals, progress, fs_backend)?;
    }
    Ok(())
}

#[derive(Debug)]
struct PlannedMove<'a> {
    source: &'a Path,
    destination: PathBuf,
}

fn build_move_plan<'a>(
    sources: &'a [PathBuf],
    destination_dir: Option<&Path>,
    destination_names: Option<&[std::ffi::OsString]>,
) -> io::Result<Vec<PlannedMove<'a>>> {
    sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let destination_dir = destination_dir.or_else(|| source.parent()).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "rename source has no parent")
            })?;
            let destination = match destination_names {
                Some(destination_names) => {
                    let destination_name = &destination_names[index];
                    validate_custom_destination_name(destination_name)?;
                    destination_dir.join(destination_name)
                }
                None => destination_path(source, destination_dir)?,
            };
            if destination.file_name().is_none() || destination.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "move destination name is invalid",
                ));
            }
            validate_move_destination(source, &destination)?;
            Ok(PlannedMove {
                source,
                destination,
            })
        })
        .collect()
}

pub(crate) fn validate_custom_destination_name(
    destination_name: &std::ffi::OsStr,
) -> io::Result<()> {
    let path = Path::new(destination_name);
    let mut components = path.components();
    let is_single_normal_component = matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(component)), None) if component == path.as_os_str()
    );
    if is_single_normal_component && !destination_name.as_encoded_bytes().contains(&0) {
        return Ok(());
    }

    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("move destination name must be a single file name: {destination_name:?}"),
    ))
}

fn validate_move_plan(move_plan: &[PlannedMove<'_>]) -> io::Result<()> {
    let mut source_indices = HashMap::new();
    let mut destination_indices = HashMap::new();
    let mut source_identities: HashMap<ExistingPathIdentity, Vec<usize>> = HashMap::new();

    for (index, planned_move) in move_plan.iter().enumerate() {
        if let Some(previous_index) = source_indices.insert(planned_move.source, index) {
            return Err(move_plan_conflict_error(
                "source is selected more than once",
                &move_plan[previous_index],
                planned_move,
            ));
        }
        if let Some(previous_index) =
            destination_indices.insert(planned_move.destination.as_path(), index)
        {
            return Err(move_plan_conflict_error(
                "multiple sources have the same destination",
                &move_plan[previous_index],
                planned_move,
            ));
        }
        if let Some(identity) = existing_path_identity(planned_move.source)? {
            source_identities.entry(identity).or_default().push(index);
        }
    }

    let mut destination_identities = HashMap::new();
    for (destination_index, planned_move) in move_plan.iter().enumerate() {
        if let Some(source_index) = source_indices.get(planned_move.destination.as_path())
            && *source_index != destination_index
        {
            return Err(move_plan_conflict_error(
                "destination is another selected source",
                &move_plan[*source_index],
                planned_move,
            ));
        }
        if planned_move.source == planned_move.destination {
            continue;
        }

        if let Some(identity) = existing_path_identity(&planned_move.destination)? {
            if let Some(source_index) = source_identities.get(&identity).and_then(|indices| {
                indices
                    .iter()
                    .copied()
                    .find(|source_index| *source_index != destination_index)
            }) {
                return Err(move_plan_conflict_error(
                    "destination is another selected source",
                    &move_plan[source_index],
                    planned_move,
                ));
            }
            if let Some(previous_index) = destination_identities.insert(identity, destination_index)
            {
                return Err(move_plan_conflict_error(
                    "multiple sources have the same destination",
                    &move_plan[previous_index],
                    planned_move,
                ));
            }
        }
    }

    Ok(())
}

fn move_plan_conflict_error(
    reason: &str,
    first: &PlannedMove<'_>,
    second: &PlannedMove<'_>,
) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "conflicting move mappings ({reason}): {} -> {}; {} -> {}",
            first.source.to_string_lossy(),
            first.destination.to_string_lossy(),
            second.source.to_string_lossy(),
            second.destination.to_string_lossy(),
        ),
    )
}

fn move_path(
    source: &Path,
    destination: ResolvedDestination,
    source_totals: JobTotals,
    progress: &mut ProgressTracker<'_>,
    fs_backend: &dyn FsBackend,
) -> io::Result<()> {
    progress.set_current_path(source);
    if let Err(error) = validate_move_destination(source, &destination.path) {
        return destination.finish(Err(error));
    }
    match fs_backend.rename(source, &destination.path) {
        Ok(()) => {
            progress.advance_totals(source, source_totals);
        }
        Err(error) if is_cross_device_error(&error) => {
            if let Err(error) = copy_path(source, &destination.path, progress) {
                return destination.finish(Err(error));
            }
            // Cleanup can remove only part of the source. The complete copy
            // must stay in place from this point on.
            if let Err(error) = fs_backend.remove_path(source) {
                return Err(io::Error::other(PartialMove {
                    source: source.into(),
                    destination: destination.path,
                    backup: destination.overwrite_backup,
                    error,
                }));
            }
        }
        Err(error) => return destination.finish(Err(error)),
    }
    destination.finish(Ok(()))
}

#[derive(Debug)]
struct PartialMove {
    source: PathBuf,
    destination: PathBuf,
    backup: Option<PathBuf>,
    error: io::Error,
}

impl fmt::Display for PartialMove {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Partial move: complete copy at {:?}. Source cleanup failed at {:?}: {}.",
            self.destination, self.source, self.error,
        )?;
        if let Some(backup) = &self.backup {
            write!(formatter, " Previous destination retained at {backup:?}.")?;
        }
        Ok(())
    }
}

impl std::error::Error for PartialMove {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

fn is_case_only_rename(source: &Path, destination: &Path) -> io::Result<bool> {
    if source == destination {
        return Ok(false);
    }

    let (Some(source_name), Some(destination_name)) = (source.file_name(), destination.file_name())
    else {
        return Ok(false);
    };
    let names_differ_only_in_case = source_name != destination_name
        && source_name
            .to_str()
            .zip(destination_name.to_str())
            .is_some_and(|(source_name, destination_name)| {
                source_name.to_lowercase() == destination_name.to_lowercase()
            });
    if !names_differ_only_in_case {
        return Ok(false);
    }

    let source_parent = source.parent().unwrap_or_else(|| Path::new("."));
    let destination_parent = destination.parent().unwrap_or_else(|| Path::new("."));
    if !existing_paths_refer_to_same_entry(source_parent, destination_parent)?
        || !existing_paths_refer_to_same_entry(source, destination)?
    {
        return Ok(false);
    }

    let mut source_spelling_exists = false;
    let mut destination_spelling_exists = false;
    for entry in fs::read_dir(source_parent)? {
        let entry_name = entry?.file_name();
        source_spelling_exists |= entry_name == source_name;
        destination_spelling_exists |= entry_name == destination_name;
        if source_spelling_exists && destination_spelling_exists {
            return Ok(false);
        }
    }

    Ok(true)
}

#[cfg(unix)]
type ExistingPathIdentity = (u64, u64);

#[cfg(windows)]
type ExistingPathIdentity = String;

#[cfg(not(any(unix, windows)))]
type ExistingPathIdentity = PathBuf;

fn existing_path_identity(path: &Path) -> io::Result<Option<ExistingPathIdentity>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        match fs::symlink_metadata(path) {
            Ok(metadata) => Ok(Some((metadata.dev(), metadata.ino()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    #[cfg(windows)]
    {
        match fs::canonicalize(path) {
            Ok(path) => Ok(Some(path.to_string_lossy().to_lowercase())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    #[cfg(not(any(unix, windows)))]
    {
        match fs::canonicalize(path) {
            Ok(path) => Ok(Some(path)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn existing_paths_refer_to_same_entry(first: &Path, second: &Path) -> io::Result<bool> {
    if first == second {
        return Ok(true);
    }
    Ok(existing_path_identity(first)?
        .zip(existing_path_identity(second)?)
        .is_some_and(|(first, second)| first == second))
}

fn delete_paths(targets: &[PathBuf], progress: &mut ProgressTracker<'_>) -> io::Result<()> {
    for target in targets {
        progress.ensure_not_canceled()?;
        delete_path(target, progress)?;
    }
    Ok(())
}

fn copy_path(
    source: &Path,
    destination: &Path,
    progress: &mut ProgressTracker<'_>,
) -> io::Result<()> {
    progress.ensure_not_canceled()?;
    let metadata = fs::symlink_metadata(source)?;
    if metadata.is_dir() {
        validate_directory_destination_not_inside_source(source, destination, "copy")?;
    } else if !metadata.is_file() && !metadata.file_type().is_symlink() {
        return Err(unsupported_copy_source(source));
    }

    if path_entry_exists(destination)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "destination already exists: {}",
                destination.to_string_lossy()
            ),
        ));
    }

    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let stage = allocate_transfer_path(destination, STAGE_PREFIX, |stage| {
        copy_entry(source, stage, &metadata, progress)
    })?;
    let publish = progress
        .ensure_not_canceled()
        .and_then(|()| fs::rename(&stage, destination));
    if publish.is_err() {
        cleanup_stage(&stage);
    }
    publish?;
    progress.complete_item(source);
    Ok(())
}

fn copy_entry(
    source: &Path,
    destination: &Path,
    metadata: &fs::Metadata,
    progress: &mut ProgressTracker<'_>,
) -> io::Result<()> {
    progress.ensure_not_canceled()?;
    progress.set_current_path(source);
    // Only clean up entries we successfully created.
    let contents = if metadata.is_dir() {
        private_directories().create(destination)?;
        (|| {
            for entry in fs::read_dir(source)? {
                let entry = entry?;
                let child_source = entry.path();
                let child_destination = destination.join(entry.file_name());
                let child_metadata = fs::symlink_metadata(&child_source)?;
                copy_entry(&child_source, &child_destination, &child_metadata, progress)?;
                progress.complete_item(&child_source);
            }
            Ok(())
        })()
    } else if metadata.is_file() {
        let mut input = open_copy_source(source)?;
        let mut output = private_files().create_new(true).open(destination)?;
        copy_file_contents(&mut input, &mut output, progress)
    } else if metadata.file_type().is_symlink() {
        copy_symlink(source, destination)?;
        Ok(())
    } else {
        return Err(unsupported_copy_source(source));
    };
    let result = contents.and_then(|()| preserve_copied_metadata(destination, metadata));
    if result.is_err() {
        cleanup_stage(destination);
    }
    result
}

fn open_copy_source(source: &Path) -> io::Result<fs::File> {
    let mut source_options = fs::OpenOptions::new();
    source_options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Do not block if a regular file was replaced by a FIFO after inspection.
        source_options.custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits());
    }
    let file = source_options.open(source)?;
    if !file.metadata()?.is_file() {
        return Err(unsupported_copy_source(source));
    }
    Ok(file)
}

fn copy_file_contents(
    input: &mut fs::File,
    output: &mut fs::File,
    progress: &mut ProgressTracker<'_>,
) -> io::Result<()> {
    let mut buffer = [0_u8; COPY_BUFFER_SIZE];
    loop {
        progress.ensure_not_canceled()?;
        let bytes_read = input.read(&mut buffer)?;
        if bytes_read == 0 {
            break;
        }
        output.write_all(&buffer[..bytes_read])?;
        progress.advance_bytes(bytes_read as u64);
    }
    output.flush()
}

fn private_directories() -> fs::DirBuilder {
    let mut builder = fs::DirBuilder::new();
    // Set the mode before creating an entry in a potentially shared parent.
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    #[cfg(not(unix))]
    builder.recursive(false);
    builder
}

fn private_files() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

fn unsupported_copy_source(source: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "copy supports regular files, directories, and symlinks only: {}",
            source.display()
        ),
    )
}

fn path_entry_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn allocate_transfer_path(
    destination: &Path,
    prefix: &str,
    mut create: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    for _ in 0..16 {
        let nonce = crate::temp_names::nonce()?;
        let path = destination.with_file_name(format!("{prefix}{nonce:032x}"));
        if path == destination {
            continue;
        }
        match create(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("could not allocate a temporary path beside {destination:?}"),
    ))
}

fn delete_path(path: &Path, progress: &mut ProgressTracker<'_>) -> io::Result<()> {
    progress.ensure_not_canceled()?;
    let metadata = fs::symlink_metadata(path)?;
    progress.set_current_path(path);

    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            delete_path(&entry.path(), progress)?;
        }
        fs::remove_dir(path)?;
        progress.complete_item(path);
        return Ok(());
    }

    let bytes = if metadata.is_file() {
        metadata.len()
    } else {
        0
    };
    fs::remove_file(path)?;
    if bytes > 0 {
        progress.advance_bytes(bytes);
    }
    progress.complete_item(path);
    Ok(())
}

fn destination_path(source: &Path, destination_dir: &Path) -> io::Result<PathBuf> {
    let Some(name) = source.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("source has no file name: {}", source.to_string_lossy()),
        ));
    };
    Ok(destination_dir.join(name))
}

fn resolve_destination(
    source: &Path,
    mut destination: PathBuf,
    overwrite: OverwritePolicy,
    source_totals: JobTotals,
    progress: &mut ProgressTracker<'_>,
) -> io::Result<Option<ResolvedDestination>> {
    if source == destination {
        match overwrite {
            OverwritePolicy::Rename => {
                destination = renamed_destination(&destination)?;
            }
            OverwritePolicy::Overwrite | OverwritePolicy::Skip => {
                progress.advance_totals(source, source_totals);
                return Ok(None);
            }
        }
    }

    if path_entry_exists(&destination)? {
        match overwrite {
            OverwritePolicy::Overwrite => {
                let backup = allocate_transfer_path(&destination, BACKUP_PREFIX, |backup| {
                    rename_to_vacant_path(&destination, backup)
                })?;
                return Ok(Some(ResolvedDestination {
                    path: destination,
                    overwrite_backup: Some(backup),
                }));
            }
            OverwritePolicy::Skip => {
                progress.advance_totals(source, source_totals);
                return Ok(None);
            }
            OverwritePolicy::Rename => {
                destination = renamed_destination(&destination)?;
            }
        }
    }

    Ok(Some(ResolvedDestination {
        path: destination,
        overwrite_backup: None,
    }))
}

fn renamed_destination(destination: &Path) -> io::Result<PathBuf> {
    let parent = destination.parent().unwrap_or(Path::new("."));
    let file_name = destination
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("item"));

    for index in 1_usize.. {
        let suffix = if index == 1 {
            String::from("copy")
        } else {
            format!("copy{index}")
        };
        let mut candidate_name = file_name.to_os_string();
        candidate_name.push(format!(".{suffix}"));
        let candidate = parent.join(candidate_name);
        if !path_entry_exists(&candidate)? {
            return Ok(candidate);
        }
    }

    unreachable!("rename candidate generator should always return");
}

fn validate_move_destination(source: &Path, destination: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if metadata.is_dir() {
        validate_directory_destination_not_inside_source(source, destination, "move")?;
    }
    Ok(())
}

fn validate_directory_destination_not_inside_source(
    source: &Path,
    destination: &Path,
    operation: &str,
) -> io::Result<()> {
    if destination_parent_is_inside_source(source, destination)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "cannot {operation} directory into itself: {} -> {}",
                source.to_string_lossy(),
                destination.to_string_lossy()
            ),
        ));
    }
    Ok(())
}

fn destination_parent_is_inside_source(source: &Path, destination: &Path) -> io::Result<bool> {
    let source = fs::canonicalize(source)?;
    let destination_parent = destination.parent().unwrap_or_else(|| Path::new("."));
    let destination_parent = canonicalize_allowing_missing_tail(destination_parent)?;
    Ok(destination_parent == source || destination_parent.starts_with(&source))
}

fn canonicalize_allowing_missing_tail(path: &Path) -> io::Result<PathBuf> {
    for ancestor in path.ancestors() {
        let candidate = if ancestor.is_empty() {
            Path::new(".")
        } else {
            ancestor
        };
        match fs::canonicalize(candidate) {
            Ok(mut resolved) => {
                let tail = path
                    .strip_prefix(ancestor)
                    .unwrap_or_else(|_| Path::new(""));
                push_normalized_tail(&mut resolved, tail);
                return Ok(resolved);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }

    fs::canonicalize(path)
}

fn push_normalized_tail(base: &mut PathBuf, tail: &Path) {
    for component in tail.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                base.pop();
            }
            Component::Normal(part) => base.push(part),
            Component::Prefix(_) | Component::RootDir => base.push(component.as_os_str()),
        }
    }
}

fn copy_symlink(source: &Path, destination: &Path) -> io::Result<()> {
    let target = fs::read_link(source)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, destination)
    }
    #[cfg(windows)]
    {
        let parent = source.parent().unwrap_or(Path::new("."));
        let resolved_target = if target.is_absolute() {
            target.clone()
        } else {
            parent.join(&target)
        };
        let is_dir_target = fs::metadata(&resolved_target)
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false);
        if is_dir_target {
            std::os::windows::fs::symlink_dir(&target, destination)
        } else {
            std::os::windows::fs::symlink_file(&target, destination)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = target;
        let _ = destination;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symlink copy is not supported on this platform",
        ))
    }
}

fn preserve_copied_metadata(destination: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    let times = fs::FileTimes::new()
        .set_accessed(metadata.accessed()?)
        .set_modified(metadata.modified()?);
    if metadata.is_symlink() {
        return fs::set_times_nofollow(destination, times);
    }

    fs::set_times(destination, times)?;
    preserve_owner_best_effort(destination, metadata)?;
    // Grant group access only after the staged entry has its intended ownership.
    let permissions = metadata.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let mode = permissions.mode();
        // Set-ID bits must refer to the original owner and group.
        if mode & 0o6000 != 0 {
            let staged = fs::symlink_metadata(destination)?;
            if staged.uid() != metadata.uid() || staged.gid() != metadata.gid() {
                return fs::set_permissions(
                    destination,
                    fs::Permissions::from_mode(mode & !0o6000),
                );
            }
        }
    }
    fs::set_permissions(destination, permissions)
}

#[cfg(unix)]
fn preserve_owner_best_effort(destination: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    let uid = Uid::from_raw(metadata.uid());
    let gid = Gid::from_raw(metadata.gid());
    match chown(destination, Some(uid), Some(gid)) {
        Ok(()) => Ok(()),
        Err(Errno::EPERM) | Err(Errno::EACCES) => Ok(()),
        Err(error) => Err(io::Error::other(format!(
            "failed to preserve owner/group for {}: {error}",
            destination.to_string_lossy()
        ))),
    }
}

#[cfg(not(unix))]
fn preserve_owner_best_effort(_destination: &Path, _metadata: &fs::Metadata) -> io::Result<()> {
    Ok(())
}

fn remove_path(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn cleanup_stage(path: &Path) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.is_dir() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(
                path,
                fs::Permissions::from_mode(metadata.permissions().mode() | 0o700),
            );
        }
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                cleanup_stage(&entry.path());
            }
        }
        let _ = fs::remove_dir(path);
    } else {
        #[cfg(windows)]
        if !metadata.file_type().is_symlink() && metadata.permissions().readonly() {
            let mut permissions = metadata.permissions();
            permissions.set_readonly(false);
            let _ = fs::set_permissions(path, permissions);
        }
        let _ = fs::remove_file(path);
    }
}

#[derive(Debug)]
struct ResolvedDestination {
    path: PathBuf,
    overwrite_backup: Option<PathBuf>,
}

impl ResolvedDestination {
    fn finish(self, operation_result: io::Result<()>) -> io::Result<()> {
        let Some(backup) = self.overwrite_backup else {
            return operation_result;
        };

        match operation_result {
            Ok(()) => {
                // The transfer has committed. Cleanup may already have removed
                // part of the backup, so its failure must not trigger a retry or rollback.
                if let Err(error) = remove_path(&backup) {
                    tracing::warn!(
                        destination = %self.path.display(),
                        backup = %backup.display(),
                        %error,
                        "transfer completed but overwrite backup cleanup failed"
                    );
                }
                Ok(())
            }
            Err(operation_error) => {
                if path_entry_exists(&self.path)? {
                    remove_path(&self.path)?;
                }
                fs::rename(&backup, &self.path)?;
                Err(operation_error)
            }
        }
    }
}

fn rename_to_vacant_path(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        use rustix::io::Errno;

        match renameat_with(CWD, source, CWD, destination, RenameFlags::NOREPLACE) {
            // Older kernels and some filesystems lack exclusive rename.
            Err(error)
                if [Errno::NOSYS, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::INVAL]
                    .contains(&error) => {}
            result => return result.map_err(Into::into),
        }
    }

    if path_entry_exists(destination)? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(source, destination)
}

fn is_cross_device_error(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::CrossesDevices || error.raw_os_error() == Some(18)
}

fn canceled_error() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, JOB_CANCELED_MESSAGE)
}

fn is_canceled_message(message: &str) -> bool {
    message == JOB_CANCELED_MESSAGE
}

fn classify_message_error(message: &str) -> (JobErrorCode, JobRetryHint) {
    if is_canceled_message(message) {
        return (JobErrorCode::Canceled, JobRetryHint::None);
    }

    let normalized = message.to_ascii_lowercase();
    if normalized.contains("permission denied")
        || normalized.contains("operation not permitted")
        || normalized.contains("eacces")
        || normalized.contains("eperm")
    {
        return (JobErrorCode::PermissionDenied, JobRetryHint::Elevated);
    }
    if normalized.contains("already exists")
        || normalized.contains("file exists")
        || normalized.contains("eexist")
    {
        return (JobErrorCode::AlreadyExists, JobRetryHint::None);
    }
    if normalized.contains("not found")
        || normalized.contains("no such file")
        || normalized.contains("enoent")
    {
        return (JobErrorCode::NotFound, JobRetryHint::None);
    }
    if normalized.contains("invalid input")
        || normalized.contains("invalid argument")
        || normalized.contains("einval")
    {
        return (JobErrorCode::InvalidInput, JobRetryHint::None);
    }
    if normalized.contains("not supported")
        || normalized.contains("unsupported")
        || normalized.contains("enosys")
    {
        return (JobErrorCode::Unsupported, JobRetryHint::None);
    }
    if normalized.contains("interrupted") || normalized.contains("eintr") {
        return (JobErrorCode::Interrupted, JobRetryHint::Retry);
    }

    (JobErrorCode::Other, JobRetryHint::Retry)
}

fn ensure_not_canceled(cancel_flag: &AtomicBool) -> io::Result<()> {
    if cancel_flag.load(Ordering::Relaxed) {
        return Err(canceled_error());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default)]
struct JobTotals {
    items: u64,
    bytes: u64,
}

fn measure_request_totals(request: &JobRequest, cancel_flag: &AtomicBool) -> io::Result<JobTotals> {
    match request {
        JobRequest::Vfs(crate::vfs::tasks::Task::Copy {
            location, sources, ..
        }) => {
            let scan = crate::vfs::walk::scan(
                &crate::vfs::VfsPath::Mounted(location.clone()),
                sources,
                cancel_flag,
                true,
            )?;
            Ok(vfs_extract::totals(scan.entries.values()))
        }
        JobRequest::Vfs(_) => Ok(JobTotals { items: 1, bytes: 0 }),
        JobRequest::CreateLinks { sources, .. } => Ok(JobTotals {
            items: sources.len() as u64,
            bytes: 0,
        }),
        JobRequest::EditSymlinks { paths, .. } => Ok(JobTotals {
            items: paths.len() as u64,
            bytes: 0,
        }),
        JobRequest::ChangeMetadata { paths, .. } => Ok(JobTotals {
            items: paths.len() as u64,
            bytes: 0,
        }),
        JobRequest::ExtractArchive {
            location, sources, ..
        } => archive_extract::measure_archive_totals(location, sources, cancel_flag),
        JobRequest::Copy { sources, .. } => measure_paths_totals(sources, cancel_flag),
        JobRequest::Move { sources, .. } if request.kind() == JobKind::Rename => Ok(JobTotals {
            items: sources.len() as u64,
            bytes: 0,
        }),
        JobRequest::Move { sources, .. } => measure_paths_totals(sources, cancel_flag),
        JobRequest::Delete { targets } => measure_paths_totals(targets, cancel_flag),
        JobRequest::Mkdir { .. }
        | JobRequest::Rename { .. }
        | JobRequest::PersistSettings { .. }
        | JobRequest::RefreshPanel { .. }
        | JobRequest::ResolvePanelIdentity { .. }
        | JobRequest::QuickCdSearch { .. }
        | JobRequest::OpenDesktop { .. }
        | JobRequest::LoadViewer { .. }
        | JobRequest::RefreshViewer { .. }
        | JobRequest::CaptureCommand { .. }
        | JobRequest::ProbeFileType { .. }
        | JobRequest::LoadActionViewer { .. }
        | JobRequest::LoadArchiveViewer { .. }
        | JobRequest::MeasureArchiveSelection { .. }
        | JobRequest::LoadQuickView { .. }
        | JobRequest::MeasureSelection { .. }
        | JobRequest::MeasureDirectories { .. }
        | JobRequest::BuildTree { .. } => Ok(JobTotals { items: 1, bytes: 0 }),
        JobRequest::Find { .. } => Ok(JobTotals { items: 0, bytes: 0 }),
    }
}

fn measure_paths_totals(paths: &[PathBuf], cancel_flag: &AtomicBool) -> io::Result<JobTotals> {
    let mut totals = JobTotals::default();
    for path in paths {
        ensure_not_canceled(cancel_flag)?;
        let path_totals = measure_path_totals(path, cancel_flag)?;
        totals.items = totals.items.saturating_add(path_totals.items);
        totals.bytes = totals.bytes.saturating_add(path_totals.bytes);
    }
    Ok(totals)
}

fn measure_path_totals(path: &Path, cancel_flag: &AtomicBool) -> io::Result<JobTotals> {
    let mut totals = JobTotals::default();
    measure_path(path, &mut totals, cancel_flag)?;
    Ok(totals)
}

fn measure_path(path: &Path, totals: &mut JobTotals, cancel_flag: &AtomicBool) -> io::Result<()> {
    ensure_not_canceled(cancel_flag)?;
    let metadata = fs::symlink_metadata(path)?;
    totals.items = totals.items.saturating_add(1);

    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            ensure_not_canceled(cancel_flag)?;
            let entry = entry?;
            measure_path(&entry.path(), totals, cancel_flag)?;
        }
        return Ok(());
    }

    totals.bytes = totals.bytes.saturating_add(metadata.len());
    Ok(())
}

struct ProgressTracker<'a> {
    job_id: JobId,
    progress: JobProgress,
    event_tx: &'a Sender<JobEvent>,
    cancel_flag: Arc<AtomicBool>,
    #[cfg(test)]
    observer: Option<&'a dyn Fn(&JobProgress)>,
}

impl<'a> ProgressTracker<'a> {
    fn new(
        job_id: JobId,
        totals: JobTotals,
        event_tx: &'a Sender<JobEvent>,
        cancel_flag: Arc<AtomicBool>,
    ) -> Self {
        Self {
            job_id,
            progress: JobProgress {
                current_path: None,
                items_total: totals.items,
                items_done: 0,
                bytes_total: totals.bytes,
                bytes_done: 0,
            },
            event_tx,
            cancel_flag,
            #[cfg(test)]
            observer: None,
        }
    }

    fn emit(&self) {
        #[cfg(test)]
        if let Some(observer) = self.observer {
            observer(&self.progress);
        }
        let _ = self.event_tx.send(JobEvent::Progress {
            id: self.job_id,
            progress: self.progress.clone(),
        });
    }

    fn set_current_path(&mut self, path: &Path) {
        self.progress.current_path = Some(path.to_path_buf());
        self.emit();
    }

    fn advance_bytes(&mut self, bytes: u64) {
        self.progress.bytes_done = self
            .progress
            .bytes_done
            .saturating_add(bytes)
            .min(self.progress.bytes_total);
        self.emit();
    }

    fn complete_item(&mut self, path: &Path) {
        self.progress.current_path = Some(path.to_path_buf());
        self.progress.items_done = self
            .progress
            .items_done
            .saturating_add(1)
            .min(self.progress.items_total);
        self.emit();
    }

    fn advance_totals(&mut self, path: &Path, totals: JobTotals) {
        self.progress.current_path = Some(path.to_path_buf());
        self.progress.items_done = self
            .progress
            .items_done
            .saturating_add(totals.items)
            .min(self.progress.items_total);
        self.progress.bytes_done = self
            .progress
            .bytes_done
            .saturating_add(totals.bytes)
            .min(self.progress.bytes_total);
        self.emit();
    }

    fn mark_done(&mut self) {
        self.progress.current_path = None;
        self.progress.items_done = self.progress.items_total;
        self.progress.bytes_done = self.progress.bytes_total;
        self.emit();
    }

    fn ensure_not_canceled(&self) -> io::Result<()> {
        ensure_not_canceled(self.cancel_flag.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{self, Receiver};
    use std::thread;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time should be monotonic")
            .as_nanos();
        let root = env::temp_dir().join(format!("rc-jobs-{label}-{stamp}"));
        fs::create_dir_all(&root).expect("temp dir should be creatable");
        root
    }

    #[cfg(unix)]
    fn reset_file_permissions_for_cleanup(path: &Path) {
        let metadata = fs::metadata(path).expect("metadata should be readable");
        let mode = metadata.permissions().mode();
        let mut permissions = metadata.permissions();
        permissions.set_mode(mode | 0o200);
        let _ = fs::set_permissions(path, permissions);
    }

    #[cfg(not(unix))]
    fn reset_file_permissions_for_cleanup(path: &Path) {
        let mut permissions = fs::metadata(path)
            .expect("metadata should be readable")
            .permissions();
        permissions.set_readonly(false);
        let _ = fs::set_permissions(path, permissions);
    }

    fn recv_until_finished(event_rx: &Receiver<JobEvent>, manager: &mut JobManager) -> JobEvent {
        loop {
            let event = event_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("worker should emit job events");
            manager.handle_event(&event);
            if matches!(event, JobEvent::Finished { .. }) {
                return event;
            }
        }
    }

    #[derive(Default)]
    struct RecordingFsBackend {
        calls: Mutex<Vec<String>>,
    }

    impl RecordingFsBackend {
        fn push_call(&self, call: &str) {
            self.calls
                .lock()
                .expect("fs backend call log should not be poisoned")
                .push(String::from(call));
        }

        fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .expect("fs backend call log should not be poisoned")
                .clone()
        }
    }

    impl FsBackend for RecordingFsBackend {
        fn create_dir(&self, _path: &Path) -> io::Result<()> {
            self.push_call("mkdir");
            Ok(())
        }

        fn rename(&self, _source: &Path, _destination: &Path) -> io::Result<()> {
            self.push_call("rename");
            Ok(())
        }

        fn persist_settings(&self, _paths: &SettingsPaths, _snapshot: &Settings) -> io::Result<()> {
            self.push_call("persist-settings");
            Ok(())
        }
    }

    fn execute_request_with_backend(
        request: JobRequest,
        fs_backend: &dyn FsBackend,
    ) -> (JobEvent, JobStatusCounts) {
        let mut manager = JobManager::new();
        let worker_job = manager.enqueue(request);
        let (event_tx, event_rx) = mpsc::channel();
        execute_worker_job_with_backend(worker_job, &event_tx, fs_backend);
        let finished = recv_until_finished(&event_rx, &mut manager);
        (finished, manager.status_counts())
    }

    #[test]
    fn job_manager_tracks_status_and_progress() {
        let mut manager = JobManager::new();
        let job = manager.enqueue(JobRequest::Delete {
            targets: vec![PathBuf::from("/tmp/demo")],
        });

        assert_eq!(job.id, JobId(1));
        assert_eq!(manager.status_counts().queued, 1);

        manager.handle_event(&JobEvent::Started { id: job.id });
        manager.handle_event(&JobEvent::Progress {
            id: job.id,
            progress: JobProgress {
                current_path: Some(PathBuf::from("/tmp/demo")),
                items_total: 2,
                items_done: 1,
                bytes_total: 128,
                bytes_done: 64,
            },
        });

        let progress = manager
            .jobs()
            .first()
            .and_then(|record| record.progress.as_ref())
            .expect("progress should be tracked");
        assert_eq!(progress.percent(), 50);

        manager.handle_event(&JobEvent::Finished {
            id: job.id,
            result: Ok(()),
        });
        assert_eq!(manager.status_counts().succeeded, 1);
    }

    #[test]
    fn mkdir_request_uses_fs_backend() {
        let root = make_temp_dir("mkdir-backend");
        let target = root.join("created");
        let fs_backend = RecordingFsBackend::default();
        let (finished, counts) = execute_request_with_backend(
            JobRequest::Mkdir {
                path: target.clone(),
            },
            &fs_backend,
        );

        assert!(
            matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
            "mkdir request should succeed through backend"
        );
        assert_eq!(counts.succeeded, 1);
        assert!(
            !target.exists(),
            "test backend should avoid touching the filesystem directly"
        );
        assert_eq!(fs_backend.calls(), vec![String::from("mkdir")]);

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn rename_request_uses_fs_backend() {
        let root = make_temp_dir("rename-backend");
        let source = root.join("source.txt");
        let destination = root.join("destination.txt");
        fs::write(&source, "source").expect("source payload should be writable");
        let fs_backend = RecordingFsBackend::default();
        let (finished, counts) = execute_request_with_backend(
            JobRequest::Rename {
                source: source.clone(),
                destination: destination.clone(),
            },
            &fs_backend,
        );

        assert!(
            matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
            "rename request should succeed through backend"
        );
        assert_eq!(counts.succeeded, 1);
        assert!(
            source.exists() && !destination.exists(),
            "test backend should keep source in place without filesystem rename"
        );
        assert_eq!(fs_backend.calls(), vec![String::from("rename")]);

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn persist_settings_request_uses_fs_backend() {
        let root = make_temp_dir("persist-backend");
        let rc_ini = root.join("rc.ini");
        let mc_ini = root.join("mc.ini");
        let fs_backend = RecordingFsBackend::default();
        let (finished, counts) = execute_request_with_backend(
            JobRequest::PersistSettings {
                paths: SettingsPaths {
                    mc_ini_path: Some(mc_ini.clone()),
                    rc_ini_path: Some(rc_ini.clone()),
                },
                snapshot: Box::new(Settings::default()),
            },
            &fs_backend,
        );

        assert!(
            matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
            "persist-settings request should succeed through backend"
        );
        assert_eq!(counts.succeeded, 1);
        assert!(
            !rc_ini.exists() && !mc_ini.exists(),
            "test backend should avoid inline settings writes"
        );
        assert_eq!(fs_backend.calls(), vec![String::from("persist-settings")]);

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn worker_honors_cancel_flag() {
        let root = make_temp_dir("cancel");
        let source_dir = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source_dir).expect("source dir should exist");
        fs::create_dir_all(&destination).expect("destination dir should exist");

        let payload = vec![7_u8; 2 * 1024 * 1024];
        let source_file = source_dir.join("blob.bin");
        fs::write(&source_file, payload).expect("source payload should be writable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_file],
            destination_dir: destination,
            overwrite: OverwritePolicy::Skip,
        });
        let copy_id = copy_job.id;
        assert!(
            manager.request_cancel(copy_id),
            "cancel request should succeed for queued job"
        );
        assert!(
            !manager.request_cancel(copy_id),
            "an already-requested cancellation should be idempotent"
        );
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");
        command_tx
            .send(WorkerCommand::Cancel(copy_id))
            .expect("cancel command should send");

        let finished = recv_until_finished(&event_rx, &mut manager);
        match finished {
            JobEvent::Finished {
                result: Err(error), ..
            } => assert!(error.is_canceled(), "finished error should be cancellation"),
            _ => panic!("job should finish with a cancellation error"),
        }
        assert_eq!(manager.status_counts().canceled, 1);

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn worker_cancel_command_marks_queued_job_as_canceled() {
        let root = make_temp_dir("queued-cancel-command");
        let source_dir = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source_dir).expect("source dir should exist");
        fs::create_dir_all(&destination).expect("destination dir should exist");

        let payload = vec![8_u8; 512 * 1024];
        let source_file = source_dir.join("blob.bin");
        fs::write(&source_file, payload).expect("source payload should be writable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_file],
            destination_dir: destination,
            overwrite: OverwritePolicy::Skip,
        });
        let copy_id = copy_job.id;
        command_tx
            .send(WorkerCommand::Cancel(copy_id))
            .expect("cancel command should send");
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");

        let finished = recv_until_finished(&event_rx, &mut manager);
        match finished {
            JobEvent::Finished {
                result: Err(error), ..
            } => assert!(error.is_canceled(), "finished error should be cancellation"),
            _ => panic!("job should finish with a cancellation error"),
        }
        assert_eq!(manager.status_counts().canceled, 1);

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn worker_shutdown_finishes_queued_jobs_as_canceled() {
        let root = make_temp_dir("shutdown-queued-cancel");
        let mut manager = JobManager::new();
        let first_job = manager.enqueue(JobRequest::Mkdir {
            path: root.join("one"),
        });
        let second_job = manager.enqueue(JobRequest::Mkdir {
            path: root.join("two"),
        });
        let mut queued_jobs = VecDeque::from([first_job, second_job]);
        let (event_tx, event_rx) = mpsc::channel();

        finish_canceled_queued_worker_jobs(&mut queued_jobs, &event_tx);
        drop(event_tx);

        assert!(queued_jobs.is_empty(), "queued jobs should be drained");
        for event in event_rx {
            manager.handle_event(&event);
        }

        assert_eq!(manager.status_counts().canceled, 2);
        assert_eq!(manager.status_counts().queued, 0);
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[cfg(unix)]
    #[test]
    fn worker_rejects_fifo_copy_without_blocking_queue_or_shutdown() {
        use nix::sys::stat::Mode;

        let root = make_temp_dir("fifo-copy");
        let fifo = root.join("blocked.pipe");
        nix::unistd::mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            run_worker(command_rx, event_tx);
            done_tx.send(()).unwrap();
        });
        let mut manager = JobManager::new();
        let copy = manager.enqueue(JobRequest::Copy {
            sources: vec![fifo],
            destination_dir: root.join("destination"),
            overwrite: OverwritePolicy::Skip,
        });
        let copy_id = copy.id;
        let mkdir = manager.enqueue(JobRequest::Mkdir {
            path: root.join("queued"),
        });
        let mkdir_id = mkdir.id;
        command_tx.send(WorkerCommand::Run(Box::new(copy))).unwrap();
        command_tx
            .send(WorkerCommand::Run(Box::new(mkdir)))
            .unwrap();
        let mut finished = 0;
        while finished < 2 {
            if let JobEvent::Finished { id, result } =
                event_rx.recv_timeout(Duration::from_secs(2)).unwrap()
            {
                if id == copy_id {
                    assert_eq!(result.unwrap_err().code, JobErrorCode::Unsupported);
                } else {
                    assert_eq!(id, mkdir_id);
                    result.unwrap();
                }
                finished += 1;
            }
        }
        command_tx.send(WorkerCommand::Shutdown).unwrap();
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        worker.join().unwrap();
        assert!(!root.join("destination").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn copy_rejects_nested_special_files_and_restores_overwritten_destination() {
        use nix::sys::stat::Mode;
        use std::os::unix::net::UnixListener;

        let root = make_temp_dir("sp");
        let source = root.join("s");
        let destination_dir = root.join("destination");
        let destination = destination_dir.join("s");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination_dir).unwrap();
        fs::write(&destination, "original").unwrap();
        let special = source.join("x");
        for fifo in [true, false] {
            let listener = if fifo {
                nix::unistd::mkfifo(&special, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
                None
            } else {
                Some(UnixListener::bind(&special).unwrap())
            };
            let mut manager = JobManager::new();
            let job = manager.enqueue(JobRequest::Copy {
                sources: vec![source.clone()],
                destination_dir: destination_dir.clone(),
                overwrite: OverwritePolicy::Overwrite,
            });
            let (tx, rx) = mpsc::channel();
            execute_worker_job(job, &tx);
            match recv_until_finished(&rx, &mut manager) {
                JobEvent::Finished {
                    result: Err(error), ..
                } => assert_eq!(error.code, JobErrorCode::Unsupported),
                event => panic!("unexpected event: {event:?}"),
            }
            assert_eq!(fs::read_to_string(&destination).unwrap(), "original");
            drop(listener);
            fs::remove_file(&special).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn copy_file_rechecks_opened_source_without_blocking_on_fifo() {
        let root = make_temp_dir("fifo-open");
        let fifo = root.join("source");
        nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRUSR).unwrap();
        assert_eq!(
            open_copy_source(&fifo).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn worker_cancel_command_cancels_active_job() {
        let root = make_temp_dir("active-cancel-command");
        let source_dir = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source_dir).expect("source dir should exist");
        fs::create_dir_all(&destination).expect("destination dir should exist");

        let payload = vec![9_u8; 32 * 1024 * 1024];
        let source_file = source_dir.join("blob.bin");
        fs::write(&source_file, payload).expect("source payload should be writable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_file],
            destination_dir: destination,
            overwrite: OverwritePolicy::Skip,
        });
        let copy_id = copy_job.id;
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");

        loop {
            let event = event_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("worker should emit a start event");
            manager.handle_event(&event);
            match event {
                JobEvent::Started { id } if id == copy_id => {
                    command_tx
                        .send(WorkerCommand::Cancel(copy_id))
                        .expect("cancel command should send");
                    break;
                }
                JobEvent::Finished { .. } => panic!("copy finished before active cancel was sent"),
                _ => {}
            }
        }

        let finished = recv_until_finished(&event_rx, &mut manager);
        match finished {
            JobEvent::Finished {
                result: Err(error), ..
            } => assert!(error.is_canceled(), "finished error should be cancellation"),
            _ => panic!("job should finish with a cancellation error"),
        }
        assert_eq!(manager.status_counts().canceled, 1);

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn measure_request_totals_stops_when_cancel_is_requested() {
        let root = make_temp_dir("measure-cancel");
        let source_file = root.join("source.bin");
        fs::write(&source_file, vec![1_u8; 16 * 1024]).expect("source payload should be writable");

        let request = JobRequest::Delete {
            targets: vec![source_file],
        };
        let cancel_flag = Arc::new(AtomicBool::new(true));
        let error = measure_request_totals(&request, cancel_flag.as_ref())
            .expect_err("canceled preflight should fail");
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
        assert_eq!(error.to_string(), JOB_CANCELED_MESSAGE);

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[cfg(unix)]
    #[test]
    fn copy_and_move_policies_handle_dangling_destinations() {
        use std::os::unix::fs::symlink;

        let root = make_temp_dir("dangling-destinations");
        for moving in [false, true] {
            for overwrite in [
                OverwritePolicy::Skip,
                OverwritePolicy::Rename,
                OverwritePolicy::Overwrite,
            ] {
                let dir = root.join(format!("{moving}-{overwrite:?}"));
                let destination_dir = dir.join("destination");
                fs::create_dir_all(&destination_dir).unwrap();
                let source = dir.join("file");
                fs::write(&source, "source").unwrap();
                let destination = destination_dir.join("file");
                let alternate = destination_dir.join("file.copy");
                for path in [&destination, &alternate] {
                    symlink("missing", path).unwrap();
                }
                let request = if moving {
                    JobRequest::Move {
                        sources: vec![source.clone()],
                        destination_dir: destination_dir.clone(),
                        destination_names: None,
                        overwrite,
                    }
                } else {
                    JobRequest::Copy {
                        sources: vec![source.clone()],
                        destination_dir: destination_dir.clone(),
                        overwrite,
                    }
                };
                let mut manager = JobManager::new();
                let (tx, rx) = mpsc::channel();
                execute_worker_job(manager.enqueue(request), &tx);
                assert!(matches!(
                    recv_until_finished(&rx, &mut manager),
                    JobEvent::Finished { result: Ok(()), .. }
                ));
                assert_eq!(fs::read_link(&alternate).unwrap(), Path::new("missing"));
                match overwrite {
                    OverwritePolicy::Overwrite => {
                        assert_eq!(fs::read_to_string(&destination).unwrap(), "source")
                    }
                    OverwritePolicy::Skip | OverwritePolicy::Rename => {
                        assert_eq!(fs::read_link(&destination).unwrap(), Path::new("missing"));
                        if overwrite == OverwritePolicy::Rename {
                            assert_eq!(
                                fs::read_to_string(destination_dir.join("file.copy2")).unwrap(),
                                "source"
                            );
                        }
                    }
                }
                assert_eq!(
                    source.exists(),
                    !moving || overwrite == OverwritePolicy::Skip
                );
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn destination_candidates_propagate_metadata_errors() {
        let root = make_temp_dir("destination-metadata-errors");
        let parent = root.join("file");
        fs::write(&parent, "not a directory").unwrap();
        let destination = parent.join("child");
        assert!(path_entry_exists(&destination).is_err());
        assert!(renamed_destination(&destination).is_err());
        assert!(
            allocate_transfer_path(&destination, STAGE_PREFIX, |path| {
                private_files().create_new(true).open(path).map(drop)
            })
            .is_err()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn overwrite_backup_retries_a_collision_with_a_dangling_symlink() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("selection");
        fs::write(&destination, "original").unwrap();
        let mut occupied = None;
        let backup = allocate_transfer_path(&destination, BACKUP_PREFIX, |candidate| {
            if occupied.is_none() {
                std::os::unix::fs::symlink("missing", candidate).unwrap();
                occupied = Some(candidate.to_path_buf());
            }
            rename_to_vacant_path(&destination, candidate)
        })
        .unwrap();

        assert_eq!(
            fs::read_link(occupied.unwrap()).unwrap(),
            Path::new("missing")
        );
        assert_eq!(fs::read_to_string(backup).unwrap(), "original");
    }

    #[cfg(unix)]
    #[test]
    fn copy_and_overwrite_support_long_ascii_and_multibyte_names() {
        let root = tempfile::tempdir().unwrap();
        let destination_dir = root.path().join("destination");
        fs::create_dir(&destination_dir).unwrap();
        for name in [
            "a".repeat(255),
            format!("{}{}", "b".repeat(246), "界".repeat(3)),
        ] {
            assert_eq!(name.len(), 255);
            let source = root.path().join(&name);
            let destination = destination_dir.join(&name);
            for (overwrite, payload) in [
                (OverwritePolicy::Skip, "first copy"),
                (OverwritePolicy::Overwrite, "replacement"),
            ] {
                fs::write(&source, payload).unwrap();
                let (finished, _) = execute_request_with_backend(
                    JobRequest::Copy {
                        sources: vec![source.clone()],
                        destination_dir: destination_dir.clone(),
                        overwrite,
                    },
                    &LocalFsBackend,
                );
                assert!(
                    matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
                    "{finished:?}"
                );
                assert_eq!(fs::read_to_string(&destination).unwrap(), payload);
                assert_eq!(fs::read_dir(&destination_dir).unwrap().count(), 1);
            }
            fs::remove_file(destination).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn overwrite_rollback_removes_partial_dangling_symlink() {
        let root = make_temp_dir("dangling-rollback");
        let destination = root.join("destination");
        let backup = root.join("backup");
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("original"), "preserved").unwrap();
        std::os::unix::fs::symlink("missing", &destination).unwrap();
        let error = ResolvedDestination {
            path: destination.clone(),
            overwrite_backup: Some(backup),
        }
        .finish(Err(io::Error::other("copy failed")))
        .unwrap_err();
        assert_eq!(error.to_string(), "copy failed");
        assert_eq!(
            fs::read_to_string(destination.join("original")).unwrap(),
            "preserved"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_skip_policy_preserves_existing_destination() {
        let root = make_temp_dir("skip-policy");
        let source_dir = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source_dir).expect("source dir should exist");
        fs::create_dir_all(&destination).expect("destination dir should exist");

        let source_file = source_dir.join("demo.txt");
        let destination_file = destination.join("demo.txt");
        fs::write(&source_file, "source").expect("source payload should be writable");
        fs::write(&destination_file, "destination")
            .expect("destination payload should be writable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_file],
            destination_dir: destination,
            overwrite: OverwritePolicy::Skip,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");
        let finished = recv_until_finished(&event_rx, &mut manager);
        assert!(
            matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
            "copy should succeed with skip policy"
        );

        let content =
            fs::read_to_string(&destination_file).expect("destination should be readable");
        assert_eq!(
            content, "destination",
            "existing destination should be preserved"
        );

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn copy_overwrite_policy_replaces_existing_destination() {
        let root = make_temp_dir("overwrite-policy");
        let source_dir = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source_dir).expect("source dir should exist");
        fs::create_dir_all(&destination).expect("destination dir should exist");

        let source_file = source_dir.join("demo.txt");
        let destination_file = destination.join("demo.txt");
        fs::write(&source_file, "source").expect("source payload should be writable");
        fs::write(&destination_file, "destination")
            .expect("destination payload should be writable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_file],
            destination_dir: destination.clone(),
            overwrite: OverwritePolicy::Overwrite,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");
        let finished = recv_until_finished(&event_rx, &mut manager);
        assert!(
            matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
            "copy should succeed with overwrite policy"
        );

        let content =
            fs::read_to_string(&destination_file).expect("destination should be readable");
        assert_eq!(content, "source", "existing destination should be replaced");

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn committed_destination_survives_backup_cleanup_error() {
        let root = make_temp_dir("cleanup-error");
        let destination = root.join("destination");
        let invalid_parent = root.join("not-a-directory");
        fs::write(&destination, "committed").unwrap();
        fs::write(&invalid_parent, "file").unwrap();
        let backup = invalid_parent.join("backup");
        assert!(remove_path(&backup).is_err());
        ResolvedDestination {
            path: destination.clone(),
            overwrite_backup: Some(backup),
        }
        .finish(Ok(()))
        .expect("backup cleanup must not change a committed transfer's result");
        assert_eq!(fs::read_to_string(destination).unwrap(), "committed");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn copy_and_move_continue_after_readonly_backup_cleanup_fails() {
        if nix::unistd::geteuid().is_root() {
            return; // Root can remove entries from read-only directories.
        }
        let root = make_temp_dir("readonly-backup-cleanup");
        for moving in [false, true] {
            let dir = root.join(format!("{moving}"));
            let destination_dir = dir.join("destination");
            let destination = destination_dir.join("first");
            fs::create_dir_all(&destination).unwrap();
            fs::write(destination.join("original"), "original").unwrap();
            fs::set_permissions(&destination, fs::Permissions::from_mode(0o555)).unwrap();
            let first = dir.join("first");
            let second = dir.join("second");
            fs::write(&first, "replacement").unwrap();
            fs::write(&second, "next file").unwrap();
            let sources = vec![first.clone(), second.clone()];
            let request = if moving {
                JobRequest::Move {
                    sources,
                    destination_dir: destination_dir.clone(),
                    destination_names: None,
                    overwrite: OverwritePolicy::Overwrite,
                }
            } else {
                JobRequest::Copy {
                    sources,
                    destination_dir: destination_dir.clone(),
                    overwrite: OverwritePolicy::Overwrite,
                }
            };
            let mut manager = JobManager::new();
            let (tx, rx) = mpsc::channel();
            execute_worker_job(manager.enqueue(request), &tx);
            assert!(matches!(
                recv_until_finished(&rx, &mut manager),
                JobEvent::Finished { result: Ok(()), .. }
            ));
            assert_eq!(manager.status_counts().succeeded, 1);
            assert_eq!(fs::read_to_string(&destination).unwrap(), "replacement");
            assert_eq!(
                fs::read_to_string(destination_dir.join("second")).unwrap(),
                "next file"
            );
            assert_eq!(first.exists(), !moving);
            assert_eq!(second.exists(), !moving);
            let backup = fs::read_dir(&destination_dir)
                .unwrap()
                .map(|entry| entry.unwrap())
                .find(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(BACKUP_PREFIX)
                })
                .unwrap()
                .path();
            assert_eq!(
                fs::read_to_string(backup.join("original")).unwrap(),
                "original"
            );
            fs::set_permissions(backup, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_overwrite_restores_destination_when_copy_fails() {
        let root = make_temp_dir("overwrite-rollback");
        let source_root = root.join("source");
        let preserved_destination = source_root.join("source");
        fs::create_dir_all(&source_root).expect("source root should exist");
        fs::create_dir_all(&preserved_destination).expect("existing destination should exist");
        fs::write(source_root.join("new.txt"), "new payload")
            .expect("source payload should be writable");
        fs::write(preserved_destination.join("old.txt"), "preserved payload")
            .expect("existing destination payload should be writable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_root.clone()],
            destination_dir: source_root.clone(),
            overwrite: OverwritePolicy::Overwrite,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");
        let finished = recv_until_finished(&event_rx, &mut manager);
        match finished {
            JobEvent::Finished {
                result: Err(error), ..
            } => {
                assert_eq!(error.code, JobErrorCode::InvalidInput);
                assert!(
                    error.message.contains("cannot copy directory into itself"),
                    "copy should fail with self-copy validation"
                );
            }
            _ => panic!("copy should fail and restore destination"),
        }

        let preserved_content = fs::read_to_string(preserved_destination.join("old.txt"))
            .expect("preserved destination payload should remain readable");
        assert_eq!(
            preserved_content, "preserved payload",
            "failed overwrite should restore original destination content"
        );

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[cfg(unix)]
    #[test]
    fn copy_rejects_destination_inside_source_via_symlink_alias() {
        let root = make_temp_dir("copy-self-symlink");
        let source_root = root.join("source");
        let source_alias = root.join("source-alias");
        fs::create_dir_all(source_root.join("child")).expect("source tree should exist");
        fs::write(source_root.join("child/data.txt"), "x").expect("source file should exist");
        std::os::unix::fs::symlink(&source_root, &source_alias)
            .expect("source symlink should be creatable");

        let (event_tx, _event_rx) = mpsc::channel();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let mut progress = ProgressTracker::new(
            JobId(1),
            JobTotals { items: 2, bytes: 1 },
            &event_tx,
            cancel_flag,
        );
        let error = copy_path(
            &source_root,
            &source_alias.join("nested-copy"),
            &mut progress,
        )
        .expect_err("copy through source symlink alias should be rejected");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(
            error
                .to_string()
                .contains("cannot copy directory into itself"),
            "copy should fail with self-copy validation"
        );

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn copy_directory_allows_missing_destination_root() {
        let root = make_temp_dir("copy-directory-missing-root");
        let source_root = root.join("source");
        let destination_root = root.join("new-destination");
        fs::create_dir_all(&source_root).expect("source tree should exist");
        fs::write(source_root.join("data.txt"), "payload").expect("source file should exist");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_root.clone()],
            destination_dir: destination_root.clone(),
            overwrite: OverwritePolicy::Skip,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");
        let finished = recv_until_finished(&event_rx, &mut manager);
        assert!(
            matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
            "directory copy should create missing destination roots"
        );

        let copied_payload = fs::read_to_string(destination_root.join("source/data.txt"))
            .expect("copied file should be readable");
        assert_eq!(copied_payload, "payload");

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn copy_directory_rejects_missing_destination_parent_inside_source() {
        let root = make_temp_dir("copy-directory-missing-parent-inside-source");
        let source_root = root.join("source");
        fs::create_dir_all(&source_root).expect("source tree should exist");
        fs::write(source_root.join("data.txt"), "payload").expect("source file should exist");

        let (event_tx, _event_rx) = mpsc::channel();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let mut progress = ProgressTracker::new(
            JobId(1),
            JobTotals { items: 2, bytes: 7 },
            &event_tx,
            cancel_flag,
        );
        let error = copy_path(
            &source_root,
            &source_root.join("missing-parent/source"),
            &mut progress,
        )
        .expect_err("copy into missing parent below source should be rejected");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(
            error
                .to_string()
                .contains("cannot copy directory into itself"),
            "copy should fail with self-copy validation"
        );

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn move_validation_allows_normalized_sibling_destination_path() {
        let root = make_temp_dir("move-sibling-dotdot");
        let source_root = root.join("source");
        fs::create_dir_all(&source_root).expect("source tree should exist");
        let sibling_destination = source_root.join("..").join("moved");

        validate_move_destination(&source_root, &sibling_destination)
            .expect("normalized sibling destination should not be treated as self-move");

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn copy_file_canceled_does_not_leave_partial_destination() {
        let root = make_temp_dir("copy-file-cancel-cleanup");
        let source_file = root.join("source.bin");
        let destination_dir = root.join("destination");
        let destination_file = destination_dir.join("source.bin");
        fs::create_dir_all(&destination_dir).expect("destination directory should exist");
        fs::write(&source_file, vec![9_u8; 256 * 1024]).expect("source payload should be writable");

        let (event_tx, _event_rx) = mpsc::channel();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_after_first_write = |progress: &JobProgress| {
            if progress.bytes_done > 0 {
                cancel_flag.store(true, Ordering::Relaxed);
            }
        };
        let mut progress = ProgressTracker::new(
            JobId(1),
            JobTotals {
                items: 1,
                bytes: 256 * 1024,
            },
            &event_tx,
            Arc::clone(&cancel_flag),
        );
        progress.observer = Some(&cancel_after_first_write);
        let error = copy_path(&source_file, &destination_file, &mut progress)
            .expect_err("canceled copy should fail");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(error.to_string(), JOB_CANCELED_MESSAGE);
        assert!(
            !destination_file.exists(),
            "canceled copy should not materialize destination file"
        );

        assert!(fs::read_dir(&destination_dir).unwrap().next().is_none());

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[cfg(unix)]
    #[test]
    fn local_copy_keeps_staged_files_and_directories_private_while_writing() {
        use std::cell::Cell;

        for nested in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let source = root.path().join("source");
            let parent = root.path().join("destination");
            let destination = parent.join("result");
            fs::create_dir(&parent).unwrap();
            fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
            let source_file = if nested {
                fs::create_dir_all(source.join("child")).unwrap();
                fs::set_permissions(&source, fs::Permissions::from_mode(0o700)).unwrap();
                fs::set_permissions(source.join("child"), fs::Permissions::from_mode(0o755))
                    .unwrap();
                source.join("child/file")
            } else {
                source.clone()
            };
            let bytes = vec![42; 2 * COPY_BUFFER_SIZE];
            fs::write(&source_file, &bytes).unwrap();
            fs::set_permissions(&source_file, fs::Permissions::from_mode(0o600)).unwrap();

            let checked = Cell::new(false);
            let inspect_first_write = |progress: &JobProgress| {
                if progress.bytes_done == 0 || checked.replace(true) {
                    return;
                }
                assert!(!destination.exists());
                let stage = fs::read_dir(&parent)
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path();
                let staged_file = if nested {
                    for directory in [&stage, &stage.join("child")] {
                        assert_eq!(
                            fs::metadata(directory).unwrap().permissions().mode() & 0o077,
                            0
                        );
                    }
                    stage.join("child/file")
                } else {
                    stage
                };
                let metadata = fs::metadata(staged_file).unwrap();
                assert_eq!(metadata.len(), COPY_BUFFER_SIZE as u64);
                assert_eq!(metadata.permissions().mode() & 0o077, 0);
            };
            let (tx, _rx) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let totals = measure_path_totals(&source, &cancel).unwrap();
            let mut progress = ProgressTracker::new(JobId(1), totals, &tx, cancel);
            progress.observer = Some(&inspect_first_write);
            copy_path(&source, &destination, &mut progress).unwrap();
            assert!(checked.get());
            let copied_file = if nested {
                assert_eq!(
                    fs::metadata(&destination).unwrap().permissions().mode() & 0o777,
                    0o700
                );
                assert_eq!(
                    fs::metadata(destination.join("child"))
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o777,
                    0o755
                );
                destination.join("child/file")
            } else {
                destination
            };
            assert_eq!(
                fs::metadata(&copied_file).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(fs::read(copied_file).unwrap(), bytes);
        }
    }

    #[test]
    fn copy_rename_policy_creates_alternate_destination() {
        let root = make_temp_dir("rename-policy");
        let source_dir = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source_dir).expect("source dir should exist");
        fs::create_dir_all(&destination).expect("destination dir should exist");

        let source_file = source_dir.join("demo.txt");
        let destination_file = destination.join("demo.txt");
        fs::write(&source_file, "source").expect("source payload should be writable");
        fs::write(&destination_file, "destination")
            .expect("destination payload should be writable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_file],
            destination_dir: destination.clone(),
            overwrite: OverwritePolicy::Rename,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");
        let finished = recv_until_finished(&event_rx, &mut manager);
        assert!(
            matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
            "copy should succeed with rename policy"
        );

        let content_original =
            fs::read_to_string(&destination_file).expect("original destination should be readable");
        assert_eq!(content_original, "destination");

        let renamed_file = destination.join("demo.txt.copy");
        let content_renamed =
            fs::read_to_string(&renamed_file).expect("renamed destination should be readable");
        assert_eq!(content_renamed, "source");

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn copy_preserves_readonly_permission_bit() {
        let root = make_temp_dir("permissions");
        let source_dir = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source_dir).expect("source dir should exist");
        fs::create_dir_all(&destination).expect("destination dir should exist");

        let source_file = source_dir.join("readonly.txt");
        fs::write(&source_file, "readonly").expect("source payload should be writable");
        let mut permissions = fs::metadata(&source_file)
            .expect("source metadata should be readable")
            .permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&source_file, permissions).expect("source should become readonly");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_file],
            destination_dir: destination.clone(),
            overwrite: OverwritePolicy::Skip,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");
        let finished = recv_until_finished(&event_rx, &mut manager);
        assert!(
            matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
            "copy should finish successfully"
        );

        let copied_metadata = fs::metadata(destination.join("readonly.txt"))
            .expect("copied metadata should be readable");
        assert!(
            copied_metadata.permissions().readonly(),
            "readonly bit should be preserved"
        );

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        reset_file_permissions_for_cleanup(&root.join("source/readonly.txt"));
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn copy_preserves_file_modification_time() {
        let root = make_temp_dir("mtime");
        let source_dir = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source_dir).expect("source dir should exist");
        fs::create_dir_all(&destination).expect("destination dir should exist");

        let source_file = source_dir.join("mtime.txt");
        fs::write(&source_file, "mtime").expect("source payload should be writable");
        let expected_mtime = UNIX_EPOCH + Duration::from_secs(946_684_800);
        fs::set_times(
            &source_file,
            fs::FileTimes::new().set_modified(expected_mtime),
        )
        .expect("source mtime should be settable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_file],
            destination_dir: destination.clone(),
            overwrite: OverwritePolicy::Skip,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");
        let finished = recv_until_finished(&event_rx, &mut manager);
        assert!(
            matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
            "copy should finish successfully"
        );

        let copied_metadata = fs::metadata(destination.join("mtime.txt"))
            .expect("copied metadata should be readable");
        let copied_mtime = copied_metadata.modified().unwrap();
        assert_eq!(
            copied_mtime, expected_mtime,
            "copy should preserve source mtime"
        );

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[cfg(unix)]
    #[test]
    fn copy_preserves_symlink_entries() {
        use std::os::unix::fs::symlink;

        let root = make_temp_dir("symlink");
        let source_dir = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source_dir).expect("source dir should exist");
        fs::create_dir_all(&destination).expect("destination dir should exist");

        fs::write(source_dir.join("target.txt"), "target").expect("target file should exist");
        symlink("target.txt", source_dir.join("link.txt")).expect("symlink should be creatable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_dir.join("link.txt")],
            destination_dir: destination.clone(),
            overwrite: OverwritePolicy::Skip,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");
        let finished = recv_until_finished(&event_rx, &mut manager);
        assert!(
            matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
            "copy should finish successfully"
        );

        let copied_link = destination.join("link.txt");
        let copied_target = fs::read_link(&copied_link).expect("copied symlink should be readable");
        assert_eq!(
            copied_target,
            PathBuf::from("target.txt"),
            "symlink target should be preserved"
        );

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn batch_move_rejects_destination_that_is_another_source_before_mutating() {
        let root = make_temp_dir("move-target-source-collision");
        let first_source = root.join("a");
        let second_source = root.join("a.bak");
        let final_destination = root.join("a.bak.bak");
        fs::write(&first_source, "first payload").expect("first source should exist");
        fs::write(&second_source, "second payload").expect("second source should exist");

        let (finished, counts) = execute_request_with_backend(
            JobRequest::Move {
                sources: vec![first_source.clone(), second_source.clone()],
                destination_dir: root.clone(),
                destination_names: Some(vec!["a.bak".into(), "a.bak.bak".into()]),
                overwrite: OverwritePolicy::Overwrite,
            },
            &LocalFsBackend,
        );

        match finished {
            JobEvent::Finished {
                result: Err(error), ..
            } => {
                assert_eq!(error.code, JobErrorCode::InvalidInput);
                assert!(
                    error
                        .message
                        .contains("destination is another selected source")
                );
            }
            _ => panic!("conflicting batch move should fail"),
        }
        assert_eq!(counts.failed, 1);
        assert_eq!(
            fs::read_to_string(&first_source).expect("first source should remain readable"),
            "first payload"
        );
        assert_eq!(
            fs::read_to_string(&second_source).expect("second source should remain readable"),
            "second payload"
        );
        assert!(
            !final_destination.exists(),
            "preflight failure must not create a destination"
        );

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn batch_move_rejects_duplicate_destinations_before_mutating() {
        let root = make_temp_dir("move-duplicate-destination");
        let first_source = root.join("first.txt");
        let second_source = root.join("second.txt");
        let duplicate_destination = root.join("renamed.txt");
        fs::write(&first_source, "first payload").expect("first source should exist");
        fs::write(&second_source, "second payload").expect("second source should exist");

        let (finished, counts) = execute_request_with_backend(
            JobRequest::Move {
                sources: vec![first_source.clone(), second_source.clone()],
                destination_dir: root.clone(),
                destination_names: Some(vec!["renamed.txt".into(), "renamed.txt".into()]),
                overwrite: OverwritePolicy::Overwrite,
            },
            &LocalFsBackend,
        );

        match finished {
            JobEvent::Finished {
                result: Err(error), ..
            } => {
                assert_eq!(error.code, JobErrorCode::InvalidInput);
                assert!(
                    error
                        .message
                        .contains("multiple sources have the same destination")
                );
            }
            _ => panic!("duplicate batch destinations should fail"),
        }
        assert_eq!(counts.failed, 1);
        assert_eq!(
            fs::read_to_string(&first_source).expect("first source should remain readable"),
            "first payload"
        );
        assert_eq!(
            fs::read_to_string(&second_source).expect("second source should remain readable"),
            "second payload"
        );
        assert!(
            !duplicate_destination.exists(),
            "preflight failure must not create a destination"
        );

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn batch_move_rejects_custom_names_outside_the_destination_directory() {
        let root = make_temp_dir("move-name-escape");
        let destination_dir = root.join("destination");
        fs::create_dir(&destination_dir).expect("destination directory should exist");
        let source = root.join("source.txt");
        let outside = root.join("outside.txt");
        fs::write(&source, "source payload").expect("source should exist");
        fs::write(&outside, "outside payload").expect("outside file should exist");
        let invalid_names = [
            outside.to_string_lossy().into_owned(),
            String::from("../outside.txt"),
            String::from("nested/name.txt"),
            String::from("."),
            String::from("trailing/"),
        ];

        for invalid_name in invalid_names {
            let (finished, counts) = execute_request_with_backend(
                JobRequest::Move {
                    sources: vec![source.clone()],
                    destination_dir: destination_dir.clone(),
                    destination_names: Some(vec![invalid_name.into()]),
                    overwrite: OverwritePolicy::Overwrite,
                },
                &LocalFsBackend,
            );

            match finished {
                JobEvent::Finished {
                    result: Err(error), ..
                } => {
                    assert_eq!(error.code, JobErrorCode::InvalidInput);
                    assert!(
                        error.message.contains("must be a single file name"),
                        "invalid custom name should report its constraint"
                    );
                }
                _ => panic!("custom name outside the destination should fail"),
            }
            assert_eq!(counts.failed, 1);
            assert_eq!(
                fs::read_to_string(&source).expect("source should remain readable"),
                "source payload"
            );
            assert_eq!(
                fs::read_to_string(&outside).expect("outside file should remain readable"),
                "outside payload"
            );
        }

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[cfg(unix)]
    #[test]
    fn batch_move_allows_exact_self_maps_for_hard_linked_sources() {
        let root = make_temp_dir("move-hard-link-self-map");
        let first_source = root.join("first.txt");
        let second_source = root.join("second.txt");
        fs::write(&first_source, "shared payload").expect("first source should exist");
        fs::hard_link(&first_source, &second_source).expect("hard link should be creatable");

        let (finished, counts) = execute_request_with_backend(
            JobRequest::Move {
                sources: vec![first_source.clone(), second_source.clone()],
                destination_dir: root.clone(),
                destination_names: None,
                overwrite: OverwritePolicy::Skip,
            },
            &LocalFsBackend,
        );

        assert!(
            matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
            "exact hard-link self-maps should remain valid no-op moves"
        );
        assert_eq!(counts.succeeded, 1);
        assert_eq!(
            fs::read_to_string(&first_source).expect("first source should remain readable"),
            "shared payload"
        );
        assert_eq!(
            fs::read_to_string(&second_source).expect("second source should remain readable"),
            "shared payload"
        );

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn case_only_move_rename_uses_the_requested_spelling_for_every_policy() {
        let root = make_temp_dir("move-case-only");

        for (label, overwrite) in [
            ("skip", OverwritePolicy::Skip),
            ("rename", OverwritePolicy::Rename),
            ("overwrite", OverwritePolicy::Overwrite),
        ] {
            let policy_root = root.join(label);
            fs::create_dir(&policy_root).expect("policy directory should exist");
            let source = policy_root.join("foo.txt");
            let destination = policy_root.join("FOO.txt");
            fs::write(&source, label).expect("source should exist");

            let (finished, counts) = execute_request_with_backend(
                JobRequest::Move {
                    sources: vec![source],
                    destination_dir: policy_root.clone(),
                    destination_names: Some(vec!["FOO.txt".into()]),
                    overwrite,
                },
                &LocalFsBackend,
            );

            assert!(
                matches!(finished, JobEvent::Finished { result: Ok(()), .. }),
                "case-only rename should succeed with {label} policy"
            );
            assert_eq!(counts.succeeded, 1);
            let entry_names: Vec<String> = fs::read_dir(&policy_root)
                .expect("policy directory should be readable")
                .map(|entry| {
                    entry
                        .expect("directory entry should be readable")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            assert_eq!(
                entry_names,
                vec![String::from("FOO.txt")],
                "case-only rename should update the directory entry spelling"
            );
            assert_eq!(
                fs::read_to_string(&destination).expect("renamed file should be readable"),
                label
            );
        }

        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn move_rejects_destination_inside_source_tree() {
        let root = make_temp_dir("move-self");
        let source_root = root.join("source");
        fs::create_dir_all(source_root.join("child")).expect("source tree should exist");
        fs::write(source_root.join("child/data.txt"), "x").expect("source file should exist");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let move_job = manager.enqueue(JobRequest::Move {
            sources: vec![source_root.clone()],
            destination_dir: source_root.clone(),
            destination_names: None,
            overwrite: OverwritePolicy::Skip,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(move_job)))
            .expect("move command should send");
        let finished = recv_until_finished(&event_rx, &mut manager);
        match finished {
            JobEvent::Finished {
                result: Err(error), ..
            } => assert!(
                error.message.contains("cannot move directory into itself"),
                "move should reject recursive destination"
            ),
            _ => panic!("move should fail for recursive destination"),
        }

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn cross_device_overwrite_keeps_complete_copy_when_source_removal_fails_partway() {
        struct FailingCleanup;

        impl FsBackend for FailingCleanup {
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                LocalFsBackend.create_dir(path)
            }

            fn rename(&self, _source: &Path, _destination: &Path) -> io::Result<()> {
                Err(io::ErrorKind::CrossesDevices.into())
            }

            fn remove_path(&self, path: &Path) -> io::Result<()> {
                fs::remove_file(path.join("removed.txt")).unwrap();
                Err(io::ErrorKind::PermissionDenied.into())
            }

            fn persist_settings(
                &self,
                paths: &SettingsPaths,
                settings: &Settings,
            ) -> io::Result<()> {
                LocalFsBackend.persist_settings(paths, settings)
            }
        }

        let root = make_temp_dir("move-partial-cleanup");
        let source = root.join("selection");
        let destination_dir = root.join("into");
        let destination = destination_dir.join("selection");
        fs::create_dir(&source).unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(source.join("removed.txt"), "removed from source").unwrap();
        fs::write(source.join("remaining.txt"), "remaining at source").unwrap();
        fs::write(destination.join("old.txt"), "previous destination").unwrap();

        let (finished, counts) = execute_request_with_backend(
            JobRequest::Move {
                sources: vec![source.clone()],
                destination_dir: destination_dir.clone(),
                destination_names: None,
                overwrite: OverwritePolicy::Overwrite,
            },
            &FailingCleanup,
        );

        let JobEvent::Finished {
            result: Err(error), ..
        } = finished
        else {
            panic!("expected partial move failure, got {finished:?}");
        };
        assert_eq!(counts.failed, 1);
        assert_eq!(error.code, JobErrorCode::PartialMove);
        assert_eq!(error.retry_hint, JobRetryHint::None);
        assert!(!source.join("removed.txt").exists());
        assert!(source.join("remaining.txt").exists());
        assert_eq!(
            fs::read_to_string(destination.join("removed.txt")).unwrap(),
            "removed from source"
        );
        assert_eq!(
            fs::read_to_string(destination.join("remaining.txt")).unwrap(),
            "remaining at source"
        );
        let backup = fs::read_dir(destination_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path != &destination)
            .unwrap();
        assert_eq!(
            fs::read_to_string(backup.join("old.txt")).unwrap(),
            "previous destination"
        );
        for path in [source, destination, backup] {
            assert!(error.message.contains(&format!("{path:?}")), "{error:?}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn move_overwrite_restores_destination_when_validation_fails() {
        let root = make_temp_dir("move-overwrite-rollback");
        let source_root = root.join("source");
        let preserved_destination = source_root.join("source");
        fs::create_dir_all(source_root.join("child")).expect("source tree should exist");
        fs::create_dir_all(&preserved_destination).expect("existing destination should exist");
        fs::write(source_root.join("child/new.txt"), "new payload")
            .expect("source payload should be writable");
        fs::write(preserved_destination.join("old.txt"), "preserved payload")
            .expect("existing destination payload should be writable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let move_job = manager.enqueue(JobRequest::Move {
            sources: vec![source_root.clone()],
            destination_dir: source_root.clone(),
            destination_names: None,
            overwrite: OverwritePolicy::Overwrite,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(move_job)))
            .expect("move command should send");
        let finished = recv_until_finished(&event_rx, &mut manager);
        match finished {
            JobEvent::Finished {
                result: Err(error), ..
            } => {
                assert_eq!(error.code, JobErrorCode::InvalidInput);
                assert!(
                    error.message.contains("cannot move directory into itself"),
                    "move should fail with self-move validation"
                );
            }
            _ => panic!("move should fail and restore destination"),
        }

        let preserved_content = fs::read_to_string(preserved_destination.join("old.txt"))
            .expect("preserved destination payload should remain readable");
        assert_eq!(
            preserved_content, "preserved payload",
            "failed overwrite move should restore original destination content"
        );

        let leaked_backup = fs::read_dir(&source_root)
            .expect("source root should be readable")
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(BACKUP_PREFIX)
            });
        assert!(
            !leaked_backup,
            "failed overwrite move should clean up backup directories"
        );

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn worker_executes_copy_move_and_delete() {
        let root = make_temp_dir("ops");
        let source_dir = root.join("source");
        let copy_dest = root.join("copy-dest");
        let move_dest = root.join("move-dest");
        fs::create_dir_all(&source_dir).expect("source dir should exist");
        fs::create_dir_all(&copy_dest).expect("copy destination should exist");
        fs::create_dir_all(&move_dest).expect("move destination should exist");

        let source_file = source_dir.join("demo.txt");
        fs::write(&source_file, "demo").expect("source file should be writable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_file.clone()],
            destination_dir: copy_dest.clone(),
            overwrite: OverwritePolicy::Skip,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");
        let copy_done = recv_until_finished(&event_rx, &mut manager);
        assert!(
            matches!(copy_done, JobEvent::Finished { result: Ok(()), .. }),
            "copy should finish successfully"
        );
        assert!(
            copy_dest.join("demo.txt").exists(),
            "copy should create file"
        );

        let move_job = manager.enqueue(JobRequest::Move {
            sources: vec![source_file.clone()],
            destination_dir: move_dest.clone(),
            destination_names: None,
            overwrite: OverwritePolicy::Skip,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(move_job)))
            .expect("move command should send");
        let move_done = recv_until_finished(&event_rx, &mut manager);
        assert!(
            matches!(move_done, JobEvent::Finished { result: Ok(()), .. }),
            "move should finish successfully"
        );
        assert!(
            !source_file.exists(),
            "move should remove source file after success"
        );
        let moved_file = move_dest.join("demo.txt");
        assert!(
            moved_file.exists(),
            "move should create file in destination"
        );

        let delete_job = manager.enqueue(JobRequest::Delete {
            targets: vec![moved_file.clone()],
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(delete_job)))
            .expect("delete command should send");
        let delete_done = recv_until_finished(&event_rx, &mut manager);
        assert!(
            matches!(delete_done, JobEvent::Finished { result: Ok(()), .. }),
            "delete should finish successfully"
        );
        assert!(!moved_file.exists(), "delete should remove target file");

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn worker_emits_progress_updates_for_copy() {
        let root = make_temp_dir("progress");
        let source_dir = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source_dir).expect("source dir should exist");
        fs::create_dir_all(&destination).expect("destination dir should exist");

        let payload = vec![42_u8; 256 * 1024];
        let source_file = source_dir.join("blob.bin");
        fs::write(&source_file, payload).expect("source payload should be writable");

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || run_worker(command_rx, event_tx));

        let mut manager = JobManager::new();
        let copy_job = manager.enqueue(JobRequest::Copy {
            sources: vec![source_file],
            destination_dir: destination,
            overwrite: OverwritePolicy::Skip,
        });
        command_tx
            .send(WorkerCommand::Run(Box::new(copy_job)))
            .expect("copy command should send");

        let mut saw_progress = false;
        loop {
            let event = event_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("copy should emit events");
            if matches!(event, JobEvent::Progress { .. }) {
                saw_progress = true;
            }
            let finished = matches!(event, JobEvent::Finished { .. });
            manager.handle_event(&event);
            if finished {
                break;
            }
        }

        assert!(
            saw_progress,
            "copy should emit at least one progress update"
        );
        let progress = manager
            .last_job()
            .and_then(|job| job.progress.as_ref())
            .expect("job progress should be retained after completion");
        assert_eq!(progress.percent(), 100, "completed job should be at 100%");
        assert_eq!(progress.items_done, progress.items_total);
        assert_eq!(progress.bytes_done, progress.bytes_total);

        command_tx
            .send(WorkerCommand::Shutdown)
            .expect("shutdown should send");
        worker
            .join()
            .expect("worker thread should terminate cleanly");
        fs::remove_dir_all(&root).expect("temp tree should be removable");
    }

    #[test]
    fn permission_denied_maps_to_elevated_retry_hint() {
        let error = JobError::from_io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "permission denied",
        ));
        assert_eq!(error.code, JobErrorCode::PermissionDenied);
        assert_eq!(error.retry_hint, JobRetryHint::Elevated);
    }

    #[test]
    fn message_classifier_maps_common_error_patterns() {
        let not_found = JobError::from_message("No such file or directory (os error 2)");
        assert_eq!(not_found.code, JobErrorCode::NotFound);
        assert_eq!(not_found.retry_hint, JobRetryHint::None);

        let denied = JobError::from_message("permission denied while opening destination");
        assert_eq!(denied.code, JobErrorCode::PermissionDenied);
        assert_eq!(denied.retry_hint, JobRetryHint::Elevated);

        let invalid = JobError::from_message("invalid argument passed to operation");
        assert_eq!(invalid.code, JobErrorCode::InvalidInput);
        assert_eq!(invalid.retry_hint, JobRetryHint::None);
    }

    #[test]
    fn user_message_includes_retry_guidance() {
        let retry = JobError::from_message("temporary io interruption");
        assert!(
            retry.user_message().contains("retry recommended"),
            "retry hint should be surfaced in user-facing message"
        );

        let elevated = JobError::from_message("permission denied");
        assert!(
            elevated.user_message().contains("elevated privileges"),
            "elevated hint should be surfaced in user-facing message"
        );
    }
}
