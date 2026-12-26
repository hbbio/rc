use std::collections::HashMap;

use crate::*;

impl AppState {
    pub fn function_key_command(
        &self,
        context: KeyContext,
        function_key: u8,
    ) -> Option<AppCommand> {
        self.keybinding_hints
            .command_for_function_key(context, function_key)
    }

    pub fn keybinding_labels(&self, context: KeyContext, command: AppCommand) -> Option<&[String]> {
        self.keybinding_hints.labels_for(context, command)
    }

    pub fn keybinding_primary_label(
        &self,
        context: KeyContext,
        command: AppCommand,
    ) -> Option<&str> {
        self.keybinding_labels(context, command)
            .and_then(|labels| labels.first().map(String::as_str))
    }

    fn keybinding_preferred_label(
        &self,
        context: KeyContext,
        command: AppCommand,
        preferred: &str,
    ) -> Option<&str> {
        let labels = self.keybinding_labels(context, command)?;
        labels
            .iter()
            .find(|label| label.as_str() == preferred)
            .or_else(|| labels.first())
            .map(String::as_str)
    }

    pub fn keybinding_joined_label(
        &self,
        context: KeyContext,
        command: AppCommand,
        separator: &str,
        limit: usize,
    ) -> Option<String> {
        let labels = self.keybinding_labels(context, command)?;
        let clipped = if limit == 0 {
            labels
        } else {
            &labels[..labels.len().min(limit)]
        };
        Some(clipped.join(separator))
    }

    pub fn menu_entry_shortcut_label(&self, entry: &MenuEntry) -> String {
        if entry.literal_shortcut && !entry.shortcut.is_empty() {
            return entry.shortcut.to_string();
        }
        let dynamic = if entry.command == AppCommand::OpenQuickCd {
            self.keybinding_preferred_label(KeyContext::FileManager, entry.command, "/")
        } else {
            self.keybinding_primary_label(KeyContext::FileManager, entry.command)
        };
        if let Some(dynamic) = dynamic {
            return dynamic.to_string();
        }
        if entry.command == AppCommand::RunInPane {
            return self
                .xmap_keybinding_label(entry.command)
                .unwrap_or_default();
        }
        entry.shortcut.to_string()
    }

    pub fn menu_popup_width(&self, menu: &MenuState) -> u16 {
        let inner = menu
            .active_entries()
            .iter()
            .map(|entry| {
                let label_width = terminal_width(entry.label);
                let shortcut = self.menu_entry_shortcut_label(entry);
                let shortcut_width = terminal_width(&shortcut);
                if shortcut_width == 0 {
                    label_width
                } else {
                    label_width.saturating_add(1).saturating_add(shortcut_width)
                }
            })
            .max()
            .unwrap_or(1)
            .saturating_add(2);
        u16::try_from(inner.saturating_add(2)).unwrap_or(u16::MAX)
    }

    fn keybinding_primary_or_fallback(
        &self,
        context: KeyContext,
        command: AppCommand,
        fallback: &str,
    ) -> String {
        self.keybinding_primary_label(context, command)
            .map_or_else(|| fallback.to_string(), ToString::to_string)
    }

    fn keybinding_joined_or_fallback(
        &self,
        context: KeyContext,
        command: AppCommand,
        fallback: &str,
        limit: usize,
    ) -> String {
        self.keybinding_joined_label(context, command, " / ", limit)
            .unwrap_or_else(|| fallback.to_string())
    }

    fn keybinding_joined_preferred_or_fallback(
        &self,
        context: KeyContext,
        command: AppCommand,
        preferred: &str,
        fallback: &str,
        limit: usize,
    ) -> String {
        let Some(labels) = self.keybinding_labels(context, command) else {
            return fallback.to_string();
        };
        let mut ordered = Vec::with_capacity(labels.len());
        if let Some(label) = labels.iter().find(|label| label.as_str() == preferred) {
            ordered.push(label.as_str());
        }
        ordered.extend(
            labels
                .iter()
                .map(String::as_str)
                .filter(|label| *label != preferred),
        );
        ordered.truncate(limit);
        ordered.join(" or ")
    }

    pub fn xmap_keybinding_label(&self, command: AppCommand) -> Option<String> {
        let prefix = self.keybinding_primary_label(KeyContext::FileManager, AppCommand::EnterXMap);
        let suffix = self.keybinding_primary_label(KeyContext::FileManagerXMap, command);
        match (prefix, suffix) {
            (Some(prefix), Some(suffix)) => Some(format!("{prefix} {suffix}")),
            _ => None,
        }
    }

