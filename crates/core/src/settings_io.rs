use crate::{
    FindNameMode, HotlistEntry, OverwritePolicy, PanelListingFormat, PanelizePreset, Settings,
    SortField,
};
use rc_shell::{ShellDialect, ShellHistoryMode, ShellMode, ShellSettings};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MC_CONFIG_SECTION: &str = "Midnight-Commander";
const MC_SKIN_KEY: &str = "skin";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsPaths {
    pub mc_ini_path: Option<PathBuf>,
    pub rc_ini_path: Option<PathBuf>,
}

pub fn settings_paths() -> SettingsPaths {
    settings_paths_from_env(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn settings_paths_from_env(
    xdg_config_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> SettingsPaths {
    let config = xdg_config_home
        .filter(|path| path.is_absolute())
        .or_else(|| {
            home.filter(|path| path.is_absolute())
                .map(|path| path.join(".config"))
        });
    SettingsPaths {
        mc_ini_path: config.as_ref().map(|root| root.join("mc/ini")),
        rc_ini_path: config.map(|root| root.join("rc/settings.ini")),
    }
}

pub fn load_settings(paths: &SettingsPaths) -> io::Result<Settings> {
    let mut settings = Settings::default();

    if let Some(path) = paths.rc_ini_path.as_deref() {
        let source = match fs::read_to_string(path) {
            Ok(source) => Some(source),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if let Some(source) = source {
            apply_rc_settings_ini(&mut settings, &source);
        }
    }

    settings.save_setup.dirty = false;
    Ok(settings)
}

pub fn save_settings(paths: &SettingsPaths, settings: &Settings) -> io::Result<()> {
    if let Some(path) = paths.rc_ini_path.as_deref() {
        write_atomic(path, &render_rc_settings_ini(settings))?;
    }
    Ok(())
}

/// Import the selected Midnight Commander skin and persist it in rc's settings.
pub fn import_mc_skin(paths: &SettingsPaths) -> io::Result<String> {
    let (Some(mc_ini_path), Some(_)) = (&paths.mc_ini_path, &paths.rc_ini_path) else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "configuration directory unavailable",
        ));
    };
    let skin = read_skin_from_mc_ini(mc_ini_path)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("no skin configured in {mc_ini_path:?}"),
        )
    })?;
    let mut settings = load_settings(paths)?;
    settings.appearance.skin.clone_from(&skin);
    save_settings(paths, &settings)?;
    Ok(skin)
}

pub fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

pub fn read_skin_from_mc_ini(path: &Path) -> io::Result<Option<String>> {
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };

    let mut in_mc_section = false;
    for raw_line in source.lines() {
        let line = raw_line.trim();
        if let Some(section_name) = parse_ini_section_name(line) {
            in_mc_section = section_name.eq_ignore_ascii_case(MC_CONFIG_SECTION);
            continue;
        }
        if !in_mc_section || line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case(MC_SKIN_KEY) {
            let value = value.trim();
            if value.is_empty() {
                return Ok(None);
            }
            return Ok(Some(value.to_string()));
        }
    }

    Ok(None)
}

fn write_atomic(path: &Path, content: &str) -> io::Result<()> {
    // Preserve an rc settings symlink by updating its existing regular target.
    let resolved;
    let path = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            resolved = fs::canonicalize(path).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("cannot resolve settings symlink {path:?}: {error}"),
                )
            })?;
            if !fs::metadata(&resolved)?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("settings symlink {path:?} must point to a regular file"),
                ));
            }
            &resolved
        }
        Ok(_) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => path,
        Err(error) => return Err(error),
    };
    if let Some(parent) = path.parent() {
        let mut directories = fs::DirBuilder::new();
        directories.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directories.mode(0o700);
        }
        directories.create(parent)?;
    }
    let stem = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("settings");
    let (tmp, tmp_file) = create_atomic_temp_file(path, stem)?;
    let mut temp = AtomicTempCleanup::new(tmp, tmp_file);
    temp.file_mut().write_all(content.as_bytes())?;
    temp.file_mut().sync_all()?;
    temp.close();
    #[cfg(windows)]
    {
        match fs::rename(temp.path(), path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                fs::remove_file(path)?;
                fs::rename(temp.path(), path)?;
            }
            Err(error) => return Err(error),
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(temp.path(), path)?;
    }
    temp.disarm();
    sync_parent_dir(path)
}

fn create_atomic_temp_file(path: &Path, stem: &str) -> io::Result<(PathBuf, fs::File)> {
    const CREATE_ATTEMPTS: usize = 16;

    for _ in 0..CREATE_ATTEMPTS {
        let nonce = crate::temp_names::nonce()?;
        let tmp = path.with_file_name(format!("{stem}.tmp-{nonce:032x}"));
        match open_new_atomic_temp(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a unique settings temp file",
    ))
}

fn open_new_atomic_temp(path: &Path) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

struct AtomicTempCleanup {
    path: PathBuf,
    file: Option<fs::File>,
    armed: bool,
}

