#![cfg_attr(not(target_os = "android"), allow(dead_code))]
//! Canonical AERA Host API 2 wire protocol (1144-byte `SOCK_SEQPACKET` packets).
//! Matches `AERA-Recovery/android_bootable_recovery/aeraui/features/plugin_api/protocol.hpp`.

use anyhow::{Context, Result, ensure};
use skyward_ui::app::{AeraButtonStyle, AeraIcon, AeraInputFlags, AeraLayout, AeraTone};

pub const MAGIC: u32 = 0x4132_5049; // "A2PI"
pub const PROTOCOL_VERSION: u32 = 2;
pub const PACKET_SIZE: usize = 1144;
pub const TITLE_BYTES: usize = 96;
pub const TEXT_BYTES: usize = 1024;

pub const MAX_BUTTONS: usize = 12;
pub const MAX_METRICS: usize = 64;
pub const MAX_SECTIONS: usize = 16;
pub const MAX_TEXT_INPUTS: usize = 16;
pub const MAX_INPUT_CHARS: u32 = 255;
pub const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;
pub const PROGRESS_UNKNOWN: u32 = u32::MAX;

pub const FEATURE_METRICS: u32 = 1 << 0;
pub const FEATURE_BACK_NAVIGATION: u32 = 1 << 1;
pub const FEATURE_BACKGROUND: u32 = 1 << 2;
pub const FEATURE_ACTIVITIES: u32 = 1 << 3;
pub const FEATURE_RICH_PRESENTATION: u32 = 1 << 4;
pub const FEATURE_PACKAGE_REVIEW: u32 = 1 << 5;
pub const FEATURE_READABLE_PRESENTATION: u32 = 1 << 6;
#[allow(dead_code)]
pub const FEATURE_DESKTOP: u32 = 1 << 7;
#[allow(dead_code)]
pub const FEATURE_DESKTOP_RESOLUTION: u32 = 1 << 8;
pub const FEATURE_CLIPBOARD: u32 = 1 << 9;
pub const FEATURE_TEXT_INPUT: u32 = 1 << 10;
pub const FEATURE_FILE_PICKER: u32 = 1 << 11;

pub const FEATURE_REQUEST_MAGIC: u32 = 0xA2E2_0000;

/// Optional features supported by the Skyward Host API 2 runtime.
/// Desktop surface bits (7, 8) are intentionally omitted until a host landscape
/// desktop overlay is implemented; workers fall back cleanly when unadvertised.
pub const SUPPORTED_OPTIONAL_FEATURES: u32 = FEATURE_BACKGROUND
    | FEATURE_ACTIVITIES
    | FEATURE_RICH_PRESENTATION
    | FEATURE_PACKAGE_REVIEW
    | FEATURE_READABLE_PRESENTATION
    | FEATURE_CLIPBOARD
    | FEATURE_TEXT_INPUT
    | FEATURE_FILE_PICKER;

// Worker -> Host command kinds.
pub const KIND_HELLO: u32 = 1;
pub const KIND_BEGIN_PAGE: u32 = 2;
pub const KIND_ADD_BUTTON: u32 = 3;
pub const KIND_COMMIT_PAGE: u32 = 4;
pub const KIND_SET_STATUS: u32 = 5;
pub const KIND_REQUEST_OPERATION: u32 = 6;
pub const KIND_CLOSE: u32 = 7;
pub const KIND_ADD_SECTION: u32 = 8;
pub const KIND_ADD_METRIC: u32 = 9;
pub const KIND_UPDATE_METRIC: u32 = 10;
pub const KIND_SET_BACK_ACTION: u32 = 11;
pub const KIND_SET_BACKGROUND: u32 = 12;
pub const KIND_SET_ACTIVITY: u32 = 13;
pub const KIND_SET_ACTIVITY_STORAGE: u32 = 14;
pub const KIND_ADD_PROGRESS: u32 = 15;
pub const KIND_UPDATE_PROGRESS: u32 = 16;
pub const KIND_ADD_TILE: u32 = 17;
pub const KIND_SET_PAGE_LAYOUT: u32 = 18;
pub const KIND_SET_ACTIVITY_FILE: u32 = 19;
pub const KIND_REVIEW_PACKAGE: u32 = 20;
pub const KIND_OPEN_DESKTOP: u32 = 21;
pub const KIND_GET_CLIPBOARD: u32 = 22;
pub const KIND_SET_CLIPBOARD: u32 = 23;
pub const KIND_CLIPBOARD_CHUNK: u32 = 24;
pub const KIND_ADD_TEXT_INPUT: u32 = 25;
pub const KIND_UPDATE_TEXT_INPUT: u32 = 26;
pub const KIND_TEXT_INPUT_PLACEHOLDER: u32 = 27;
pub const KIND_PICK_FILE: u32 = 28;

