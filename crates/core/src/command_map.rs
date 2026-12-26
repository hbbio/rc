use crate::keymap::{KeyCommand, KeyContext};
use crate::{AppCommand, NavigationMotion, NavigationTarget};

impl AppCommand {
    pub fn from_key_command(context: KeyContext, key_command: &KeyCommand) -> Option<Self> {
        if context == KeyContext::Terminal {
            return (*key_command == KeyCommand::PanelOther).then_some(Self::SwitchPanel);
        }
        if let Some(command) = navigation_command(context, key_command) {
            return Some(command);
        }

        match (context, key_command) {
            (_, KeyCommand::OpenHelp) => Some(Self::OpenHelp),
            (
                KeyContext::FileManager
                | KeyContext::CommandLine
                | KeyContext::Viewer
                | KeyContext::ViewerHex,
                KeyCommand::TogglePanels,
            ) => Some(Self::TogglePanels),
            (
                KeyContext::FileManager
                | KeyContext::Viewer
                | KeyContext::ViewerHex
                | KeyContext::Jobs
                | KeyContext::FindResults
                | KeyContext::Tree
                | KeyContext::Hotlist
                | KeyContext::Help,
                KeyCommand::ScreenList,
            ) => Some(Self::OpenScreenList),
            (KeyContext::FileManager, KeyCommand::OpenCommandLine) => Some(Self::OpenCommandLine),
            (
                KeyContext::FileManager | KeyContext::FileManagerXMap | KeyContext::CommandLine,
                KeyCommand::PutCurrentSelected,
            ) => Some(Self::PutCurrentSelected),
            (
                KeyContext::FileManager | KeyContext::FileManagerXMap | KeyContext::CommandLine,
                KeyCommand::PutCurrentFullSelected,
            ) => Some(Self::PutCurrentFullSelected),
            (
                KeyContext::FileManager | KeyContext::FileManagerXMap | KeyContext::CommandLine,
                KeyCommand::PutCurrentTagged,
            ) => Some(Self::PutCurrentTagged),
            (
                KeyContext::FileManager | KeyContext::FileManagerXMap | KeyContext::CommandLine,
                KeyCommand::PutOtherTagged,
            ) => Some(Self::PutOtherTagged),
            (
                KeyContext::FileManager | KeyContext::FileManagerXMap | KeyContext::CommandLine,
                KeyCommand::CopySelectedPath,
            ) => Some(Self::CopySelectedPath),
            (KeyContext::FileManager, KeyCommand::OpenUserMenu) => Some(Self::OpenUserMenu),
            (KeyContext::FileManager, KeyCommand::OpenMenuBar) => Some(Self::OpenMenuBar),
            (KeyContext::Menu, KeyCommand::Quit) => Some(Self::CloseMenu),
            (KeyContext::Menu, KeyCommand::DialogCancel) => Some(Self::CloseMenu),
            (KeyContext::Menu, KeyCommand::DialogAccept)
            | (KeyContext::Menu, KeyCommand::OpenEntry) => Some(Self::MenuAccept),
            (KeyContext::FileManager, KeyCommand::Quit) => Some(Self::Quit),
            (KeyContext::Help, KeyCommand::Quit) => Some(Self::CloseHelp),
            (KeyContext::Viewer, KeyCommand::Quit) => Some(Self::CloseViewer),
            (KeyContext::FindResults, KeyCommand::Quit) => Some(Self::CloseFindResults),
            (KeyContext::Tree, KeyCommand::Quit) => Some(Self::CloseTree),
            (KeyContext::Hotlist, KeyCommand::Quit) => Some(Self::CloseHotlist),
            (KeyContext::FileManager, KeyCommand::PanelOther) => Some(Self::SwitchPanel),
            (KeyContext::FileManager, KeyCommand::SwapPanels) => Some(Self::SwapPanels),
            (KeyContext::FileManager, KeyCommand::SelectEncoding) => Some(Self::OpenEncoding),
            (KeyContext::FileManager | KeyContext::FileManagerXMap, KeyCommand::Link) => {
                Some(Self::CreateLink(crate::LinkKind::Hard))
            }
            (KeyContext::FileManager | KeyContext::FileManagerXMap, KeyCommand::Symlink) => {
                Some(Self::CreateLink(crate::LinkKind::Symbolic))
            }
            (
                KeyContext::FileManager | KeyContext::FileManagerXMap,
                KeyCommand::RelativeSymlink,
            ) => Some(Self::CreateLink(crate::LinkKind::RelativeSymbolic)),
            (KeyContext::FileManager | KeyContext::FileManagerXMap, KeyCommand::EditSymlink) => {
                Some(Self::EditSymlink)
            }
            (KeyContext::FileManager | KeyContext::FileManagerXMap, KeyCommand::Chmod) => {
                Some(Self::Chmod)
            }
            (KeyContext::FileManager | KeyContext::FileManagerXMap, KeyCommand::Chown) => {
                Some(Self::Chown)
            }
            (KeyContext::FileManager | KeyContext::FileManagerXMap, KeyCommand::AdvancedChown) => {
                Some(Self::AdvancedChown)
            }
            (KeyContext::FileManager, KeyCommand::ShowDirectorySizes) => {
                Some(Self::ShowDirectorySizes)
            }
            (KeyContext::FileManager | KeyContext::FileManagerXMap, KeyCommand::RunInPane) => {
                Some(Self::RunInPane)
            }
            (KeyContext::FileManager | KeyContext::FileManagerXMap, KeyCommand::PanelTerminal) => {
                Some(Self::OpenOtherTerminal)
            }
            (KeyContext::FileManagerXMap, KeyCommand::PanelInfo) => {
                Some(Self::SetOtherPanelView(crate::PanelViewMode::Info))
            }
            (KeyContext::FileManagerXMap, KeyCommand::PanelQuickView) => {
                Some(Self::SetOtherPanelView(crate::PanelViewMode::QuickView))
            }
            (KeyContext::FileManager, KeyCommand::ToggleTag) => Some(Self::ToggleTag),
            (KeyContext::FileManager, KeyCommand::InvertTags) => Some(Self::InvertTags),
            (KeyContext::FileManager, KeyCommand::SelectGroup) => Some(Self::SelectGroup),
            (KeyContext::FileManager, KeyCommand::UnselectGroup) => Some(Self::UnselectGroup),
            (KeyContext::FileManager, KeyCommand::CycleListingFormat) => {
                Some(Self::CycleListingFormat)
            }
            (KeyContext::FileManager, KeyCommand::OpenListingFormat) => {
                Some(Self::OpenListingFormat)
            }
            (KeyContext::FileManager, KeyCommand::OpenSortOrder) => Some(Self::OpenSortOrder),
            (KeyContext::FileManager, KeyCommand::OpenPanelFilter) => Some(Self::OpenPanelFilter),
            (KeyContext::FileManager, KeyCommand::SortNext) => Some(Self::SortNext),
            (KeyContext::FileManager, KeyCommand::SortReverse) => Some(Self::SortReverse),
            (KeyContext::FileManager, KeyCommand::Copy) => Some(Self::Copy),
            (KeyContext::FileManager, KeyCommand::Move) => Some(Self::Move),
            (KeyContext::FileManager, KeyCommand::Delete) => Some(Self::Delete),
            (KeyContext::FileManager, KeyCommand::CancelJob) => Some(Self::CancelJob),
            (KeyContext::FileManager, KeyCommand::OpenJobs) => Some(Self::OpenJobsScreen),
            (KeyContext::Jobs, KeyCommand::CloseJobs) => Some(Self::CloseJobsScreen),
            (KeyContext::Jobs, KeyCommand::CancelJob) => Some(Self::CancelJob),
            (KeyContext::Listbox, KeyCommand::CursorUp) => Some(Self::DialogListboxUp),
            (KeyContext::Listbox, KeyCommand::CursorDown) => Some(Self::DialogListboxDown),
            (KeyContext::Input, KeyCommand::CursorUp) => Some(Self::DialogListboxUp),
            (KeyContext::Input, KeyCommand::CursorDown) => Some(Self::DialogListboxDown),
            (KeyContext::Listbox, KeyCommand::OpenInputDialog) => Some(Self::PanelizePresetAdd),
            (KeyContext::Listbox, KeyCommand::OpenConfirmDialog) => Some(Self::PanelizePresetEdit),
            (KeyContext::Listbox, KeyCommand::Delete) => Some(Self::PanelizePresetRemove),
            (KeyContext::Help, KeyCommand::OpenEntry) => Some(Self::HelpFollowLink),
            (KeyContext::Help, KeyCommand::HelpBack) => Some(Self::HelpBack),
            (KeyContext::Help, KeyCommand::HelpIndex) => Some(Self::HelpIndex),
            (KeyContext::Help, KeyCommand::HelpLinkNext) => Some(Self::HelpLinkNext),
            (KeyContext::Help, KeyCommand::HelpLinkPrev) => Some(Self::HelpLinkPrev),
            (KeyContext::Help, KeyCommand::HelpNodeNext) => Some(Self::HelpNodeNext),
            (KeyContext::Help, KeyCommand::HelpNodePrev) => Some(Self::HelpNodePrev),
            (KeyContext::FileManager, KeyCommand::OpenEntry) => Some(Self::OpenEntry),
            (KeyContext::FileManager, KeyCommand::ViewEntry) => Some(Self::ViewEntry),
            (KeyContext::FileManager, KeyCommand::ViewFile) => Some(Self::ViewFile),
            (KeyContext::FileManager, KeyCommand::FilteredView) => Some(Self::FilteredView),
            (KeyContext::FileManager | KeyContext::FileManagerXMap, KeyCommand::CompareFiles) => {
                Some(Self::CompareFiles)
            }
            (
                KeyContext::FileManager | KeyContext::FileManagerXMap,
                KeyCommand::CompareDirectories,
            ) => Some(Self::CompareDirectories),
            (KeyContext::Jobs, KeyCommand::OpenEntry) => Some(Self::OpenJobOutput),
            (KeyContext::Viewer | KeyContext::ViewerHex, KeyCommand::CancelJob) => {
                Some(Self::CancelJob)
            }
            (KeyContext::FileManager, KeyCommand::OpenFileHistory) => Some(Self::OpenFileHistory),
            (KeyContext::FileManager | KeyContext::FileManagerXMap, KeyCommand::VfsList) => {
                Some(Self::OpenActiveVfs)
            }
            (KeyContext::FileManager | KeyContext::CommandLine, KeyCommand::OpenCommandHistory) => {
                Some(Self::OpenCommandHistory)
            }
            (KeyContext::FileManager, KeyCommand::EditInOtherPane) => Some(Self::EditInOtherPane),
            (KeyContext::FileManager, KeyCommand::EditEntry) => Some(Self::EditEntry),
            (KeyContext::FileManager, KeyCommand::CdUp) => Some(Self::CdUp),
            (KeyContext::FileManager, KeyCommand::QuickCd) => Some(Self::OpenQuickCd),
            (KeyContext::FileManager, KeyCommand::Reread) => Some(Self::Reread),
            (KeyContext::FileManager, KeyCommand::OpenFindDialog) => Some(Self::OpenFindDialog),
            (KeyContext::FindResults, KeyCommand::OpenEntry) => Some(Self::FindResultsOpenEntry),
            (KeyContext::FindResults, KeyCommand::OpenPanelizeDialog) => {
                Some(Self::FindResultsPanelize)
            }
            (KeyContext::FindResults, KeyCommand::CancelJob) => Some(Self::CancelJob),
            (KeyContext::FindResults, KeyCommand::FindAgain) => Some(Self::FindResultsAgain),
            (KeyContext::FindResults, KeyCommand::FindTogglePause) => {
                Some(Self::FindResultsTogglePause)
            }
            (KeyContext::FindDialog, KeyCommand::OpenTree) => Some(Self::FindDialogBrowse),
            (KeyContext::FindDialog, KeyCommand::CursorUp) => Some(Self::DialogListboxUp),
            (KeyContext::FindDialog, KeyCommand::CursorDown) => Some(Self::DialogListboxDown),
            (KeyContext::FileManager, KeyCommand::OpenTree) => Some(Self::OpenTree),
            (KeyContext::Tree, KeyCommand::OpenEntry) => Some(Self::TreeOpenEntry),
            (KeyContext::Tree, KeyCommand::Reread) => Some(Self::TreeRescan),
            (KeyContext::Tree, KeyCommand::Forget) => Some(Self::TreeForget),
            (KeyContext::Tree, KeyCommand::ToggleNavigation) => Some(Self::TreeToggleNavigation),
            (KeyContext::Tree, KeyCommand::Copy) => Some(Self::TreeCopy),
            (KeyContext::Tree, KeyCommand::Move) => Some(Self::TreeMove),
            (KeyContext::Tree, KeyCommand::OpenInputDialog) => Some(Self::TreeMkdir),
            (KeyContext::Tree, KeyCommand::Delete) => Some(Self::TreeDelete),
            (KeyContext::Tree, KeyCommand::Search) => Some(Self::TreeSearchNext),
            (KeyContext::Tree, KeyCommand::DialogBackspace) => Some(Self::TreeSearchBackspace),
            (KeyContext::FileManager, KeyCommand::OpenHotlist) => Some(Self::OpenHotlist),
            (KeyContext::FileManager, KeyCommand::OpenPanelizeDialog) => {
                Some(Self::OpenPanelizeDialog)
            }
            (KeyContext::FileManager | KeyContext::CommandLine, KeyCommand::EnterXMap) => {
                Some(Self::EnterXMap)
            }
            (KeyContext::FileManagerXMap, KeyCommand::AddHotlist) => {
                Some(Self::HotlistAddCurrentDirectory)
            }
            (KeyContext::Hotlist, KeyCommand::OpenEntry) => Some(Self::HotlistOpenEntry),
            (KeyContext::Hotlist, KeyCommand::OpenHotlist) => Some(Self::OpenHotlist),
            (KeyContext::Hotlist, KeyCommand::AddHotlist) => Some(Self::HotlistAddCurrentDirectory),
            (KeyContext::Hotlist, KeyCommand::EditHotlist | KeyCommand::EditEntry) => {
                Some(Self::HotlistEditSelected)
            }
            (KeyContext::Hotlist, KeyCommand::RemoveHotlist) => Some(Self::HotlistRemoveSelected),
            (KeyContext::ViewerHex, KeyCommand::Quit) => Some(Self::CloseViewer),
            (KeyContext::Viewer, KeyCommand::Search) => Some(Self::ViewerSearchForward),
            (KeyContext::Viewer, KeyCommand::SearchBackward) => Some(Self::ViewerSearchBackward),
            (KeyContext::Viewer, KeyCommand::SearchContinue) => Some(Self::ViewerSearchContinue),
            (KeyContext::Viewer, KeyCommand::SearchContinueBackward) => {
                Some(Self::ViewerSearchContinueBackward)
            }
            (KeyContext::Viewer, KeyCommand::Goto) => Some(Self::ViewerGoto),
            (KeyContext::Viewer, KeyCommand::ToggleWrap) => Some(Self::ViewerToggleWrap),
            (KeyContext::ViewerHex, KeyCommand::Search) => Some(Self::ViewerSearchForward),
            (KeyContext::ViewerHex, KeyCommand::SearchBackward) => Some(Self::ViewerSearchBackward),
            (KeyContext::ViewerHex, KeyCommand::SearchContinue) => Some(Self::ViewerSearchContinue),
            (KeyContext::ViewerHex, KeyCommand::SearchContinueBackward) => {
                Some(Self::ViewerSearchContinueBackward)
            }
            (KeyContext::ViewerHex, KeyCommand::Goto) => Some(Self::ViewerGoto),
            (KeyContext::ViewerHex, KeyCommand::ToggleWrap) => Some(Self::ViewerToggleWrap),
            (KeyContext::Viewer, KeyCommand::ToggleHex)
            | (KeyContext::ViewerHex, KeyCommand::ToggleHex) => Some(Self::ViewerToggleHex),
            (KeyContext::Viewer | KeyContext::ViewerHex, KeyCommand::Reread) => {
                Some(Self::ViewerRefresh)
            }
            (KeyContext::Viewer | KeyContext::ViewerHex, KeyCommand::ViewerCopyContents) => {
                Some(Self::ViewerCopyContents)
            }
            (KeyContext::FileManager, KeyCommand::OpenConfirmDialog) => {
                Some(Self::OpenConfirmDialog)
            }
            (KeyContext::FileManager, KeyCommand::OpenInputDialog) => Some(Self::OpenInputDialog),
            (KeyContext::FileManager, KeyCommand::OpenListboxDialog) => {
                Some(Self::OpenListboxDialog)
            }
            (KeyContext::FileManager, KeyCommand::OpenSkinDialog) => Some(Self::OpenSkinDialog),
            (KeyContext::FileManager, KeyCommand::OpenOptionsConfiguration) => {
                Some(Self::OpenOptionsConfiguration)
            }
            (KeyContext::FileManager, KeyCommand::OpenOptionsLayout) => {
                Some(Self::OpenOptionsLayout)
            }
            (KeyContext::FileManager, KeyCommand::OpenOptionsPanelOptions) => {
                Some(Self::OpenOptionsPanelOptions)
            }
            (KeyContext::FileManager, KeyCommand::OpenOptionsConfirmation) => {
                Some(Self::OpenOptionsConfirmation)
            }
            (KeyContext::FileManager, KeyCommand::OpenOptionsAppearance) => {
                Some(Self::OpenOptionsAppearance)
            }
            (KeyContext::FileManager, KeyCommand::OpenOptionsDisplayBits) => {
                Some(Self::OpenOptionsDisplayBits)
            }
            (KeyContext::FileManager, KeyCommand::OpenOptionsLearnKeys) => {
                Some(Self::OpenOptionsLearnKeys)
            }
            (KeyContext::FileManager, KeyCommand::OpenOptionsVirtualFs) => {
                Some(Self::OpenOptionsVirtualFs)
            }
            (KeyContext::FileManager, KeyCommand::SaveSetup) => Some(Self::SaveSetup),
            (_, KeyCommand::DialogAccept) => Some(Self::DialogAccept),
            (_, KeyCommand::DialogCancel) => Some(Self::DialogCancel),
            (_, KeyCommand::DialogFocusNext) => Some(Self::DialogFocusNext),
            (_, KeyCommand::DialogBackspace) => Some(Self::DialogBackspace),
            (_, KeyCommand::Unknown(_)) => None,
            _ => None,
        }
    }
}