impl AtomicTempCleanup {
    fn new(path: PathBuf, file: fs::File) -> Self {
        Self {
            path,
            file: Some(file),
            armed: true,
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn file_mut(&mut self) -> &mut fs::File {
        self.file.as_mut().expect("atomic temp file is open")
    }

    fn close(&mut self) {
        self.file.take();
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for AtomicTempCleanup {
    fn drop(&mut self) {
        self.close();
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(windows)]
fn sync_parent_dir(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
fn sync_parent_dir(path: &Path) -> io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::File::open(parent)?.sync_all()
}

fn parse_ini_section_name(line: &str) -> Option<&str> {
    let line = line.trim();
    if line.starts_with('[') && line.ends_with(']') {
        return Some(line[1..line.len() - 1].trim());
    }
    None
}

fn encoded_path_setting(path: &Path) -> Option<String> {
    let encoded = rc_shell::encode_path_text(path.as_os_str());
    (path.to_str() != Some(encoded.as_str()) || encoded.trim() != encoded).then_some(encoded)
}

fn render_path_setting(key: &str, path: &Path) -> String {
    match encoded_path_setting(path) {
        Some(encoded) => format!("{key}_encoded={encoded}"),
        None => format!("{key}={}", path.to_str().expect("plain Unicode path")),
    }
}

fn render_hotlist_entry(entry: &HotlistEntry) -> String {
    format!(
        "{}\t{}",
        escape_settings_field(&entry.label),
        escape_settings_field(&entry.path.to_string_lossy())
    )
}

fn parse_hotlist_entry(value: &str) -> Option<HotlistEntry> {
    let (label, path) = value.split_once('\t')?;
    let label = unescape_settings_field(label)?;
    let path = PathBuf::from(unescape_settings_field(path)?);
    if path.is_empty() {
        return None;
    }
    if label.is_empty() {
        Some(HotlistEntry::from_legacy_path(path))
    } else {
        Some(HotlistEntry::new(label, path))
    }
}

fn render_panelize_preset(preset: &PanelizePreset) -> String {
    format!(
        "{}\t{}",
        escape_settings_field(&preset.label),
        escape_settings_field(&preset.command)
    )
}

fn parse_panelize_preset(value: &str) -> Option<PanelizePreset> {
    let (label, command) = value.split_once('\t')?;
    let label = unescape_settings_field(label)?;
    let command = unescape_settings_field(command)?;
    if label.is_empty() || command.is_empty() {
        return None;
    }
    Some(PanelizePreset::new(label, command))
}

fn escape_settings_field(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            ' ' => escaped.push_str("\\s"),
            '\t' => escaped.push_str("\\t"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            character if character.is_whitespace() || character.is_control() => {
                escaped.push_str(&format!("\\u{{{:x}}}", character as u32));
            }
            _ => escaped.push(character),
        }
    }
    escaped
}

fn unescape_settings_field(value: &str) -> Option<String> {
    let mut unescaped = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            unescaped.push(character);
            continue;
        }
        match characters.next()? {
            '\\' => unescaped.push('\\'),
            's' => unescaped.push(' '),
            't' => unescaped.push('\t'),
            'n' => unescaped.push('\n'),
            'r' => unescaped.push('\r'),
            'u' => {
                if characters.next()? != '{' {
                    return None;
                }
                let mut value = 0_u32;
                let mut digits = 0_usize;
                loop {
                    let character = characters.next()?;
                    if character == '}' {
                        if digits == 0 {
                            return None;
                        }
                        break;
                    }
                    let digit = character.to_digit(16)?;
                    value = value.checked_mul(16)?.checked_add(digit)?;
                    digits += 1;
                    if digits > 6 {
                        return None;
                    }
                }
                unescaped.push(char::from_u32(value)?);
            }
            _ => return None,
        }
    }
    Some(unescaped)
}

fn apply_rc_settings_ini(settings: &mut Settings, source: &str) {
    let mut section = String::new();
    let mut saw_configuration_section = false;
    let mut saw_hotlist = false;
    let mut saw_panelize_presets = false;
    let mut saw_skin_dirs = false;
    let mut shell = RawShellSection::default();

    for raw_line in source.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }

        if let Some(section_name) = parse_ini_section_name(line) {
            section = section_name.to_ascii_lowercase();
            if section == "configuration" {
                saw_configuration_section = true;
            }
            if section == "shell" {
                shell.present = true;
            }
            continue;
        }

        let Some((raw_key, raw_value)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let value = raw_value.trim();

        match (section.as_str(), key.as_str()) {
            ("shell", "mode") => shell.mode = Some(value.to_string()),
            ("shell", "program") => match unescape_settings_field(value) {
                Some(program) => shell.program = Some(program),
                None => {
                    shell.invalid_field = Some(String::from("invalid escaped program value"));
                }
            },
            ("shell", "dialect") => shell.dialect = Some(value.to_string()),
            ("shell", "arg") => {
                shell.saw_argument = true;
                match unescape_settings_field(value) {
                    Some(argument) => shell.arguments.push(argument),
                    None => shell.invalid_field = Some(String::from("invalid escaped arg value")),
                }
            }
            ("shell", "history") => shell.history = Some(value.to_string()),
            ("configuration", "overwrite_policy") => {
                if let Some(policy) = parse_overwrite_policy(value) {
                    settings.configuration.default_overwrite_policy = policy;
                }
            }
            ("configuration", "macos_option_symbols") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.configuration.macos_option_symbols = parsed;
                }
            }
            ("configuration", "change_directory_on_exit") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.configuration.change_directory_on_exit = parsed;
                }
            }
            ("configuration", "editor_command") => {
                settings.configuration.editor_command =
                    (!value.is_empty()).then(|| value.to_string());
            }
            ("configuration", "use_internal_editor") => {
                // Legacy rc setting. Internal editing is no longer implemented.
            }
            ("configuration", "keymap_override" | "keymap_override_encoded") => {
                if value.is_empty() {
                    settings.configuration.keymap_override = None;
                } else {
                    settings.configuration.keymap_override = Some(if key.ends_with("_encoded") {
                        rc_shell::decode_path_text(value).into()
                    } else {
                        PathBuf::from(value)
                    });
                }
            }
            ("configuration", "hotlist" | "hotlist_entry" | "hotlist_entry_encoded") => {
                if !saw_hotlist {
                    settings.configuration.hotlist.clear();
                    saw_hotlist = true;
                }
                let entry = if key == "hotlist_entry_encoded" {
                    parse_hotlist_entry(value).map(|mut entry| {
                        entry.path = rc_shell::decode_path_text(
                            entry.path.to_str().expect("decoded text field"),
                        )
                        .into();
                        entry
                    })
                } else if key == "hotlist_entry" {
                    parse_hotlist_entry(value)
                } else {
                    (!value.is_empty())
                        .then(|| HotlistEntry::from_legacy_path(PathBuf::from(value)))
                };
                if let Some(entry) = entry {
                    settings.configuration.hotlist.push(entry);
                }
            }
            ("configuration", "panelize_preset") | ("configuration", "panelize_preset_entry") => {
                if !saw_panelize_presets {
                    settings.configuration.panelize_presets.clear();
                    saw_panelize_presets = true;
                }
                let preset = if key == "panelize_preset_entry" {
                    parse_panelize_preset(value)
                } else {
                    (!value.is_empty())
                        .then(|| PanelizePreset::from_legacy_command(value.to_string()))
                };
                if let Some(preset) = preset {
                    settings.configuration.panelize_presets.push(preset);
                }
            }
            ("layout", "show_menu_bar") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.layout.show_menu_bar = parsed;
                }
            }
            ("layout", "show_button_bar") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.layout.show_button_bar = parsed;
                }
            }
            ("layout", "show_debug_status") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.layout.show_debug_status = parsed;
                }
            }
            ("layout", "show_panel_totals") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.layout.show_panel_totals = parsed;
                }
            }
            ("layout", "status_message_timeout_seconds") => {
                if let Ok(parsed) = value.parse::<u64>() {
                    settings.layout.status_message_timeout_seconds = parsed;
                }
            }
            ("layout", "jobs_dialog_width") => {
                if let Ok(parsed) = value.parse::<u16>() {
                    settings.layout.jobs_dialog_width = parsed;
                }
            }
            ("layout", "jobs_dialog_height") => {
                if let Ok(parsed) = value.parse::<u16>() {
                    settings.layout.jobs_dialog_height = parsed;
                }
            }
            ("layout", "help_dialog_width") => {
                if let Ok(parsed) = value.parse::<u16>() {
                    settings.layout.help_dialog_width = parsed;
                }
            }
            ("layout", "help_dialog_height") => {
                if let Ok(parsed) = value.parse::<u16>() {
                    settings.layout.help_dialog_height = parsed;
                }
            }
            ("panel_options", "show_hidden_files") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.panel_options.show_hidden_files = parsed;
                }
            }
            ("panel_options", "sort_field") => {
                if let Some(parsed) = parse_sort_field(value) {
                    for sort_mode in &mut settings.panel_options.sort_modes {
                        sort_mode.field = parsed;
                    }
                }
            }
            ("panel_options", "sort_reverse") => {
                if let Some(parsed) = parse_bool(value) {
                    for sort_mode in &mut settings.panel_options.sort_modes {
                        sort_mode.reverse = parsed;
                    }
                }
            }
            ("panel_options", "left_sort_field") => {
                if let Some(parsed) = parse_sort_field(value) {
                    settings.panel_options.sort_modes[0].field = parsed;
                }
            }
            ("panel_options", "left_sort_reverse") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.panel_options.sort_modes[0].reverse = parsed;
                }
            }
            ("panel_options", "right_sort_field") => {
                if let Some(parsed) = parse_sort_field(value) {
                    settings.panel_options.sort_modes[1].field = parsed;
                }
            }
            ("panel_options", "right_sort_reverse") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.panel_options.sort_modes[1].reverse = parsed;
                }
            }
            ("panel_options", "left_listing_format") => {
                if let Some(parsed) = parse_listing_format(value) {
                    settings.panel_options.listing_formats[0] = parsed;
                }
            }
            ("panel_options", "right_listing_format") => {
                if let Some(parsed) = parse_listing_format(value) {
                    settings.panel_options.listing_formats[1] = parsed;
                }
            }
            ("panel_options", key @ ("left_user_format" | "right_user_format")) => {
                if let Some(parsed) = unescape_settings_field(value)
                    && crate::UserListingFormat::parse(&parsed).is_ok()
                {
                    settings.panel_options.user_listing_formats
                        [usize::from(key == "right_user_format")] = parsed;
                }
            }
            ("panel_options", key @ ("left_filename_encoding" | "right_filename_encoding")) => {
                if let Some(encoding) = crate::FilenameEncoding::parse(value) {
                    settings.panel_options.filename_encodings
                        [usize::from(key == "right_filename_encoding")] = encoding;
                }
            }
            ("panel_options", "left_filter_pattern") => {
                if let Some(parsed) = unescape_settings_field(value) {
                    settings.panel_options.filters[0].pattern = parsed;
                }
            }
            ("panel_options", "left_filter_files_only") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.panel_options.filters[0].files_only = parsed;
                }
            }
            ("panel_options", "left_filter_mode") => {
                if let Some(parsed) = parse_filter_mode(value) {
                    settings.panel_options.filters[0].name_mode = parsed;
                }
            }
            ("panel_options", "left_filter_case_sensitive") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.panel_options.filters[0].case_sensitive = parsed;
                }
            }
            ("panel_options", "right_filter_pattern") => {
                if let Some(parsed) = unescape_settings_field(value) {
                    settings.panel_options.filters[1].pattern = parsed;
                }
            }
            ("panel_options", "right_filter_files_only") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.panel_options.filters[1].files_only = parsed;
                }
            }
            ("panel_options", "right_filter_mode") => {
                if let Some(parsed) = parse_filter_mode(value) {
                    settings.panel_options.filters[1].name_mode = parsed;
                }
            }
            ("panel_options", "right_filter_case_sensitive") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.panel_options.filters[1].case_sensitive = parsed;
                }
            }
            ("confirmation", "confirm_delete") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.confirmation.confirm_delete = parsed;
                }
            }
            ("confirmation", "confirm_overwrite") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.confirmation.confirm_overwrite = parsed;
                }
            }
            ("confirmation", "confirm_quit") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.confirmation.confirm_quit = parsed;
                }
            }
            ("confirmation", "confirm_hotlist_delete") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.confirmation.confirm_hotlist_delete = parsed;
                }
            }
            ("appearance", "skin") if !value.is_empty() => {
                settings.appearance.skin = value.to_string();
            }
            ("appearance", "skin_dir" | "skin_dir_encoded") => {
                if !saw_skin_dirs {
                    settings.appearance.skin_dirs.clear();
                    saw_skin_dirs = true;
                }
                settings
                    .appearance
                    .skin_dirs
                    .push(if key.ends_with("_encoded") {
                        rc_shell::decode_path_text(value).into()
                    } else {
                        PathBuf::from(value)
                    });
            }
            ("display_bits", "utf8_output") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.display_bits.utf8_output = parsed;
                }
            }
            ("display_bits", "eight_bit_input") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.display_bits.eight_bit_input = parsed;
                }
            }
            ("learn_keys", "last_learned_binding") => {
                if value.is_empty() {
                    settings.learn_keys.last_learned_binding = None;
                } else {
                    settings.learn_keys.last_learned_binding = Some(value.to_string());
                }
            }
            ("learn_keys", "binding") => {
                let mut fields = value.splitn(3, '\t');
                if let (Some(context), Some(action), Some(chord)) = (
                    fields.next().and_then(unescape_settings_field),
                    fields.next().and_then(unescape_settings_field),
                    fields.next().and_then(unescape_settings_field),
                ) {
                    let binding = crate::keymap::LearnedBinding {
                        context,
                        action,
                        chord,
                    };
                    if binding.parse().is_ok() && settings.learn_keys.bindings.len() < 128 {
                        settings.learn_keys.bindings.push(binding);
                    }
                }
            }
            ("virtual_fs", "vfs_enabled") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.virtual_fs.vfs_enabled = parsed;
                }
            }
            ("virtual_fs", "ftp_enabled") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.virtual_fs.ftp_enabled = parsed;
                }
            }
            ("virtual_fs", "shell_link_enabled") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.virtual_fs.shell_link_enabled = parsed;
                }
            }
            ("virtual_fs", "sftp_enabled") => {
                if let Some(parsed) = parse_bool(value) {
                    settings.virtual_fs.sftp_enabled = parsed;
                }
            }
            ("advanced", "page_step") => {
                if let Ok(parsed) = value.parse::<usize>() {
                    settings.advanced.page_step = parsed.max(1);
                }
            }
            ("advanced", "viewer_page_step") => {
                if let Ok(parsed) = value.parse::<usize>() {
                    settings.advanced.viewer_page_step = parsed.max(1);
                }
            }
            ("advanced", "max_find_results") => {
                if let Ok(parsed) = value.parse::<usize>() {
                    settings.advanced.max_find_results = parsed.max(1);
                }
            }
            ("advanced", "tree_max_depth") => {
                if let Ok(parsed) = value.parse::<usize>() {
                    settings.advanced.tree_max_depth = parsed.max(1);
                }
            }
            ("advanced", "tree_max_entries") => {
                if let Ok(parsed) = value.parse::<usize>() {
                    settings.advanced.tree_max_entries = parsed.max(1);
                }
            }
            _ => {}
        }
    }

    if saw_configuration_section && !saw_panelize_presets {
        settings.configuration.panelize_presets.clear();
    }
    if shell.present {
        settings.shell = parse_shell_section(shell).unwrap_or_else(|error| {
            tracing::warn!(error = %error, "ignored invalid persisted shell configuration");
            ShellSettings::default()
                .with_diagnostic(format!("ignored invalid [shell] configuration: {error}"))
        });
    }
    for (panel_index, filter) in settings.panel_options.filters.iter_mut().enumerate() {
        if let Err(error) = filter.validate() {
            tracing::warn!(
                panel_index,
                error = %error,
                "ignored invalid persisted panel filter"
            );
            filter.pattern.clear();
        }
    }
}

