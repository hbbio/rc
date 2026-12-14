use super::*;
use std::ffi::OsString;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug)]
pub(crate) struct RenMov {
    sources: Vec<PathBuf>,
    base: PathBuf,
    origin: OperationOrigin,
    original: String,
    common_parent: Option<PathBuf>,
    suggested: bool,
    saved_destination: String,
    name_selection: Range<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct MoveBatch {
    directory: PathBuf,
    sources: Vec<PathBuf>,
    names: Option<Vec<OsString>>,
}

/// The current F6 action and example destination, or the reason it cannot run.
pub struct RenMovPreview {
    pub action: Option<&'static str>,
    pub detail: String,
    pub example: Option<String>,
    /// Byte offsets in the editable name. An empty range is the caret.
    pub name_selection: Range<usize>,
}

struct Target {
    // None keeps each source in its own directory, including panelized results.
    directory: Option<PathBuf>,
    rename: bool,
}

impl AppState {
    pub(crate) fn start_renmov(&mut self, in_place: bool) {
        let sources = self.selected_operation_paths();
        let Some(source) = sources.first() else {
            self.set_status("Select an entry to rename or move");
            return;
        };
        if sources.iter().any(|path| path.file_name().is_none()) {
            self.set_status("Select files or directories with a name");
            return;
        }
        let batch = sources.len() > 1;
        let original = if batch {
            most_common_file_extension_pattern(&sources)
        } else {
            encode_path_text(source.file_name().unwrap_or_default())
        };
        let is_directory = !batch
            && self
                .active_panel()
                .entries
                .iter()
                .any(|entry| entry.path == *source && entry.is_dir());
        let selection_end = if batch || is_directory {
            original.len()
        } else {
            Path::new(&original)
                .file_stem()
                .map_or(original.len(), |stem| stem.len())
        };
        let name_selection = if batch {
            selection_end..selection_end
        } else {
            0..selection_end
        };
        let common_parent = source
            .parent()
            .filter(|parent| sources.iter().all(|path| path.parent() == Some(*parent)))
            .map(Path::to_owned);
        let destination = &self.passive_panel().cwd;
        let keep = in_place
            || destination == &self.active_panel().cwd
            || common_parent.as_ref() == Some(destination);
        let mut dialog = DialogState::pair_input_with_default(
            "Rename / Move",
            "Destination directory:",
            encode_path_text(destination.as_os_str()),
            if batch {
                "New name pattern:"
            } else {
                "New name:"
            },
            &original,
            &original,
        );
        if keep && let DialogKind::PairInput(input) = &mut dialog.kind {
            input.first_value.clear();
            input.focus = PairInputField::Second;
        }
        let editor = RenMov {
            sources,
            base: self.active_panel().cwd.clone(),
            origin: OperationOrigin::Panel(self.active_panel),
            original,
            common_parent,
            suggested: !keep,
            saved_destination: String::new(),
            name_selection,
        };
        self.push_dialog(dialog, PendingDialogAction::RenMov(Box::new(editor)));
        self.set_status("F6 toggles the destination. Use the arrow keys to edit the name.");
    }

    /// Handle local editing keys that have no binding in the input keymap.
    pub fn handle_renmov_key(&mut self, chord: KeyChord) -> bool {
        if chord.modifiers != KeyModifiers::default() {
            return false;
        }
        let Some(Route::Dialog(dialog)) = self.routes.last_mut() else {
            return false;
        };
        let Some((editor, input)) = dialog.renmov_mut() else {
            return false;
        };
        if chord.code == KeyCode::F(6) {
            editor.suggested = false;
            if input.first_value.is_empty() {
                input.first_value = if editor.saved_destination.is_empty() {
                    input.first_default_value.clone().unwrap_or_default()
                } else {
                    std::mem::take(&mut editor.saved_destination)
                };
            } else {
                editor.saved_destination = std::mem::take(&mut input.first_value);
            }
            return true;
        }
        if input.focus != PairInputField::Second {
            return false;
        }
        let selection = &mut editor.name_selection;
        let value = &input.second_value;
        let next = match chord.code {
            KeyCode::Home => 0,
            KeyCode::End => value.len(),
            KeyCode::Left if selection.start != selection.end => selection.start,
            KeyCode::Right if selection.start != selection.end => selection.end,
            KeyCode::Left => previous(value, selection.start),
            KeyCode::Right => following(value, selection.end),
            KeyCode::Delete => {
                if selection.start == selection.end {
                    selection.end = following(value, selection.end);
                }
                editor.replace_selection(input, "");
                return true;
            }
            _ => return false,
        };
        *selection = next..next;
        true
    }
}

fn previous(value: &str, cursor: usize) -> usize {
    value[..cursor]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(i, _)| i)
}