// Host -> Worker command kinds.
pub const KIND_HELLO_ACK: u32 = 64;
pub const KIND_ACTION: u32 = 65;
pub const KIND_LIFECYCLE: u32 = 66;
pub const KIND_OPERATION_RESULT: u32 = 67;
pub const KIND_BACKGROUND_RESULT: u32 = 68;
pub const KIND_ACTIVITY_CANCEL: u32 = 69;
pub const KIND_ACTIVITY_RESULT: u32 = 70;
pub const KIND_ACTIVITY_FILE_RESULT: u32 = 71;
pub const KIND_DESKTOP_READY: u32 = 72;
pub const KIND_CLIPBOARD_RESULT: u32 = 73;
pub const KIND_TEXT_INPUT_RESULT: u32 = 74;
pub const KIND_FILE_PICKER_RESULT: u32 = 75;

// Lifecycle values.
pub const LIFECYCLE_RESUME: u32 = 1;
pub const LIFECYCLE_PAUSE: u32 = 2;
pub const LIFECYCLE_STOP: u32 = 3;

// Button & metric flags.
pub const FLAG_PRIMARY: u32 = 1 << 0;
pub const FLAG_DESTRUCTIVE: u32 = 1 << 1;
pub const FLAG_DISABLED: u32 = 1 << 2;
pub const FLAG_METRIC_GOOD: u32 = 1 << 8;
pub const FLAG_METRIC_WARNING: u32 = 1 << 9;
pub const FLAG_METRIC_CRITICAL: u32 = 1 << 10;
pub const FLAG_METRIC_ACCENT: u32 = 1 << 11;

// Activity flags.
pub const ACTIVITY_ACTIVE: u32 = 1 << 0;
pub const ACTIVITY_CANCELLABLE: u32 = 1 << 1;
pub const ACTIVITY_COMPLETE: u32 = 1 << 2;
pub const ACTIVITY_FAILED: u32 = 1 << 3;

// Clipboard flags.
pub const CLIPBOARD_CONTINUE: u32 = 1;
pub const CLIPBOARD_READY: u32 = 1 << 0;
pub const CLIPBOARD_MORE: u32 = 1 << 1;
pub const CLIPBOARD_COMPLETE: u32 = 1 << 2;
pub const CLIPBOARD_ERROR: u32 = 1 << 3;

// Text input flags.
pub const INPUT_PASSWORD: u32 = 1 << 0;
pub const INPUT_NUMBER: u32 = 1 << 1;
pub const INPUT_MULTILINE: u32 = 1 << 2;
pub const INPUT_DISABLED: u32 = 1 << 3;
pub const INPUT_SUBMITTED: u32 = 1 << 0;
pub const INPUT_CANCELLED: u32 = 1 << 1;
pub const INPUT_ERROR: u32 = 1 << 2;

// File picker result flags.
pub const FILE_SELECTED: u32 = 1 << 0;
pub const FILE_CANCELLED: u32 = 1 << 1;
pub const FILE_ERROR: u32 = 1 << 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Operation {
    BackupSettings = 1,
    RestoreSettings = 2,
    BackupAndroidSettings = 3,
    RestoreAndroidSettings = 4,
    StartMirror = 5,
    StopMirror = 6,
    StartWifiMirror = 7,
}