fn render_rc_settings_ini(settings: &Settings) -> String {
    let mut lines = vec![String::from("[configuration]")];
    lines.push(format!(
        "overwrite_policy={}",
        overwrite_policy_label(settings.configuration.default_overwrite_policy)
    ));
    lines.push(format!(
        "macos_option_symbols={}",
        settings.configuration.macos_option_symbols
    ));
    lines.push(format!(
        "change_directory_on_exit={}",
        settings.configuration.change_directory_on_exit
    ));
    lines.push(format!(
        "editor_command={}",
        settings
            .configuration
            .editor_command
            .as_deref()
            .unwrap_or_default()
    ));
    if let Some(path) = settings.configuration.keymap_override.as_ref() {
        lines.push(render_path_setting("keymap_override", path));
    } else {
        lines.push(String::from("keymap_override="));
    }
    for entry in &settings.configuration.hotlist {
        if let Some(encoded) = encoded_path_setting(&entry.path) {
            lines.push(format!(
                "hotlist_entry_encoded={}\t{}",
                escape_settings_field(&entry.label),
                escape_settings_field(&encoded)
            ));
        } else {
            lines.push(format!("hotlist_entry={}", render_hotlist_entry(entry)));
        }
    }
    for preset in &settings.configuration.panelize_presets {
        lines.push(format!(
            "panelize_preset_entry={}",
            render_panelize_preset(preset)
        ));
    }

    lines.push(String::new());
    lines.push(String::from("[shell]"));
    match &settings.shell.mode {
        ShellMode::Auto => lines.push(String::from("mode=auto")),
        ShellMode::Custom(custom) => {
            lines.push(String::from("mode=custom"));
            lines.push(format!(
                "program={}",
                escape_settings_field(&custom.program)
            ));
            lines.push(format!("dialect={}", custom.dialect.label()));
            for argument in &custom.arguments {
                lines.push(format!("arg={}", escape_settings_field(argument)));
            }
        }
    }
    lines.push(format!("history={}", settings.shell.history.label()));

    lines.push(String::new());
    lines.push(String::from("[layout]"));
    lines.push(format!("show_menu_bar={}", settings.layout.show_menu_bar));
    lines.push(format!(
        "show_button_bar={}",
        settings.layout.show_button_bar
    ));
    lines.push(format!(
        "show_debug_status={}",
        settings.layout.show_debug_status
    ));
    lines.push(format!(
        "show_panel_totals={}",
        settings.layout.show_panel_totals
    ));
    lines.push(format!(
        "status_message_timeout_seconds={}",
        settings.layout.status_message_timeout_seconds
    ));
    lines.push(format!(
        "jobs_dialog_width={}",
        settings.layout.jobs_dialog_width
    ));
    lines.push(format!(
        "jobs_dialog_height={}",
        settings.layout.jobs_dialog_height
    ));
    lines.push(format!(
        "help_dialog_width={}",
        settings.layout.help_dialog_width
    ));
    lines.push(format!(
        "help_dialog_height={}",
        settings.layout.help_dialog_height
    ));

    lines.push(String::new());
    lines.push(String::from("[panel_options]"));
    lines.push(format!(
        "show_hidden_files={}",
        settings.panel_options.show_hidden_files
    ));
    lines.push(format!(
        "left_sort_field={}",
        sort_field_label(settings.panel_options.sort_modes[0].field)
    ));
    lines.push(format!(
        "left_sort_reverse={}",
        settings.panel_options.sort_modes[0].reverse
    ));
    lines.push(format!(
        "right_sort_field={}",
        sort_field_label(settings.panel_options.sort_modes[1].field)
    ));
    lines.push(format!(
        "right_sort_reverse={}",
        settings.panel_options.sort_modes[1].reverse
    ));
    lines.push(format!(
        "left_listing_format={}",
        settings.panel_options.listing_formats[0].title_label()
    ));
    lines.push(format!(
        "right_listing_format={}",
        settings.panel_options.listing_formats[1].title_label()
    ));
    for (prefix, format) in ["left", "right"]
        .into_iter()
        .zip(&settings.panel_options.user_listing_formats)
    {
        lines.push(format!(
            "{prefix}_user_format={}",
            escape_settings_field(format)
        ));
    }
    for (prefix, filter) in ["left", "right"]
        .into_iter()
        .zip(&settings.panel_options.filters)
    {
        lines.push(format!(
            "{prefix}_filename_encoding={}",
            settings.panel_options.filename_encodings[usize::from(prefix == "right")].label()
        ));
        lines.push(format!(
            "{prefix}_filter_pattern={}",
            escape_settings_field(&filter.pattern)
        ));
        lines.push(format!("{prefix}_filter_files_only={}", filter.files_only));
        lines.push(format!("{prefix}_filter_mode={}", filter.name_mode.label()));
        lines.push(format!(
            "{prefix}_filter_case_sensitive={}",
            filter.case_sensitive
        ));
    }

    lines.push(String::new());
    lines.push(String::from("[confirmation]"));
    lines.push(format!(
        "confirm_delete={}",
        settings.confirmation.confirm_delete
    ));
    lines.push(format!(
        "confirm_overwrite={}",
        settings.confirmation.confirm_overwrite
    ));
    lines.push(format!(
        "confirm_quit={}",
        settings.confirmation.confirm_quit
    ));
    lines.push(format!(
        "confirm_hotlist_delete={}",
        settings.confirmation.confirm_hotlist_delete
    ));

    lines.push(String::new());
    lines.push(String::from("[appearance]"));
    lines.push(format!("skin={}", settings.appearance.skin));
    for skin_dir in &settings.appearance.skin_dirs {
        lines.push(render_path_setting("skin_dir", skin_dir));
    }

    lines.push(String::new());
    lines.push(String::from("[display_bits]"));
    lines.push(format!("utf8_output={}", settings.display_bits.utf8_output));
    lines.push(format!(
        "eight_bit_input={}",
        settings.display_bits.eight_bit_input
    ));

    lines.push(String::new());
    lines.push(String::from("[learn_keys]"));
    for binding in &settings.learn_keys.bindings {
        lines.push(format!(
            "binding={}\t{}\t{}",
            escape_settings_field(&binding.context),
            escape_settings_field(&binding.action),
            escape_settings_field(&binding.chord)
        ));
    }
    if let Some(binding) = settings.learn_keys.last_learned_binding.as_ref() {
        lines.push(format!("last_learned_binding={binding}"));
    } else {
        lines.push(String::from("last_learned_binding="));
    }

    lines.push(String::new());
    lines.push(String::from("[virtual_fs]"));
    lines.push(format!("vfs_enabled={}", settings.virtual_fs.vfs_enabled));
    lines.push(format!("ftp_enabled={}", settings.virtual_fs.ftp_enabled));
    lines.push(format!(
        "shell_link_enabled={}",
        settings.virtual_fs.shell_link_enabled
    ));
    lines.push(format!("sftp_enabled={}", settings.virtual_fs.sftp_enabled));

    lines.push(String::new());
    lines.push(String::from("[advanced]"));
    lines.push(format!("page_step={}", settings.advanced.page_step));
    lines.push(format!(
        "viewer_page_step={}",
        settings.advanced.viewer_page_step
    ));
    lines.push(format!(
        "max_find_results={}",
        settings.advanced.max_find_results
    ));
    lines.push(format!(
        "tree_max_depth={}",
        settings.advanced.tree_max_depth
    ));
    lines.push(format!(
        "tree_max_entries={}",
        settings.advanced.tree_max_entries
    ));

    let mut rendered = lines.join("\n");
    rendered.push('\n');
    rendered
}