fn navigation_command(context: KeyContext, key_command: &KeyCommand) -> Option<AppCommand> {
    let target = match context {
        KeyContext::FileManager | KeyContext::FileManagerXMap => NavigationTarget::FileManager,
        KeyContext::Jobs => NavigationTarget::Jobs,
        KeyContext::Menu => NavigationTarget::Menu,
        KeyContext::Help => NavigationTarget::Help,
        KeyContext::FindResults => NavigationTarget::FindResults,
        KeyContext::Tree => NavigationTarget::Tree,
        KeyContext::Hotlist => NavigationTarget::Hotlist,
        KeyContext::Viewer | KeyContext::ViewerHex => NavigationTarget::Viewer,
        _ => return None,
    };

    let motion = match (target, key_command) {
        (_, KeyCommand::CursorUp) => NavigationMotion::Up,
        (_, KeyCommand::CursorDown) => NavigationMotion::Down,
        (
            NavigationTarget::FileManager | NavigationTarget::Menu | NavigationTarget::Tree,
            KeyCommand::CursorLeft,
        ) => NavigationMotion::Left,
        (
            NavigationTarget::FileManager | NavigationTarget::Menu | NavigationTarget::Tree,
            KeyCommand::CursorRight,
        ) => NavigationMotion::Right,
        (
            NavigationTarget::FileManager
            | NavigationTarget::Help
            | NavigationTarget::FindResults
            | NavigationTarget::Tree
            | NavigationTarget::Hotlist
            | NavigationTarget::Viewer,
            KeyCommand::PageUp,
        ) => NavigationMotion::PageUp,
        (
            NavigationTarget::FileManager
            | NavigationTarget::Help
            | NavigationTarget::FindResults
            | NavigationTarget::Tree
            | NavigationTarget::Hotlist
            | NavigationTarget::Viewer,
            KeyCommand::PageDown,
        ) => NavigationMotion::PageDown,
        (NavigationTarget::Help, KeyCommand::HelpHalfPageUp) => NavigationMotion::HalfPageUp,
        (NavigationTarget::Help, KeyCommand::HelpHalfPageDown) => NavigationMotion::HalfPageDown,
        (
            NavigationTarget::FileManager
            | NavigationTarget::Menu
            | NavigationTarget::Help
            | NavigationTarget::FindResults
            | NavigationTarget::Tree
            | NavigationTarget::Hotlist
            | NavigationTarget::Viewer,
            KeyCommand::Home,
        ) => NavigationMotion::Home,
        (
            NavigationTarget::FileManager
            | NavigationTarget::Menu
            | NavigationTarget::Help
            | NavigationTarget::FindResults
            | NavigationTarget::Tree
            | NavigationTarget::Hotlist
            | NavigationTarget::Viewer,
            KeyCommand::End,
        ) => NavigationMotion::End,
        _ => return None,
    };

    Some(AppCommand::Navigate(target, motion))
}