    fn xmap_sequence_or_fallback(&self, command: AppCommand, fallback: &str) -> String {
        self.xmap_keybinding_label(command)
            .unwrap_or_else(|| fallback.to_string())
    }

    pub(crate) fn help_replacements(&self) -> HashMap<&'static str, String> {
        let mut replacements = HashMap::new();

        replacements.insert(
            "help_link_cycle",
            format!(
                "{} / {}",
                self.keybinding_primary_or_fallback(
                    KeyContext::Help,
                    AppCommand::HelpLinkNext,
                    "Tab"
                ),
                self.keybinding_primary_or_fallback(
                    KeyContext::Help,
                    AppCommand::HelpLinkPrev,
                    "Shift-Tab",
                ),
            ),
        );
        replacements.insert(
            "help_follow",
            self.keybinding_joined_or_fallback(
                KeyContext::Help,
                AppCommand::HelpFollowLink,
                "Enter / Right",
                2,
            ),
        );
        replacements.insert(
            "help_back",
            self.keybinding_joined_or_fallback(
                KeyContext::Help,
                AppCommand::HelpBack,
                "Left / F3 / l",
                3,
            ),
        );
        replacements.insert(
            "help_index",
            self.keybinding_joined_or_fallback(
                KeyContext::Help,
                AppCommand::HelpIndex,
                "F2 / c",
                2,
            ),
        );
        replacements.insert(
            "help_node_cycle",
            format!(
                "{} / {}",
                self.keybinding_primary_or_fallback(
                    KeyContext::Help,
                    AppCommand::HelpNodeNext,
                    "n"
                ),
                self.keybinding_primary_or_fallback(
                    KeyContext::Help,
                    AppCommand::HelpNodePrev,
                    "p"
                ),
            ),
        );
        replacements.insert(
            "help_close",
            self.keybinding_joined_or_fallback(
                KeyContext::Help,
                AppCommand::CloseHelp,
                "F10 / Esc",
                2,
            ),
        );