fn following(value: &str, cursor: usize) -> usize {
    cursor + value[cursor..].graphemes(true).next().map_or(0, str::len)
}

impl DialogRoute {
    fn renmov_mut(&mut self) -> Option<(&mut RenMov, &mut PairInputDialogState)> {
        match (&mut self.action, &mut self.state.kind) {
            (Some(PendingDialogAction::RenMov(editor)), DialogKind::PairInput(input)) => {
                Some((editor, input))
            }
            _ => None,
        }
    }

    pub(super) fn edit_renmov(&mut self, event: DialogEvent) -> bool {
        let Some((editor, input)) = self.renmov_mut() else {
            return false;
        };
        if !matches!(event, DialogEvent::InsertChar(_) | DialogEvent::Backspace) {
            return false;
        }
        if input.focus == PairInputField::First {
            editor.suggested = false;
            editor.saved_destination.clear();
            return false; // Normal text editing handles the directory.
        }
        match event {
            DialogEvent::InsertChar(ch) => editor.replace_selection(input, &ch.to_string()),
            DialogEvent::Backspace => {
                let range = &mut editor.name_selection;
                if range.start == range.end {
                    range.start = previous(&input.second_value, range.start);
                }
                editor.replace_selection(input, "");
            }
            _ => unreachable!(),
        }
        true
    }
}

impl AppState {
    fn renmov_inputs(&self) -> Option<(&RenMov, &PairInputDialogState)> {
        let Route::Dialog(dialog) = self.top_route() else {
            return None;
        };
        let Some(PendingDialogAction::RenMov(editor)) = dialog.action() else {
            return None;
        };
        let DialogKind::PairInput(input) = &dialog.kind else {
            return None;
        };
        Some((editor, input))
    }

    pub fn renmov_preview(&self) -> Option<RenMovPreview> {
        let (editor, input) = self.renmov_inputs()?;
        let (action, detail) = match editor.resolve(self, &input.first_value, &input.second_value) {
            Err(message) => (None, message.to_owned()),
            Ok(target) => {
                let action = match (&target.directory, target.rename) {
                    (None, _) => "Rename",
                    (Some(_), false) => "Move",
                    (Some(_), true) => "Move & rename",
                };
                let source = &editor.sources[0];
                let directory = target
                    .directory
                    .as_deref()
                    .unwrap_or_else(|| source.parent().unwrap_or(&editor.base));
                let name = rename_source_name(
                    source.file_name().unwrap_or_default(),
                    &decode_path_text(&editor.original),
                    &decode_path_text(&input.second_value),
                    editor.sources.len() > 1,
                );
                let path = encode_path_text(directory.join(name).as_os_str());
                (Some(action), path)
            }
        };
        let example = (editor.sources.len() > 1).then(|| {
            format!(
                "{} items | Example: {}",
                editor.sources.len(),
                encode_path_text(editor.sources[0].file_name().unwrap_or_default())
            )
        });
        Some(RenMovPreview {
            action,
            detail,
            example,
            name_selection: editor.name_selection.clone(),
        })
    }
}

impl RenMov {
    fn replace_selection(&mut self, input: &mut PairInputDialogState, text: &str) {
        if self.name_selection.is_empty() && text.is_empty() {
            return;
        }
        input
            .second_value
            .replace_range(self.name_selection.clone(), text);
        let cursor = self.name_selection.start + text.len();
        self.name_selection = cursor..cursor;
        if self.suggested {
            input.first_value.clear();
            self.suggested = false;
        }
    }