impl Operation {
    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::BackupSettings),
            2 => Some(Self::RestoreSettings),
            3 => Some(Self::BackupAndroidSettings),
            4 => Some(Self::RestoreAndroidSettings),
            5 => Some(Self::StartMirror),
            6 => Some(Self::StopMirror),
            7 => Some(Self::StartWifiMirror),
            _ => None,
        }
    }

    pub fn required_permission(self) -> &'static str {
        match self {
            Self::BackupSettings => "settings-backup",
            Self::RestoreSettings => "settings-restore",
            Self::BackupAndroidSettings => "android-settings-backup",
            Self::RestoreAndroidSettings => "android-settings-restore",
            Self::StartMirror | Self::StopMirror | Self::StartWifiMirror => "screen-mirror",
        }
    }

    pub fn destructive(self) -> bool {
        matches!(self, Self::RestoreSettings | Self::RestoreAndroidSettings)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawPacket {
    pub kind: u32,
    pub request_id: u32,
    pub value: u32,
    pub flags: u32,
    pub title: Vec<u8>,
    pub text: Vec<u8>,
}

impl RawPacket {
    pub fn decode_worker(bytes: &[u8; PACKET_SIZE]) -> Result<Self> {
        let [magic, version, kind, request_id, value, flags] = words(bytes);
        ensure!(magic == MAGIC && version == PROTOCOL_VERSION, "invalid AERA packet header");
        ensure!((KIND_HELLO..=KIND_PICK_FILE).contains(&kind), "unknown AERA command");
        let title = cstr_bytes(&bytes[24..24 + TITLE_BYTES])?.to_vec();
        let text = cstr_bytes(&bytes[24 + TITLE_BYTES..])?.to_vec();
        Ok(Self { kind, request_id, value, flags, title, text })
    }

    pub fn title_text(&self) -> Result<String> {
        sanitize_label(&self.title)
    }

    pub fn body_text(&self) -> Result<String> {
        sanitize_label(&self.text)
    }

    pub fn raw_text_str(&self) -> Result<&str> {
        std::str::from_utf8(&self.text).context("AERA text is not valid UTF-8")
    }
}

pub fn encode_host_bytes(
    kind: u32,
    request_id: u32,
    value: u32,
    flags: u32,
    title: &[u8],
    text: &[u8],
) -> [u8; PACKET_SIZE] {
    let mut bytes = [0_u8; PACKET_SIZE];
    for (part, word) in bytes[..24]
        .chunks_exact_mut(4)
        .zip([MAGIC, PROTOCOL_VERSION, kind, request_id, value, flags])
    {
        part.copy_from_slice(&word.to_le_bytes());
    }
    let title_len = title.len().min(TITLE_BYTES - 1);
    bytes[24..24 + title_len].copy_from_slice(&title[..title_len]);
    let text_len = text.len().min(TEXT_BYTES - 1);
    bytes[120..120 + text_len].copy_from_slice(&text[..text_len]);
    bytes
}

pub fn encode_host(
    kind: u32,
    request_id: u32,
    value: u32,
    flags: u32,
    title: &str,
    text: &str,
) -> [u8; PACKET_SIZE] {
    encode_host_bytes(
        kind,
        request_id,
        value,
        flags,
        truncate_utf8(title, TITLE_BYTES - 1).as_bytes(),
        truncate_utf8(text, TEXT_BYTES - 1).as_bytes(),
    )
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub fn words(bytes: &[u8; PACKET_SIZE]) -> [u32; 6] {
    std::array::from_fn(|index| u32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap()))
}

fn cstr_bytes(bytes: &[u8]) -> Result<&[u8]> {
    let end = bytes.iter().position(|&b| b == 0).context("unterminated AERA text")?;
    Ok(&bytes[..end])
}

fn sanitize_label(bytes: &[u8]) -> Result<String> {
    let text = std::str::from_utf8(bytes).context("invalid UTF-8 in AERA text")?;
    Ok(text.chars().filter(|ch| !ch.is_control() || *ch == '\n').collect())
}

pub fn negotiate_features(hello_request_id: u32) -> u32 {
    let base = FEATURE_METRICS | FEATURE_BACK_NAVIGATION;
    if (hello_request_id & 0xFFFF_0000) == FEATURE_REQUEST_MAGIC {
        base | (hello_request_id & SUPPORTED_OPTIONAL_FEATURES)
    } else {
        base
    }
}

pub fn parse_button_flags(flags: u32) -> Option<(AeraButtonStyle, bool)> {
    const MASK: u32 = FLAG_PRIMARY | FLAG_DESTRUCTIVE | FLAG_DISABLED;
    if (flags & !MASK) != 0 {
        return None;
    }
    let style = if (flags & FLAG_DESTRUCTIVE) != 0 {
        AeraButtonStyle::Destructive
    } else if (flags & FLAG_PRIMARY) != 0 {
        AeraButtonStyle::Primary
    } else {
        AeraButtonStyle::Normal
    };
    Some((style, (flags & FLAG_DISABLED) != 0))
}

pub fn parse_metric_tone(flags: u32) -> Option<AeraTone> {
    const MASK: u32 = FLAG_METRIC_GOOD | FLAG_METRIC_WARNING | FLAG_METRIC_CRITICAL | FLAG_METRIC_ACCENT;
    if (flags & !MASK) != 0 {
        return None;
    }
    let tone = flags & MASK;
    if tone != 0 && (tone & (tone - 1)) != 0 {
        return None;
    }
    Some(match tone {
        FLAG_METRIC_GOOD => AeraTone::Good,
        FLAG_METRIC_WARNING => AeraTone::Warning,
        FLAG_METRIC_CRITICAL => AeraTone::Critical,
        FLAG_METRIC_ACCENT => AeraTone::Accent,
        _ => AeraTone::Normal,
    })
}

pub fn parse_icon(value: u32) -> Option<AeraIcon> {
    Some(match value {
        0 => AeraIcon::Default,
        1 => AeraIcon::Home,
        2 => AeraIcon::Back,
        3 => AeraIcon::Download,
        4 => AeraIcon::Folder,
        5 => AeraIcon::Refresh,
        6 => AeraIcon::Info,
        7 => AeraIcon::Network,
        8 => AeraIcon::Storage,
        9 => AeraIcon::Image,
        10 => AeraIcon::Settings,
        11 => AeraIcon::Stop,
        _ => return None,
    })
}

pub fn parse_layout(value: u32, readable_supported: bool) -> Option<AeraLayout> {
    match value {
        1 => Some(AeraLayout::List),
        2 => Some(AeraLayout::Grid),
        3 if readable_supported => Some(AeraLayout::ReadableList),
        4 if readable_supported => Some(AeraLayout::ReadableGrid),
        _ => None,
    }
}

pub fn parse_input_flags(flags: u32) -> Option<AeraInputFlags> {
    const MASK: u32 = INPUT_PASSWORD | INPUT_NUMBER | INPUT_MULTILINE | INPUT_DISABLED;
    if (flags & !MASK) != 0 {
        return None;
    }
    if (flags & INPUT_MULTILINE) != 0 && (flags & (INPUT_PASSWORD | INPUT_NUMBER)) != 0 {
        return None;
    }
    Some(AeraInputFlags {
        password: (flags & INPUT_PASSWORD) != 0,
        number: (flags & INPUT_NUMBER) != 0,
        multiline: (flags & INPUT_MULTILINE) != 0,
        disabled: (flags & INPUT_DISABLED) != 0,
    })
}

pub fn valid_input_text(text: &str, flags: AeraInputFlags, max_chars: u32) -> bool {
    if max_chars == 0 || max_chars > MAX_INPUT_CHARS || text.len() > TEXT_BYTES - 1 {
        return false;
    }
    if text.chars().count() as u32 > max_chars {
        return false;
    }
    for ch in text.chars() {
        let code = ch as u32;
        if ch == '\0' || code == 0x7f {
            return false;
        }
        if code < 0x20 && !(ch == '\n' && flags.multiline) {
            return false;
        }
        if flags.number && !matches!(ch, '0'..='9' | '.' | '-') {
            return false;
        }
    }
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePickerRequest {
    pub request_id: u32,
    pub folders: bool,
    pub directory: String,
    pub extensions: Vec<String>,
}

pub fn parse_file_picker_request(packet: &RawPacket) -> Result<FilePickerRequest, &'static str> {
    if packet.kind != KIND_PICK_FILE || packet.request_id == 0 || packet.value > 1 || packet.flags != 0 {
        return Err("Invalid file selection request.");
    }
    let folders = packet.value == 1;
    let directory = std::str::from_utf8(&packet.text).map_err(|_| "The starting folder must be valid UTF-8.")?;
    if (!directory.is_empty() && !directory.starts_with('/'))
        || directory.bytes().any(|b| b < 32 || b == 127)
    {
        return Err("The starting folder must be an absolute path.");
    }
    let filters = std::str::from_utf8(&packet.title).map_err(|_| "Invalid file extension filter.")?;
    if folders && !filters.is_empty() {
        return Err("Folder selection cannot have file filters.");
    }
    let mut extensions = Vec::new();
    if !filters.is_empty() {
        for raw in filters.split(',') {
            if raw.len() < 2
                || !raw.starts_with('.')
                || raw.len() > 32
                || extensions.len() >= 16
                || !raw.bytes().skip(1).all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
                })
            {
                return Err("Invalid file extension filter.");
            }
            extensions.push(raw.to_ascii_lowercase());
        }
    }
    Ok(FilePickerRequest {
        request_id: packet.request_id,
        folders,
        directory: directory.to_owned(),
        extensions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_negotiation_preserves_legacy_and_opts_into_supported() {
        // Legacy worker without magic receives exact flags 3.
        assert_eq!(negotiate_features(0), FEATURE_METRICS | FEATURE_BACK_NAVIGATION);
        assert_eq!(negotiate_features(42), FEATURE_METRICS | FEATURE_BACK_NAVIGATION);
        // Requesting all bits masks out unimplemented desktop bits (7, 8).
        let requested = FEATURE_REQUEST_MAGIC | 0xFFFF;
        let negotiated = negotiate_features(requested);
        assert_eq!(
            negotiated,
            FEATURE_METRICS | FEATURE_BACK_NAVIGATION | SUPPORTED_OPTIONAL_FEATURES
        );
        assert_eq!(negotiated & FEATURE_DESKTOP, 0);
        assert_eq!(negotiated & FEATURE_DESKTOP_RESOLUTION, 0);
        assert_ne!(negotiated & FEATURE_CLIPBOARD, 0);
        assert_ne!(negotiated & FEATURE_TEXT_INPUT, 0);
        assert_ne!(negotiated & FEATURE_FILE_PICKER, 0);
    }

    #[test]
    fn file_picker_parser_matches_aera_rules() {
        let make = |id, val, flags, title: &str, text: &str| RawPacket {
            kind: KIND_PICK_FILE,
            request_id: id,
            value: val,
            flags,
            title: title.as_bytes().to_vec(),
            text: text.as_bytes().to_vec(),
        };
        let req = parse_file_picker_request(&make(5, 0, 0, ".ZIP,.Img", "/sdcard/Download")).unwrap();
        assert!(!req.folders);
        assert_eq!(req.extensions, vec![".zip", ".img"]);
        assert_eq!(req.directory, "/sdcard/Download");
        // Folder selection forbids extension filters.
        assert!(parse_file_picker_request(&make(5, 1, 0, ".zip", "/sdcard")).is_err());
        assert!(parse_file_picker_request(&make(5, 1, 0, "", "/sdcard")).is_ok());
        // Relative paths and trailing commas rejected.
        assert!(parse_file_picker_request(&make(5, 0, 0, "", "relative/path")).is_err());
        assert!(parse_file_picker_request(&make(5, 0, 0, ".zip,", "/sdcard")).is_err());
    }

    #[test]
    fn input_validation_enforces_modes_and_bounds() {
        assert!(parse_input_flags(INPUT_MULTILINE | INPUT_PASSWORD).is_none());
        assert!(parse_input_flags(INPUT_MULTILINE | INPUT_NUMBER).is_none());
        let num = parse_input_flags(INPUT_NUMBER).unwrap();
        assert!(valid_input_text("-42.5", num, 10));
        assert!(!valid_input_text("12a", num, 10));
        let multi = parse_input_flags(INPUT_MULTILINE).unwrap();
        assert!(valid_input_text("a\nb", multi, 10));
        assert!(!valid_input_text("a\tb", multi, 10));
    }
}