#[derive(Default)]
struct RawShellSection {
    present: bool,
    mode: Option<String>,
    program: Option<String>,
    dialect: Option<String>,
    arguments: Vec<String>,
    saw_argument: bool,
    history: Option<String>,
    invalid_field: Option<String>,
}

fn parse_shell_section(raw: RawShellSection) -> Result<ShellSettings, String> {
    if let Some(error) = raw.invalid_field {
        return Err(error);
    }
    let history = match raw.history.as_deref() {
        Some(value) => ShellHistoryMode::parse(value)
            .ok_or_else(|| format!("unsupported history mode '{value}'"))?,
        None => ShellHistoryMode::Session,
    };
    match raw
        .mode
        .as_deref()
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "auto" => {
            if raw.program.as_ref().is_some_and(|value| !value.is_empty())
                || raw.dialect.as_ref().is_some_and(|value| !value.is_empty())
                || raw.saw_argument
            {
                return Err(String::from(
                    "mode=auto cannot include program, dialect, or arg values",
                ));
            }
            Ok(ShellSettings::auto(history))
        }
        "custom" => {
            let program = raw
                .program
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| String::from("mode=custom requires program"))?;
            let dialect_value = raw
                .dialect
                .ok_or_else(|| String::from("mode=custom requires dialect"))?;
            let dialect = ShellDialect::parse(&dialect_value)
                .ok_or_else(|| format!("unsupported shell dialect '{dialect_value}'"))?;
            let arguments = raw.saw_argument.then_some(raw.arguments);
            ShellSettings::custom(program, dialect, arguments, history)
        }
        other => Err(format!("unsupported shell mode '{other}'")),
    }
}