    fn resolve(&self, app: &AppState, first: &str, second: &str) -> Result<Target, &'static str> {
        let name = decode_path_text(second);
        if name.is_empty() {
            return Err("Enter a name");
        }
        if jobs::validate_custom_destination_name(&name).is_err() {
            return Err("Enter a name without a directory");
        }
        let directory = if first.trim().is_empty() {
            None
        } else {
            let raw = PathBuf::from(decode_path_text(first.trim()));
            if raw.as_os_str().as_encoded_bytes().contains(&0) {
                return Err("Invalid destination directory");
            }
            let resolved = self.base.join(&raw);
            if app.is_virtual_transfer_destination(&raw)
                || app.is_virtual_transfer_destination(&resolved)
            {
                return Err("Destination is read-only. Choose a local directory.");
            }
            (Some(&resolved) != self.common_parent.as_ref()).then_some(resolved)
        };
        let rename = name != decode_path_text(&self.original);
        if !rename && directory.is_none() {
            return Err("No changes");
        }
        if rename && self.sources.len() > 1 && !name.as_encoded_bytes().contains(&b'*') {
            return Err("Include * in the new name pattern");
        }
        Ok(Target { directory, rename })
    }

    fn into_batches(self, target: Target, second: &str) -> Vec<MoveBatch> {
        let names = target.rename.then(|| {
            rename_sources(
                &self.sources,
                &self.original,
                second,
                self.sources.len() > 1,
            )
        });
        if let Some(directory) = target.directory.or(self.common_parent) {
            return vec![MoveBatch {
                directory,
                sources: self.sources,
                names,
            }];
        }

        // Panelized results may span several folders. Each worker job has one
        // destination directory, but the user chooses an overwrite policy once.
        let mut groups = std::collections::BTreeMap::new();
        for (source, name) in self
            .sources
            .into_iter()
            .zip(names.expect("in-place rename"))
        {
            let parent = source.parent().expect("validated file name");
            let batch = groups
                .entry(parent.to_owned())
                .or_insert_with(|| MoveBatch {
                    directory: parent.to_owned(),
                    sources: Vec::new(),
                    names: None,
                });
            batch.sources.push(source);
            batch.names.get_or_insert_default().push(name);
        }
        groups.into_values().collect()
    }
}

impl AppState {
    // Validate before popping the route so errors leave both fields editable.
    pub(super) fn submit_renmov(&mut self, first: &str, second: &str) -> bool {
        let Some((editor, _)) = self.renmov_inputs() else {
            return false;
        };
        let target = match editor.resolve(self, first, second) {
            Ok(target) => target,
            Err(message) => {
                self.set_status(message);
                return true;
            }
        };
        let Some(Route::Dialog(DialogRoute {
            action: Some(PendingDialogAction::RenMov(editor)),
            ..
        })) = self.routes.pop()
        else {
            unreachable!()
        };
        let origin = editor.origin;
        let batches = editor.into_batches(target, second);
        if self.settings.confirmation.confirm_overwrite {
            self.push_dialog(
                DialogState::listbox(
                    "Overwrite Policy",
                    overwrite_policy_items(),
                    overwrite_policy_index(self.overwrite_policy()),
                ),
                PendingDialogAction::RenMovOverwrite { batches, origin },
            );
            self.set_status("Choose overwrite policy");
        } else {
            self.queue_move_batches(batches, self.overwrite_policy(), origin);
        }
        true
    }

    pub(super) fn queue_move_batches(
        &mut self,
        batches: Vec<MoveBatch>,
        overwrite: OverwritePolicy,
        origin: OperationOrigin,
    ) {
        for batch in batches {
            if let Some(names) = batch.names {
                self.queue_copy_or_move_job_with_names(
                    TransferKind::Move,
                    batch.sources,
                    batch.directory,
                    names,
                    overwrite,
                    origin,
                );
            } else {
                self.queue_copy_or_move_job(
                    TransferKind::Move,
                    batch.sources,
                    batch.directory,
                    overwrite,
                    origin,
                );
            }
        }
    }
}
