use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::{OverwritePolicy, PanelFilter, PanelListingFormat, SortMode};
use rc_shell::ShellSettings;

pub const DEFAULT_PANELIZE_PRESETS: &[(&str, &str)] = &[
    ("All files", "find . -type f"),
    ("Backup files", "find . -name '*.orig'"),
    ("Rejected patches", "find . -name '*.rej'"),
    ("Core files", "find . -name core"),
    ("Setuid files", "find . -type f -perm -4000"),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsCategory {
    Configuration,
    Layout,
    PanelOptions,
    Confirmation,
    Appearance,
    DisplayBits,
    LearnKeys,
    VirtualFs,
}

impl SettingsCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Configuration => "Configuration",
            Self::Layout => "Layout",
            Self::PanelOptions => "Panel options",
            Self::Confirmation => "Confirmation",
            Self::Appearance => "Appearance",
            Self::DisplayBits => "Display bits",
            Self::LearnKeys => "Learn keys",
            Self::VirtualFs => "Virtual FS",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Settings {
    pub configuration: ConfigurationSettings,
    pub shell: ShellSettings,
    pub layout: LayoutSettings,
    pub panel_options: PanelOptionsSettings,
    pub confirmation: ConfirmationSettings,
    pub appearance: AppearanceSettings,
    pub display_bits: DisplayBitsSettings,
    pub learn_keys: LearnKeysSettings,
    pub virtual_fs: VirtualFsSettings,
    pub advanced: AdvancedSettings,
    pub save_setup: SaveSetupMetadata,
}

impl Settings {
    pub fn mark_dirty(&mut self) {
        self.save_setup.dirty = true;
    }

    pub fn mark_saved(&mut self, saved_at: SystemTime) {
        self.save_setup.dirty = false;
        self.save_setup.last_saved_at = Some(saved_at);
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigurationSettings {
    pub default_overwrite_policy: OverwritePolicy,
    pub macos_option_symbols: bool,
    pub change_directory_on_exit: bool,
    pub editor_command: Option<String>,
    pub hotlist: Vec<HotlistEntry>,
    pub panelize_presets: Vec<PanelizePreset>,
    pub keymap_override: Option<PathBuf>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HotlistEntry {
    pub label: String,
    pub path: PathBuf,
}

impl HotlistEntry {
    pub fn new(label: impl Into<String>, path: PathBuf) -> Self {
        Self {
            label: label.into(),
            path,
        }
    }

    pub fn from_legacy_path(path: PathBuf) -> Self {
        let label = path.to_string_lossy().into_owned();
        Self { label, path }
    }

    pub fn suggested_label(path: &Path) -> String {
        path.file_name()
            .filter(|name| !name.is_empty())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PanelizePreset {
    pub label: String,
    pub command: String,
}

impl PanelizePreset {
    pub fn new(label: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            command: command.into(),
        }
    }

    pub fn from_legacy_command(command: impl Into<String>) -> Self {
        let command = command.into();
        let label = DEFAULT_PANELIZE_PRESETS
            .iter()
            .find_map(|(label, default_command)| (*default_command == command).then_some(*label))
            .unwrap_or(command.as_str())
            .to_string();
        Self { label, command }
    }
}

impl Default for ConfigurationSettings {
    fn default() -> Self {
        Self {
            default_overwrite_policy: OverwritePolicy::Skip,
            macos_option_symbols: cfg!(target_os = "macos"),
            change_directory_on_exit: true,
            editor_command: None,
            hotlist: Vec::new(),
            panelize_presets: DEFAULT_PANELIZE_PRESETS
                .iter()
                .map(|(label, command)| PanelizePreset::new(*label, *command))
                .collect(),
            keymap_override: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayoutSettings {
    pub show_menu_bar: bool,
    pub show_button_bar: bool,
    pub show_debug_status: bool,
    pub show_panel_totals: bool,
    pub status_message_timeout_seconds: u64,
    pub jobs_dialog_width: u16,
    pub jobs_dialog_height: u16,
    pub help_dialog_width: u16,
    pub help_dialog_height: u16,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            show_menu_bar: true,
            show_button_bar: true,
            show_debug_status: true,
            show_panel_totals: true,
            status_message_timeout_seconds: 10,
            jobs_dialog_width: 92,
            jobs_dialog_height: 24,
            help_dialog_width: 116,
            help_dialog_height: 36,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PanelOptionsSettings {
    pub show_hidden_files: bool,
    pub sort_modes: [SortMode; 2],
    pub listing_formats: [PanelListingFormat; 2],
    pub user_listing_formats: [String; 2],
    pub filename_encodings: [crate::FilenameEncoding; 2],
    pub filters: [PanelFilter; 2],
}

impl Default for PanelOptionsSettings {
    fn default() -> Self {
        Self {
            show_hidden_files: true,
            sort_modes: [SortMode::default(); 2],
            listing_formats: [PanelListingFormat::Full; 2],
            filename_encodings: [crate::FilenameEncoding::Utf8; 2],
            user_listing_formats: std::array::from_fn(|_| {
                crate::DEFAULT_USER_LISTING_FORMAT.into()
            }),
            filters: std::array::from_fn(|_| PanelFilter::default()),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfirmationSettings {
    pub confirm_delete: bool,
    pub confirm_overwrite: bool,
    pub confirm_quit: bool,
    pub confirm_hotlist_delete: bool,
}

impl Default for ConfirmationSettings {
    fn default() -> Self {
        Self {
            confirm_delete: true,
            confirm_overwrite: true,
            confirm_quit: false,
            confirm_hotlist_delete: true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppearanceSettings {
    pub skin: String,
    pub skin_dirs: Vec<PathBuf>,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            skin: String::from("default"),
            skin_dirs: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisplayBitsSettings {
    pub utf8_output: bool,
    pub eight_bit_input: bool,
}

impl Default for DisplayBitsSettings {
    fn default() -> Self {
        Self {
            utf8_output: true,
            eight_bit_input: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct LearnKeysSettings {
    pub last_learned_binding: Option<String>,
    pub bindings: Vec<crate::keymap::LearnedBinding>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VirtualFsSettings {
    pub vfs_enabled: bool,
    pub ftp_enabled: bool,
    pub shell_link_enabled: bool,
    pub sftp_enabled: bool,
}

impl Default for VirtualFsSettings {
    fn default() -> Self {
        Self {
            vfs_enabled: true,
            ftp_enabled: true,
            shell_link_enabled: true,
            sftp_enabled: true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdvancedSettings {
    pub page_step: usize,
    pub viewer_page_step: usize,
    pub max_find_results: usize,
    pub tree_max_depth: usize,
    pub tree_max_entries: usize,
}

impl Default for AdvancedSettings {
    fn default() -> Self {
        Self {
            page_step: 10,
            viewer_page_step: 20,
            max_find_results: 2_000,
            tree_max_depth: 6,
            tree_max_entries: 2_000,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct SaveSetupMetadata {
    pub dirty: bool,
    pub last_saved_at: Option<SystemTime>,
}