fn parse_overwrite_policy(value: &str) -> Option<OverwritePolicy> {
    match value.trim().to_ascii_lowercase().as_str() {
        "overwrite" => Some(OverwritePolicy::Overwrite),
        "skip" => Some(OverwritePolicy::Skip),
        "rename" => Some(OverwritePolicy::Rename),
        _ => None,
    }
}

fn overwrite_policy_label(policy: OverwritePolicy) -> &'static str {
    match policy {
        OverwritePolicy::Overwrite => "overwrite",
        OverwritePolicy::Skip => "skip",
        OverwritePolicy::Rename => "rename",
    }
}

fn parse_sort_field(value: &str) -> Option<SortField> {
    match value.trim().to_ascii_lowercase().as_str() {
        "name" => Some(SortField::Name),
        "version" | "natural" => Some(SortField::Version),
        "extension" | "ext" => Some(SortField::Extension),
        "modified" | "mtime" => Some(SortField::Modified),
        "accessed" | "atime" => Some(SortField::Accessed),
        "changed" | "ctime" => Some(SortField::Changed),
        "size" => Some(SortField::Size),
        "inode" => Some(SortField::Inode),
        "unsorted" | "none" => Some(SortField::Unsorted),
        _ => None,
    }
}

fn sort_field_label(field: SortField) -> &'static str {
    field.label()
}

fn parse_listing_format(value: &str) -> Option<PanelListingFormat> {
    match value.trim().to_ascii_lowercase().as_str() {
        "full" => Some(PanelListingFormat::Full),
        "brief" => Some(PanelListingFormat::Brief),
        "long" => Some(PanelListingFormat::Long),
        "user" => Some(PanelListingFormat::User),
        _ => None,
    }
}