        replacements.insert(
            "fm_switch_panel",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::SwitchPanel,
                "Tab",
                1,
            ),
        );
        replacements.insert(
            "fm_open_entry",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenEntry,
                "Enter",
                1,
            ),
        );
        replacements.insert(
            "fm_view_entry",
            self.keybinding_primary_or_fallback(
                KeyContext::FileManager,
                AppCommand::ViewEntry,
                "F3",
            ),
        );
        replacements.insert(
            "fm_parent",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::CdUp,
                "Backspace",
                1,
            ),
        );
        replacements.insert(
            "fm_quick_cd",
            self.keybinding_joined_preferred_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenQuickCd,
                "/",
                "/ or Alt-C",
                2,
            ),
        );
        replacements.insert(
            "fm_command_line",
            self.keybinding_primary_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenCommandLine,
                ">",
            ),
        );
        replacements.insert(
            "fm_help",
            self.keybinding_primary_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenHelp,
                "F1",
            ),
        );
        replacements.insert(
            "fm_put_selected",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::PutCurrentSelected,
                "Alt-Enter / Ctrl-Enter",
                2,
            ),
        );
        replacements.insert(
            "fm_put_full_selected",
            self.keybinding_primary_or_fallback(
                KeyContext::FileManager,
                AppCommand::PutCurrentFullSelected,
                "Ctrl-Shift-Enter",
            ),
        );
        replacements.insert(
            "fm_put_current_tagged",
            self.xmap_sequence_or_fallback(AppCommand::PutCurrentTagged, "Ctrl-X t"),
        );
        replacements.insert(
            "fm_put_other_tagged",
            self.xmap_sequence_or_fallback(AppCommand::PutOtherTagged, "Ctrl-X Ctrl-T"),
        );
        replacements.insert(
            "fm_copy_selected_path",
            self.xmap_sequence_or_fallback(AppCommand::CopySelectedPath, "Ctrl-X y"),
        );
        replacements.insert(
            "fm_find",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenFindDialog,
                "Alt-F",
                2,
            ),
        );
        replacements.insert(
            "fm_tree",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenTree,
                "Alt-T",
                1,
            ),
        );
        replacements.insert(
            "fm_hotlist",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenHotlist,
                "Alt-H",
                1,
            ),
        );
        replacements.insert(
            "fm_hotlist_add",
            self.xmap_sequence_or_fallback(AppCommand::HotlistAddCurrentDirectory, "Ctrl-X H"),
        );
        replacements.insert(
            "fm_run_in_pane",
            self.xmap_sequence_or_fallback(AppCommand::RunInPane, "Ctrl-X w"),
        );
        replacements.insert(
            "fm_panel_terminal",
            self.xmap_sequence_or_fallback(AppCommand::OpenOtherTerminal, "Ctrl-X b"),
        );
        replacements.insert(
            "terminal_files",
            self.keybinding_primary_or_fallback(
                KeyContext::Terminal,
                AppCommand::SwitchPanel,
                "Ctrl-]",
            ),
        );
        replacements.insert(
            "fm_panel_info",
            self.xmap_sequence_or_fallback(
                AppCommand::SetOtherPanelView(crate::PanelViewMode::Info),
                "Ctrl-X i",
            ),
        );
        replacements.insert(
            "fm_panel_quick_view",
            self.xmap_sequence_or_fallback(
                AppCommand::SetOtherPanelView(crate::PanelViewMode::QuickView),
                "Ctrl-X q",
            ),
        );
        replacements.insert(
            "fm_cycle_listing",
            self.keybinding_primary_or_fallback(
                KeyContext::FileManager,
                AppCommand::CycleListingFormat,
                "Alt-Shift-T",
            ),
        );
        replacements.insert(
            "fm_open_menu",
            self.keybinding_primary_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenMenuBar,
                "F9",
            ),
        );
        replacements.insert(
            "fm_sort_next",
            self.keybinding_primary_or_fallback(
                KeyContext::FileManager,
                AppCommand::SortNext,
                "Shift-F6",
            ),
        );
        replacements.insert(
            "fm_sort_reverse",
            self.keybinding_primary_or_fallback(
                KeyContext::FileManager,
                AppCommand::SortReverse,
                "Shift-F8",
            ),
        );
        replacements.insert(
            "fm_external_panelize",
            format!(
                "{} (or {})",
                self.xmap_sequence_or_fallback(AppCommand::OpenPanelizeDialog, "Ctrl-X !"),
                self.keybinding_joined_or_fallback(
                    KeyContext::FileManager,
                    AppCommand::OpenPanelizeDialog,
                    "Alt/Ctrl-P",
                    2,
                )
            ),
        );
        replacements.insert(
            "fm_external_panelize_menu",
            self.keybinding_primary_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenMenuBar,
                "F9",
            ),
        );
        replacements.insert(
            "fm_screens",
            self.keybinding_primary_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenScreenList,
                "Alt-backtick",
            ),
        );
        replacements.insert(
            "fm_open_jobs",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenJobsScreen,
                "Ctrl-J",
                1,
            ),
        );
        replacements.insert(
            "fm_cancel_job",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::CancelJob,
                "Alt-J",
                1,
            ),
        );
        replacements.insert(
            "fm_skin",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::OpenSkinDialog,
                "Alt-S/Ctrl-K",
                2,
            ),
        );
        replacements.insert(
            "fm_quit",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::Quit,
                "q/F10",
                2,
            ),
        );
        replacements.insert("fm_move", "Up/Down".to_string());
        replacements.insert(
            "fm_toggle_tag",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::ToggleTag,
                "Space/Insert/Ctrl-T",
                3,
            ),
        );
        replacements.insert(
            "fm_file_ops",
            format!(
                "{}/{}/{}",
                self.keybinding_primary_or_fallback(
                    KeyContext::FileManager,
                    AppCommand::Copy,
                    "F5"
                ),
                self.keybinding_primary_or_fallback(
                    KeyContext::FileManager,
                    AppCommand::Move,
                    "F6"
                ),
                self.keybinding_primary_or_fallback(
                    KeyContext::FileManager,
                    AppCommand::Delete,
                    "F8"
                ),
            ),
        );

        let viewer_context = if self.active_viewer().is_some_and(|viewer| viewer.hex_mode) {
            KeyContext::ViewerHex
        } else {
            KeyContext::Viewer
        };
        let viewer_key = |command| {
            self.keybinding_primary_label(viewer_context, command)
                .unwrap_or("Unbound")
        };
        let scroll_keys: Vec<_> = [
            (NavigationMotion::Up, "Up"),
            (NavigationMotion::Down, "Down"),
            (NavigationMotion::PageUp, "PgUp"),
            (NavigationMotion::PageDown, "PgDn"),
        ]
        .into_iter()
        .filter_map(|(motion, preferred)| {
            self.keybinding_preferred_label(
                viewer_context,
                AppCommand::Navigate(NavigationTarget::Viewer, motion),
                preferred,
            )
        })
        .collect();
        replacements.insert(
            "viewer_scroll",
            if scroll_keys.is_empty() {
                "Unbound".to_owned()
            } else {
                scroll_keys.join(" / ")
            },
        );
        for (name, command) in [
            ("viewer_search", AppCommand::ViewerSearchForward),
            ("viewer_search_back", AppCommand::ViewerSearchBackward),
            ("viewer_goto", AppCommand::ViewerGoto),
            ("viewer_wrap", AppCommand::ViewerToggleWrap),
            ("viewer_hex", AppCommand::ViewerToggleHex),
            ("viewer_refresh", AppCommand::ViewerRefresh),
            ("viewer_copy", AppCommand::ViewerCopyContents),
        ] {
            replacements.insert(name, viewer_key(command).to_owned());
        }
        replacements.insert(
            "viewer_search_continue",
            format!(
                "{} / {}",
                viewer_key(AppCommand::ViewerSearchContinue),
                viewer_key(AppCommand::ViewerSearchContinueBackward),
            ),
        );

        replacements.insert("jobs_move", "Up/Down".to_string());
        replacements.insert(
            "jobs_cancel",
            self.keybinding_joined_or_fallback(KeyContext::Jobs, AppCommand::CancelJob, "Alt-J", 1),
        );
        replacements.insert(
            "jobs_close",
            self.keybinding_joined_or_fallback(
                KeyContext::Jobs,
                AppCommand::CloseJobsScreen,
                "Esc/q",
                2,
            ),
        );

        replacements.insert("find_move", "Up/Down".to_string());
        replacements.insert("find_nav", "PgUp/PgDn/Home/End".to_string());
        replacements.insert(
            "find_open",
            self.keybinding_primary_or_fallback(
                KeyContext::FindResults,
                AppCommand::FindResultsOpenEntry,
                "Enter",
            ),
        );
        replacements.insert(
            "find_again",
            self.keybinding_primary_or_fallback(
                KeyContext::FindResults,
                AppCommand::FindResultsAgain,
                "F4",
            ),
        );
        replacements.insert(
            "find_pause",
            self.keybinding_primary_or_fallback(
                KeyContext::FindResults,
                AppCommand::FindResultsTogglePause,
                "F6",
            ),
        );
        replacements.insert(
            "find_panelize",
            self.keybinding_primary_or_fallback(
                KeyContext::FindResults,
                AppCommand::FindResultsPanelize,
                "F5",
            ),
        );
        replacements.insert(
            "find_cancel",
            self.keybinding_joined_or_fallback(
                KeyContext::FindResults,
                AppCommand::CancelJob,
                "Alt-J",
                1,
            ),
        );
        replacements.insert(
            "find_close",
            self.keybinding_joined_or_fallback(
                KeyContext::FindResults,
                AppCommand::CloseFindResults,
                "Esc/q",
                2,
            ),
        );

        replacements.insert(
            "panelize_find_results",
            self.keybinding_primary_or_fallback(
                KeyContext::FindResults,
                AppCommand::FindResultsPanelize,
                "F5",
            ),
        );
        replacements.insert(
            "panelize_find_entry",
            format!(
                "{} search, then {} in results",
                self.keybinding_joined_or_fallback(
                    KeyContext::FileManager,
                    AppCommand::OpenFindDialog,
                    "Alt-?",
                    1
                ),
                self.keybinding_primary_or_fallback(
                    KeyContext::FindResults,
                    AppCommand::FindResultsPanelize,
                    "F5",
                ),
            ),
        );
        replacements.insert(
            "panelize_external",
            self.xmap_sequence_or_fallback(AppCommand::OpenPanelizeDialog, "Ctrl-X !"),
        );
        replacements.insert(
            "panelize_external_entry",
            format!(
                "{} or {} -> Command -> External panelize",
                self.xmap_sequence_or_fallback(AppCommand::OpenPanelizeDialog, "Ctrl-X !"),
                self.keybinding_primary_or_fallback(
                    KeyContext::FileManager,
                    AppCommand::OpenMenuBar,
                    "F9"
                ),
            ),
        );
        replacements.insert(
            "panelize_dialog_keys",
            "Up/Down, Tab, Enter, Esc, F2/F4/F8".to_string(),
        );
        replacements.insert(
            "panelize_ops",
            format!(
                "{}/{}/{}/{}/{}",
                self.keybinding_primary_or_fallback(
                    KeyContext::FileManager,
                    AppCommand::ViewEntry,
                    "F3"
                ),
                self.keybinding_primary_or_fallback(
                    KeyContext::FileManager,
                    AppCommand::EditEntry,
                    "F4"
                ),
                self.keybinding_primary_or_fallback(
                    KeyContext::FileManager,
                    AppCommand::Copy,
                    "F5"
                ),
                self.keybinding_primary_or_fallback(
                    KeyContext::FileManager,
                    AppCommand::Move,
                    "F6"
                ),
                self.keybinding_primary_or_fallback(
                    KeyContext::FileManager,
                    AppCommand::Delete,
                    "F8"
                ),
            ),
        );
        replacements.insert(
            "panelize_refresh",
            self.keybinding_joined_or_fallback(
                KeyContext::FileManager,
                AppCommand::Reread,
                "Ctrl-R",
                1,
            ),
        );

        replacements.insert("tree_move", "Up/Down".to_string());
        replacements.insert("tree_nav", "PgUp/PgDn/Home/End".to_string());
        replacements.insert(
            "tree_open",
            self.keybinding_primary_or_fallback(
                KeyContext::Tree,
                AppCommand::TreeOpenEntry,
                "Enter",
            ),
        );
        replacements.insert(
            "tree_rescan",
            self.keybinding_primary_or_fallback(KeyContext::Tree, AppCommand::TreeRescan, "F2"),
        );
        replacements.insert(
            "tree_forget",
            self.keybinding_primary_or_fallback(KeyContext::Tree, AppCommand::TreeForget, "F3"),
        );
        replacements.insert(
            "tree_mode",
            self.keybinding_primary_or_fallback(
                KeyContext::Tree,
                AppCommand::TreeToggleNavigation,
                "F4",
            ),
        );
        replacements.insert(
            "tree_search",
            self.keybinding_primary_or_fallback(
                KeyContext::Tree,
                AppCommand::TreeSearchNext,
                "Ctrl-S",
            ),
        );
        replacements.insert(
            "tree_ops",
            format!(
                "{}/{}/{}/{}",
                self.keybinding_primary_or_fallback(KeyContext::Tree, AppCommand::TreeCopy, "F5"),
                self.keybinding_primary_or_fallback(KeyContext::Tree, AppCommand::TreeMove, "F6"),
                self.keybinding_primary_or_fallback(KeyContext::Tree, AppCommand::TreeMkdir, "F7"),
                self.keybinding_primary_or_fallback(KeyContext::Tree, AppCommand::TreeDelete, "F8"),
            ),
        );
        replacements.insert(
            "tree_close",
            self.keybinding_joined_or_fallback(KeyContext::Tree, AppCommand::CloseTree, "Esc/q", 2),
        );

        replacements.insert(
            "hotlist_open",
            self.keybinding_primary_or_fallback(
                KeyContext::Hotlist,
                AppCommand::HotlistOpenEntry,
                "Enter",
            ),
        );
        replacements.insert(
            "hotlist_add",
            self.keybinding_primary_or_fallback(
                KeyContext::Hotlist,
                AppCommand::HotlistAddCurrentDirectory,
                "a",
            ),
        );
        replacements.insert(
            "hotlist_edit",
            self.keybinding_joined_or_fallback(
                KeyContext::Hotlist,
                AppCommand::HotlistEditSelected,
                "e/F4",
                2,
            ),
        );
        replacements.insert(
            "hotlist_remove",
            self.keybinding_joined_or_fallback(
                KeyContext::Hotlist,
                AppCommand::HotlistRemoveSelected,
                "d/delete",
                2,
            ),
        );
        replacements.insert(
            "hotlist_close",
            self.keybinding_joined_or_fallback(
                KeyContext::Hotlist,
                AppCommand::CloseHotlist,
                "Esc/q",
                2,
            ),
        );

        replacements
    }
}
