//! Declarative AERA Host API 2 page state, modal editors, file picker, and
//! operation approval handlers for [`App`].

use super::{App, Cap, Effect, Layer, LineTarget, Screen};
use crate::line::Line;

pub const AERA_MAX_INPUT_CHARS: usize = 255;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AeraLayout {
    #[default]
    List,
    Grid,
    ReadableList,
    ReadableGrid,
}

impl AeraLayout {
    pub fn grid(self) -> bool { matches!(self, Self::Grid | Self::ReadableGrid) }
    pub fn readable(self) -> bool { matches!(self, Self::ReadableList | Self::ReadableGrid) }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AeraTone {
    #[default]
    Normal,
    Good,
    Warning,
    Critical,
    Accent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AeraButtonStyle {
    #[default]
    Normal,
    Primary,
    Destructive,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AeraIcon {
    #[default]
    Default,
    Home,
    Back,
    Download,
    Folder,
    Refresh,
    Info,
    Network,
    Storage,
    Image,
    Settings,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AeraButton {
    pub id: u32,
    pub title: String,
    pub detail: String,
    pub style: AeraButtonStyle,
    pub disabled: bool,
    pub icon: AeraIcon,
    pub tile: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AeraInputFlags {
    pub password: bool,
    pub number: bool,
    pub multiline: bool,
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AeraRow {
    Section(String),
    Metric {
        id: u32,
        title: String,
        value: String,
        tone: AeraTone,
    },
    Progress {
        id: u32,
        title: String,
        detail: String,
        /// `0..=10000`, mapped to `0.0..=1.0`.
        progress: u32,
        tone: AeraTone,
    },
    TextInput {
        id: u32,
        title: String,
        value: String,
        placeholder: String,
        flags: AeraInputFlags,
        max_chars: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AeraOperationPrompt {
    pub request_id: u32,
    pub title: String,
    pub prompt: String,
    pub destructive: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AeraActivity {
    pub plugin_id: String,
    pub plugin_name: String,
    pub id: u32,
    pub title: String,
    pub detail: String,
    /// `None` for indeterminate, `Some(0..=10000)` for determinate progress.
    pub progress: Option<u32>,
    pub active: bool,
    pub cancellable: bool,
    pub cancelling: bool,
    pub failed: bool,
    pub result_file: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AeraTextEditor {
    pub field_id: u32,
    pub title: String,
    pub placeholder: String,
    pub flags: AeraInputFlags,
    pub max_chars: u32,
    pub line: Line,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AeraFilePickerEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AeraFilePicker {
    pub request_id: u32,
    pub folders: bool,
    pub directory: String,
    pub extensions: Vec<String>,
    pub entries: Result<Vec<AeraFilePickerEntry>, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AeraPage {
    pub plugin_id: String,
    pub title: String,
    pub body: String,
    pub status: String,
    pub layout: AeraLayout,
    pub buttons: Vec<AeraButton>,
    pub rows: Vec<AeraRow>,
    pub back_action: Option<u32>,
    pub background: bool,
    pub activity: Option<AeraActivity>,
    pub pending_operation: Option<AeraOperationPrompt>,
    pub text_editor: Option<AeraTextEditor>,
    pub file_picker: Option<AeraFilePicker>,
}

impl AeraPage {
    pub fn has_modal(&self) -> bool {
        self.pending_operation.is_some()
            || self.text_editor.is_some()
            || self.file_picker.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AeraAction {
    Button(u32),
    OpenTextInput(u32),
    SubmitTextInput,
    CancelTextInput,
    ClearTextInput,
    ApproveOperation(u32),
    DenyOperation(u32),
    PickNavigate(usize),
    PickUp,
    PickUseFolder,
    PickCancel,
    CancelActivity,
    StopBackground,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AeraEffect {
    Button(u32),
    TextInputSubmit { field_id: u32, value: String },
    TextInputCancel { field_id: u32 },
    OperationDecision { request_id: u32, approved: bool },
    FilePickerBrowse { directory: String },
    FilePickerSelect { request_id: u32, path: String },
    FilePickerCancel { request_id: u32 },
    CancelActivity,
    StopBackground,
}

pub fn valid_aera_input(text: &str, flags: AeraInputFlags, max_chars: u32) -> bool {
    let limit = (max_chars as usize).clamp(1, AERA_MAX_INPUT_CHARS);
    if text.len() > 1023 || text.chars().count() > limit {
        return false;
    }
    for ch in text.chars() {
        if ch == '\0' || ch == '\x7f' {
            return false;
        }
        if (ch as u32) < 0x20 && !(ch == '\n' && flags.multiline) {
            return false;
        }
        if flags.number && !matches!(ch, '0'..='9' | '.' | '-') {
            return false;
        }
    }
    true
}

impl App {
    pub fn aera_open_file_picker(&mut self, picker: AeraFilePicker) {
        if self.screen() != Screen::Aera {
            return;
        }
        if let Some(page) = self.state.aera.as_mut() {
            page.text_editor = None;
            page.file_picker = Some(picker);
            self.refresh();
        }
    }

    pub fn aera_update_file_picker(
        &mut self,
        directory: String,
        entries: Result<Vec<AeraFilePickerEntry>, String>,
    ) {
        if self.screen() != Screen::Aera {
            return;
        }
        if let Some(picker) = self.state.aera.as_mut().and_then(|page| page.file_picker.as_mut()) {
            picker.directory = directory;
            picker.entries = entries;
            self.refresh();
        }
    }

    pub fn aera_close_file_picker(&mut self) {
        if let Some(page) = self.state.aera.as_mut() && page.file_picker.take().is_some() {
            self.refresh();
        }
    }

    pub fn aera_editing_field(&self) -> Option<u32> {
        if self.screen() != Screen::Aera {
            return None;
        }
        self.state.aera.as_ref()?.text_editor.as_ref().map(|editor| editor.field_id)
    }

    pub fn aera_modal_open(&self) -> bool {
        if self.screen() != Screen::Aera {
            return false;
        }
        self.state.aera.as_ref().is_some_and(AeraPage::has_modal)
    }

    pub fn open_aera_gallery(&mut self, directory: String) -> Vec<Effect> {
        self.state.file_location = super::manager::FileLocation::Storage;
        self.state.files = super::manager::Folder::new(&directory);
        self.open(Screen::Files);
        self.arrive_at(Screen::Files)
    }

    pub fn aera_set_background_plugins(&mut self, running: Vec<String>) {
        if self.state.aera_background != running {
            self.state.aera_background = running;
            if self.screen() == Screen::Tools {
                self.refresh();
            }
        }
    }

    pub(super) fn aera_action(&mut self, action: AeraAction) -> Vec<Effect> {
        if self.screen() != Screen::Aera || !self.state.allow_aera_plugins || !self.state.data.storage_open() {
            return Vec::new();
        }
        let Some(page) = self.state.aera.as_mut() else {
            return Vec::new();
        };
        match action {
            AeraAction::Button(id) => {
                if page.has_modal() {
                    return Vec::new();
                }
                if page.buttons.iter().any(|button| button.id == id && !button.disabled) {
                    return vec![Effect::Aera(AeraEffect::Button(id))];
                }
            }
            AeraAction::OpenTextInput(id) => {
                if page.has_modal() {
                    return Vec::new();
                }
                let found = page.rows.iter().find_map(|row| match row {
                    AeraRow::TextInput { id: row_id, title, value, placeholder, flags, max_chars }
                        if *row_id == id && !flags.disabled =>
                    {
                        Some((title.clone(), value.clone(), placeholder.clone(), *flags, *max_chars))
                    }
                    _ => None,
                });
                if let Some((title, value, placeholder, flags, max_chars)) = found {
                    page.text_editor = Some(AeraTextEditor {
                        field_id: id,
                        title,
                        placeholder,
                        flags,
                        max_chars,
                        line: Line::from(value.as_str()),
                    });
                    self.state.layer = if flags.number { Layer::Symbols } else { Layer::Letters };
                    self.refresh();
                }
            }
            AeraAction::ClearTextInput => {
                if let Some(editor) = page.text_editor.as_mut() {
                    editor.line = Line::default();
                    self.edits += 1;
                    self.refresh();
                }
            }
            AeraAction::CancelTextInput => {
                if let Some(editor) = page.text_editor.take() {
                    self.refresh();
                    return vec![Effect::Aera(AeraEffect::TextInputCancel { field_id: editor.field_id })];
                }
            }
            AeraAction::SubmitTextInput => {
                let Some(editor) = page.text_editor.as_ref() else {
                    return Vec::new();
                };
                let value = editor.line.as_str().to_owned();
                if !valid_aera_input(&value, editor.flags, editor.max_chars) {
                    return Vec::new();
                }
                let field_id = editor.field_id;
                page.text_editor = None;
                for row in &mut page.rows {
                    if let AeraRow::TextInput { id, value: stored, .. } = row && *id == field_id {
                        *stored = value.clone();
                        break;
                    }
                }
                self.refresh();
                return vec![Effect::Aera(AeraEffect::TextInputSubmit { field_id, value })];
            }
            AeraAction::ApproveOperation(request_id) | AeraAction::DenyOperation(request_id) => {
                let approved = matches!(action, AeraAction::ApproveOperation(_));
                if page.pending_operation.as_ref().is_some_and(|op| op.request_id == request_id) {
                    page.pending_operation = None;
                    self.refresh();
                    return vec![Effect::Aera(AeraEffect::OperationDecision { request_id, approved })];
                }
            }
            AeraAction::PickNavigate(index) => {
                let Some(picker) = page.file_picker.as_ref() else {
                    return Vec::new();
                };
                let Ok(entries) = picker.entries.as_ref() else {
                    return Vec::new();
                };
                let Some(entry) = entries.get(index) else {
                    return Vec::new();
                };
                if entry.is_dir {
                    let directory = entry.path.clone();
                    return vec![Effect::Aera(AeraEffect::FilePickerBrowse { directory })];
                }
                if !picker.folders {
                    let request_id = picker.request_id;
                    let path = entry.path.clone();
                    page.file_picker = None;
                    self.refresh();
                    return vec![Effect::Aera(AeraEffect::FilePickerSelect { request_id, path })];
                }
            }
            AeraAction::PickUp => {
                let Some(picker) = page.file_picker.as_ref() else {
                    return Vec::new();
                };
                let parent = parent_directory(&picker.directory);
                if parent != picker.directory {
                    return vec![Effect::Aera(AeraEffect::FilePickerBrowse { directory: parent })];
                }
            }
            AeraAction::PickUseFolder => {
                let Some(picker) = page.file_picker.as_ref() else {
                    return Vec::new();
                };
                if picker.folders {
                    let request_id = picker.request_id;
                    let path = picker.directory.clone();
                    page.file_picker = None;
                    self.refresh();
                    return vec![Effect::Aera(AeraEffect::FilePickerSelect { request_id, path })];
                }
            }
            AeraAction::PickCancel => {
                if let Some(picker) = page.file_picker.take() {
                    self.refresh();
                    return vec![Effect::Aera(AeraEffect::FilePickerCancel { request_id: picker.request_id })];
                }
            }
            AeraAction::CancelActivity => {
                if page.activity.as_ref().is_some_and(|activity| activity.active && activity.cancellable && !activity.cancelling) {
                    return vec![Effect::Aera(AeraEffect::CancelActivity)];
                }
            }
            AeraAction::StopBackground => {
                if page.background {
                    return vec![Effect::Aera(AeraEffect::StopBackground)];
                }
            }
        }
        Vec::new()
    }

    pub(super) fn aera_text_type(&mut self, cap: Cap) -> Vec<Effect> {
        let Some(page) = self.state.aera.as_mut() else {
            return Vec::new();
        };
        let Some(editor) = page.text_editor.as_mut() else {
            return Vec::new();
        };
        match cap {
            Cap::Shift => {
                self.state.layer = if self.state.layer == Layer::Shifted { Layer::Letters } else { Layer::Shifted };
            }
            Cap::Show(layer) => self.state.layer = layer,
            Cap::Char(ch) => {
                let ch = if self.state.layer == Layer::Shifted {
                    self.state.layer = Layer::Letters;
                    ch.to_ascii_uppercase()
                } else {
                    ch
                };
                let mut candidate = editor.line.clone();
                candidate.insert(ch);
                if valid_aera_input(candidate.as_str(), editor.flags, editor.max_chars) {
                    editor.line = candidate;
                }
            }
            Cap::Space => {
                let mut candidate = editor.line.clone();
                candidate.insert(' ');
                if valid_aera_input(candidate.as_str(), editor.flags, editor.max_chars) {
                    editor.line = candidate;
                }
            }
            Cap::Backspace => { editor.line.backspace(); }
            Cap::Enter => {
                if editor.flags.multiline {
                    let mut candidate = editor.line.clone();
                    candidate.insert('\n');
                    if valid_aera_input(candidate.as_str(), editor.flags, editor.max_chars) {
                        editor.line = candidate;
                    }
                } else {
                    return self.aera_action(AeraAction::SubmitTextInput);
                }
            }
        }
        self.edits += 1;
        self.refresh();
        Vec::new()
    }

    pub(super) fn aera_line_target(&self) -> Option<LineTarget> {
        (self.screen() == Screen::Aera
            && self.state.aera.as_ref().is_some_and(|page| page.text_editor.is_some()))
            .then_some(LineTarget::AeraInput)
    }
}

fn parent_directory(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".into();
    }
    match trimmed.rfind('/') {
        Some(0) | None => "/".into(),
        Some(pos) => trimmed[..pos].into(),
    }
}