fn parse_filter_mode(value: &str) -> Option<FindNameMode> {
    match value.trim().to_ascii_lowercase().as_str() {
        "glob" | "shell" | "shell-pattern" => Some(FindNameMode::Glob),
        "regex" | "regexp" => Some(FindNameMode::Regex),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn read_skin_from_mc_ini_uses_midnight_commander_section() {
        let source = "\
[Midnight-Commander]
skin=darkfar
";
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time should be monotonic")
            .as_nanos();
        let path = env::temp_dir().join(format!("rc-read-mc-ini-{stamp}.ini"));
        fs::write(&path, source).expect("test ini should be written");

        let skin = read_skin_from_mc_ini(&path).expect("skin should parse from ini");
        assert_eq!(skin, Some(String::from("darkfar")));

        fs::remove_file(&path).expect("test ini should be removed");
    }

    #[test]
    fn settings_paths_use_absolute_xdg_or_fall_back_to_home() {
        let root = std::env::current_dir().unwrap();
        let xdg = root.join("config");
        let home = root.join("home");
        let paths = settings_paths_from_env(Some(xdg.clone()), None);
        assert_eq!(paths.rc_ini_path, Some(xdg.join("rc/settings.ini")));
        assert_eq!(paths.mc_ini_path, Some(xdg.join("mc/ini")));
        for invalid in [None, Some(PathBuf::new()), Some(PathBuf::from("relative"))] {
            let paths = settings_paths_from_env(invalid, Some(home.clone()));
            assert_eq!(
                paths.rc_ini_path,
                Some(home.join(".config/rc/settings.ini"))
            );
            assert_eq!(paths.mc_ini_path, Some(home.join(".config/mc/ini")));
        }
    }

    #[test]
    fn rc_settings_round_trip_preserves_hotlist_and_presets() {
        let mut settings = Settings::default();
        settings.configuration.hotlist = vec![
            HotlistEntry::new("Temporary files", PathBuf::from("/tmp")),
            HotlistEntry::new("Variable data", PathBuf::from("/var")),
        ];
        settings.configuration.panelize_presets = vec![
            PanelizePreset::new("All project files", "find . -type f"),
            PanelizePreset::new("Git files", "git ls-files"),
        ];
        settings.configuration.default_overwrite_policy = OverwritePolicy::Rename;
        settings.panel_options.sort_modes = [
            crate::SortMode {
                field: SortField::Modified,
                reverse: true,
            },
            crate::SortMode {
                field: SortField::Inode,
                reverse: false,
            },
        ];
        settings.panel_options.listing_formats =
            [PanelListingFormat::Brief, PanelListingFormat::Long];
        settings.panel_options.filters = [
            crate::PanelFilter {
                pattern: String::from("*.rs"),
                files_only: true,
                name_mode: FindNameMode::Glob,
                case_sensitive: false,
            },
            crate::PanelFilter {
                pattern: String::from(r"^release notes\\d+$"),
                files_only: false,
                name_mode: FindNameMode::Regex,
                case_sensitive: true,
            },
        ];
        settings.layout.status_message_timeout_seconds = 42;
        settings.confirmation.confirm_hotlist_delete = false;

        let source = render_rc_settings_ini(&settings);
        let mut parsed = Settings::default();
        apply_rc_settings_ini(&mut parsed, &source);

        assert_eq!(parsed.configuration.hotlist, settings.configuration.hotlist);
        assert_eq!(
            parsed.configuration.panelize_presets,
            settings.configuration.panelize_presets
        );
        assert_eq!(
            parsed.configuration.default_overwrite_policy,
            OverwritePolicy::Rename
        );
        assert_eq!(
            parsed.panel_options.sort_modes,
            settings.panel_options.sort_modes
        );
        assert_eq!(
            parsed.panel_options.listing_formats,
            [PanelListingFormat::Brief, PanelListingFormat::Long]
        );
        assert_eq!(parsed.panel_options.filters, settings.panel_options.filters);
        assert_eq!(parsed.layout.status_message_timeout_seconds, 42);
        assert!(!parsed.confirmation.confirm_hotlist_delete);
    }

    #[test]
    fn user_listing_formats_round_trip_and_invalid_input_keeps_default() {
        let mut settings = Settings::default();
        settings.panel_options.listing_formats[0] = PanelListingFormat::User;
        settings.panel_options.filename_encodings = [
            crate::FilenameEncoding::ShiftJis,
            crate::FilenameEncoding::Windows1252,
        ];
        settings.panel_options.user_listing_formats =
            ["perm size:9 name".into(), "inode, name:40".into()];
        let mut parsed = Settings::default();
        apply_rc_settings_ini(&mut parsed, &render_rc_settings_ini(&settings));
        assert_eq!(parsed.panel_options, settings.panel_options);
        apply_rc_settings_ini(
            &mut parsed,
            "[panel_options]\nleft_user_format=unknown\nright_user_format=name:0\n",
        );
        assert_eq!(parsed.panel_options, settings.panel_options);
    }

    #[cfg(unix)]
    #[test]
    fn native_paths_round_trip_without_reinterpreting_legacy_fields() {
        use std::os::unix::ffi::OsStringExt;
        let mut settings = Settings::default();
        let path = PathBuf::from(std::ffi::OsString::from_vec(b" /raw\xff\\x41\n ".to_vec()));
        settings.configuration.keymap_override = Some(path.clone());
        let whitespace = PathBuf::from("/unicode\u{a0}");
        settings.appearance.skin_dirs = vec![path.clone(), whitespace.clone()];
        settings.configuration.hotlist = vec![HotlistEntry::new("Native", path.clone())];
        let rendered = render_rc_settings_ini(&settings);
        assert!(rendered.contains("hotlist_entry_encoded="));
        let mut parsed = Settings::default();
        apply_rc_settings_ini(&mut parsed, &rendered);
        assert_eq!(parsed.configuration.keymap_override, Some(path.clone()));
        assert_eq!(parsed.appearance.skin_dirs, vec![path.clone(), whitespace]);
        assert_eq!(parsed.configuration.hotlist[0].path, path);
        apply_rc_settings_ini(
            &mut parsed,
            "[configuration]\nkeymap_override=/literal\\xFF\n",
        );
        assert_eq!(
            parsed.configuration.keymap_override,
            Some(PathBuf::from(r"/literal\xFF"))
        );
    }

    #[test]
    fn legacy_global_sort_settings_apply_to_both_panels() {
        let mut settings = Settings::default();
        apply_rc_settings_ini(
            &mut settings,
            "[panel_options]\nsort_field=size\nsort_reverse=true\n",
        );

        let expected = crate::SortMode {
            field: SortField::Size,
            reverse: true,
        };
        assert_eq!(settings.panel_options.sort_modes, [expected; 2]);
    }

    #[test]
    fn invalid_persisted_filter_is_safely_disabled() {
        let mut settings = Settings::default();
        apply_rc_settings_ini(
            &mut settings,
            "[panel_options]\nleft_filter_pattern=[\nleft_filter_files_only=false\n",
        );

        assert!(!settings.panel_options.filters[0].is_active());
        assert!(!settings.panel_options.filters[0].files_only);
    }

    #[test]
    fn legacy_path_only_hotlist_entries_migrate_to_labels() {
        let mut settings = Settings::default();
        apply_rc_settings_ini(&mut settings, "[configuration]\nhotlist=/tmp\nhotlist=/\n");

        assert_eq!(
            settings.configuration.hotlist,
            [
                HotlistEntry::new("/tmp", PathBuf::from("/tmp")),
                HotlistEntry::new("/", PathBuf::from("/")),
            ]
        );
        assert!(
            settings.confirmation.confirm_hotlist_delete,
            "legacy settings should retain the safe confirmation default"
        );
    }

    #[test]
    fn hotlist_delete_confirmation_setting_round_trips() {
        let mut settings = Settings::default();
        settings.confirmation.confirm_hotlist_delete = false;

        let source = render_rc_settings_ini(&settings);
        assert!(source.contains("confirm_hotlist_delete=false"));
        let mut parsed = Settings::default();
        apply_rc_settings_ini(&mut parsed, &source);

        assert!(!parsed.confirmation.confirm_hotlist_delete);
    }

    #[test]
    fn hotlist_entry_encoding_round_trips_spaces_tabs_and_backslashes() {
        let entry = HotlistEntry::new(
            "Work tree\tprimary",
            PathBuf::from(r"C:\Users\Example Project"),
        );
        let rendered = render_hotlist_entry(&entry);
        assert_eq!(parse_hotlist_entry(&rendered), Some(entry));
    }

    #[test]
    fn legacy_command_only_panelize_presets_migrate_to_labels() {
        let mut settings = Settings::default();
        apply_rc_settings_ini(
            &mut settings,
            "[configuration]\npanelize_preset=find . -type f\npanelize_preset=git ls-files\n",
        );

        assert_eq!(
            settings.configuration.panelize_presets,
            [
                PanelizePreset::new("All files", "find . -type f"),
                PanelizePreset::new("git ls-files", "git ls-files"),
            ]
        );
    }

    #[test]
    fn named_panelize_preset_encoding_round_trips_special_characters() {
        let preset = PanelizePreset::new("Work tree\ttracked", "printf 'a b\\\\c\\n'");
        let rendered = render_panelize_preset(&preset);

        assert_eq!(parse_panelize_preset(&rendered), Some(preset));
    }

    #[test]
    fn malformed_named_panelize_presets_are_skipped_safely() {
        let mut settings = Settings::default();
        apply_rc_settings_ini(
            &mut settings,
            "[configuration]\n\
             panelize_preset_entry=missing-separator\n\
             panelize_preset_entry=Empty\\scommand\t\n\
             panelize_preset_entry=Git\\sfiles\tgit\\sls-files\n",
        );

        assert_eq!(
            settings.configuration.panelize_presets,
            [PanelizePreset::new("Git files", "git ls-files")]
        );
    }

    #[test]
    fn rc_settings_round_trip_preserves_empty_panelize_presets() {
        let mut settings = Settings::default();
        settings.configuration.panelize_presets.clear();

        let source = render_rc_settings_ini(&settings);
        let mut parsed = Settings::default();
        apply_rc_settings_ini(&mut parsed, &source);

        assert!(
            parsed.configuration.panelize_presets.is_empty(),
            "empty panelize presets should remain empty after reload"
        );
    }

    #[test]
    fn load_settings_uses_rc_skin_until_mc_skin_is_explicitly_imported() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time should be monotonic")
            .as_nanos();
        let root = env::temp_dir().join(format!("rc-load-settings-precedence-{stamp}"));
        fs::create_dir_all(&root).expect("test directory should be created");

        let mc_ini_path = root.join("mc.ini");
        let rc_ini_path = root.join("settings.ini");
        fs::write(
            &mc_ini_path,
            "\
[Midnight-Commander]
skin=mc-skin
",
        )
        .expect("mc ini should be written");

        let mut settings = Settings::default();
        settings.appearance.skin = String::from("rc-skin");
        fs::write(&rc_ini_path, render_rc_settings_ini(&settings))
            .expect("rc ini should be written");

        let paths = SettingsPaths {
            mc_ini_path: Some(mc_ini_path.clone()),
            rc_ini_path: Some(rc_ini_path),
        };
        assert_eq!(load_settings(&paths).unwrap().appearance.skin, "rc-skin");
        assert_eq!(import_mc_skin(&paths).unwrap(), "mc-skin");
        assert_eq!(load_settings(&paths).unwrap().appearance.skin, "mc-skin");
        fs::write(&mc_ini_path, "[Midnight-Commander]\nskin=new-mc-skin\n").unwrap();
        assert_eq!(load_settings(&paths).unwrap().appearance.skin, "mc-skin");

        fs::remove_dir_all(&root).expect("test directory should be removed");
    }

    #[test]
    fn save_settings_writes_rc_settings_when_mc_ini_is_unusable() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time should be monotonic")
            .as_nanos();
        let root = env::temp_dir().join(format!("rc-save-settings-{stamp}"));
        fs::create_dir_all(&root).expect("test directory should be created");

        let mc_ini_path = root.join("mc.ini");
        fs::create_dir(&mc_ini_path).unwrap();
        let rc_ini_path = root.join("settings.ini");
        let mut settings = Settings::default();
        settings.appearance.skin = String::from("xoria256");
        settings.configuration.hotlist = vec![
            HotlistEntry::new("Temporary files", PathBuf::from("/tmp")),
            HotlistEntry::new("Variable data", PathBuf::from("/var")),
        ];
        settings.configuration.default_overwrite_policy = OverwritePolicy::Rename;

        save_settings(
            &SettingsPaths {
                mc_ini_path: Some(mc_ini_path.clone()),
                rc_ini_path: Some(rc_ini_path.clone()),
            },
            &settings,
        )
        .expect("settings should save");

        let rc_ini = fs::read_to_string(&rc_ini_path).expect("rc ini should exist");
        assert!(mc_ini_path.is_dir());
        assert!(rc_ini.contains("skin=xoria256"));
        assert!(rc_ini.contains("[configuration]"));
        assert!(rc_ini.contains("overwrite_policy=rename"));
        assert!(rc_ini.contains("hotlist_entry=Temporary\\sfiles\t/tmp"));
        assert!(rc_ini.contains("panelize_preset_entry=All\\sfiles\tfind\\s.\\s-type\\sf"));

        fs::remove_dir_all(&root).expect("test directory should be removed");
    }

    #[test]
    fn save_settings_can_replace_existing_files() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time should be monotonic")
            .as_nanos();
        let root = env::temp_dir().join(format!("rc-save-settings-replace-{stamp}"));
        fs::create_dir_all(&root).expect("test directory should be created");

        let mc_ini_path = root.join("mc.ini");
        let rc_ini_path = root.join("settings.ini");
        let paths = SettingsPaths {
            mc_ini_path: Some(mc_ini_path.clone()),
            rc_ini_path: Some(rc_ini_path.clone()),
        };

        let mut settings = Settings::default();
        settings.appearance.skin = String::from("first-skin");
        settings.configuration.default_overwrite_policy = OverwritePolicy::Rename;
        save_settings(&paths, &settings).expect("first save should succeed");

        settings.appearance.skin = String::from("second-skin");
        settings.configuration.default_overwrite_policy = OverwritePolicy::Skip;
        save_settings(&paths, &settings).expect("second save should succeed");

        let rc_ini = fs::read_to_string(&rc_ini_path).expect("rc ini should exist");
        assert!(!mc_ini_path.exists());
        assert!(rc_ini.contains("skin=second-skin"));
        assert!(rc_ini.contains("overwrite_policy=skip"));

        fs::remove_dir_all(&root).expect("test directory should be removed");
    }

    #[cfg(unix)]
    #[test]
    fn saving_and_importing_preserve_configuration_symlinks() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let paths = SettingsPaths {
            mc_ini_path: Some(root.path().join("mc.ini")),
            rc_ini_path: Some(root.path().join("settings.ini")),
        };
        let mc_ini = paths.mc_ini_path.as_ref().unwrap();
        let rc_ini = paths.rc_ini_path.as_ref().unwrap();
        let mc_target = root.path().join("mc-dotfile");
        let rc_target = root.path().join("rc-dotfile");
        let mc_content = "[Midnight-Commander]\nskin=xoria256\n";
        fs::write(&mc_target, mc_content).unwrap();
        fs::write(&rc_target, "[appearance]\nskin=default\n").unwrap();
        symlink("mc-dotfile", mc_ini).unwrap();
        symlink("rc-dotfile", rc_ini).unwrap();

        let mut settings = Settings::default();
        settings.appearance.skin = String::from("rc-skin");
        settings.configuration.default_overwrite_policy = OverwritePolicy::Rename;
        save_settings(&paths, &settings).unwrap();
        assert!(
            fs::read_to_string(&rc_target)
                .unwrap()
                .contains("skin=rc-skin")
        );
        assert_eq!(import_mc_skin(&paths).unwrap(), "xoria256");
        let settings = load_settings(&paths).unwrap();
        assert_eq!(settings.appearance.skin, "xoria256");
        assert_eq!(
            settings.configuration.default_overwrite_policy,
            OverwritePolicy::Rename
        );
        assert_eq!(fs::read_to_string(mc_target).unwrap(), mc_content);
        assert_eq!(fs::read_link(mc_ini).unwrap(), Path::new("mc-dotfile"));
        assert_eq!(fs::read_link(rc_ini).unwrap(), Path::new("rc-dotfile"));

        fs::remove_file(&rc_target).unwrap();
        assert_eq!(
            save_settings(&paths, &settings).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(fs::read_link(rc_ini).unwrap(), Path::new("rc-dotfile"));
        assert!(!rc_target.exists());
    }

    #[test]
    fn save_settings_cleans_up_atomic_temp_files() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time should be monotonic")
            .as_nanos();
        let root = env::temp_dir().join(format!("rc-save-settings-temp-cleanup-{stamp}"));
        fs::create_dir_all(&root).expect("test directory should be created");

        let mc_ini_path = root.join("mc.ini");
        let rc_ini_path = root.join("settings.ini");
        let paths = SettingsPaths {
            mc_ini_path: Some(mc_ini_path.clone()),
            rc_ini_path: Some(rc_ini_path.clone()),
        };
        let mut settings = Settings::default();
        settings.appearance.skin = String::from("temp-cleanup");
        save_settings(&paths, &settings).expect("settings should save");

        let leftovers = fs::read_dir(&root)
            .expect("settings directory should be readable")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("mc.ini.tmp-") || name.starts_with("settings.ini.tmp-"))
            .collect::<Vec<_>>();
        assert!(
            leftovers.is_empty(),
            "atomic settings writes should not leave temp files behind: {leftovers:?}"
        );

        fs::remove_dir_all(&root).expect("test directory should be removed");
    }

    #[cfg(unix)]
    #[test]
    fn atomic_temp_creation_is_exclusive_randomized_and_private() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::os::unix::fs::symlink;

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time should be monotonic")
            .as_nanos();
        let root = env::temp_dir().join(format!("rc-settings-temp-symlink-{stamp}"));
        fs::create_dir_all(&root).expect("test directory should be created");
        let target = root.join("target");
        let tmp = root.join("settings.ini.tmp-attacker");
        fs::write(&target, b"preserve me").expect("target should be writable");
        symlink(&target, &tmp).expect("temp symlink should be creatable");

        let error = open_new_atomic_temp(&tmp).expect_err("create_new must reject the symlink");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read(&target).expect("target should remain readable"),
            b"preserve me"
        );

        let settings_path = root.join("settings.ini");
        let (first_path, first_file) =
            create_atomic_temp_file(&settings_path, "settings.ini").expect("create first temp");
        let (second_path, second_file) =
            create_atomic_temp_file(&settings_path, "settings.ini").expect("create second temp");
        assert_ne!(first_path, second_path);
        assert_eq!(
            first_file
                .metadata()
                .expect("read temp metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        drop((first_file, second_file));
        fs::remove_dir_all(root).expect("test directory should be removed");
    }

    #[test]
    fn settings_field_codec_round_trips_unicode_whitespace_and_controls() {
        let value = " \u{2003}line\nnext\r\t\u{0085}\\tail ";
        let escaped = escape_settings_field(value);
        assert!(!escaped.chars().any(char::is_whitespace));
        assert_eq!(unescape_settings_field(&escaped).as_deref(), Some(value));
        assert_eq!(unescape_settings_field("\\u{}"), None);
        assert_eq!(unescape_settings_field("\\u{110000}"), None);
    }

    #[test]
    fn shell_settings_round_trip_structured_arguments() {
        let settings = Settings {
            shell: ShellSettings::custom(
                " \u{2003}/opt/Example Shell/bin/sh\nvariant\\name\u{0085} ",
                ShellDialect::Posix,
                Some(vec![
                    String::from("--leading= value "),
                    String::from("\\path"),
                    String::from("{command}"),
                ]),
                ShellHistoryMode::Off,
            )
            .expect("custom shell should be valid"),
            ..Settings::default()
        };

        let rendered = render_rc_settings_ini(&settings);
        assert!(rendered.contains("program=\\s\\u{2003}/opt/Example\\sShell/bin/sh"));
        assert!(rendered.contains("variant\\\\name\\u{85}\\s"));
        let mut parsed = Settings::default();
        apply_rc_settings_ini(&mut parsed, &rendered);
        assert_eq!(parsed.shell.mode, settings.shell.mode);
        assert_eq!(parsed.shell.history, ShellHistoryMode::Off);
    }

    #[test]
    fn invalid_shell_section_is_rejected_as_one_unit() {
        let mut settings = Settings::default();
        apply_rc_settings_ini(
            &mut settings,
            "[shell]\nmode=custom\nprogram=fish\ndialect=fish\narg=prefix-{command}\nhistory=off\n",
        );
        assert_eq!(settings.shell.mode, ShellMode::Auto);
        assert_eq!(settings.shell.history, ShellHistoryMode::Session);
        assert!(
            settings
                .shell
                .diagnostic
                .as_deref()
                .is_some_and(|diagnostic| diagnostic.contains("ignored invalid [shell]"))
        );
    }

    #[test]
    fn auto_shell_rejects_execution_fields_without_partially_applying_them() {
        let mut settings = Settings::default();
        apply_rc_settings_ini(
            &mut settings,
            "[shell]\nmode=auto\nprogram=fish\ndialect=fish\nhistory=off\n",
        );
        assert_eq!(settings.shell.mode, ShellMode::Auto);
        assert_eq!(settings.shell.history, ShellHistoryMode::Session);
    }
}
