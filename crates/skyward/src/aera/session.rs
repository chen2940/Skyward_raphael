#![cfg_attr(not(target_os = "android"), allow(dead_code))]
//! Host API 2 worker process session and multi-runtime background pool.
//! Matches `AERA-Recovery/android_bootable_recovery/aeraui/features/plugin_api/`
//! and `generic_plugin_scene.cpp`.

use super::{
    Plugin,
    activity::{ActivityRegistry, is_reviewable_package},
    clipboard::{ClipboardTransfer, SharedClipboard},
    file_picker,
    operations,
    protocol::{
        self, FEATURE_ACTIVITIES, FEATURE_BACKGROUND, FEATURE_CLIPBOARD, FEATURE_FILE_PICKER,
        FEATURE_PACKAGE_REVIEW, FEATURE_READABLE_PRESENTATION, FEATURE_RICH_PRESENTATION,
        FEATURE_TEXT_INPUT, FILE_CANCELLED, FILE_ERROR, FILE_SELECTED, INPUT_CANCELLED,
        INPUT_ERROR, INPUT_SUBMITTED, KIND_ACTION, KIND_ACTIVITY_CANCEL, KIND_ACTIVITY_FILE_RESULT,
        KIND_ACTIVITY_RESULT, KIND_ADD_BUTTON, KIND_ADD_METRIC, KIND_ADD_PROGRESS,
        KIND_ADD_SECTION, KIND_ADD_TEXT_INPUT, KIND_ADD_TILE, KIND_BACKGROUND_RESULT,
        KIND_BEGIN_PAGE, KIND_CLIPBOARD_CHUNK, KIND_CLOSE, KIND_COMMIT_PAGE, KIND_DESKTOP_READY,
        KIND_FILE_PICKER_RESULT, KIND_GET_CLIPBOARD, KIND_HELLO, KIND_HELLO_ACK, KIND_LIFECYCLE,
        KIND_OPEN_DESKTOP, KIND_OPERATION_RESULT, KIND_PICK_FILE, KIND_REQUEST_OPERATION,
        KIND_REVIEW_PACKAGE, KIND_SET_ACTIVITY, KIND_SET_ACTIVITY_FILE, KIND_SET_ACTIVITY_STORAGE,
        KIND_SET_BACK_ACTION, KIND_SET_BACKGROUND, KIND_SET_CLIPBOARD, KIND_SET_PAGE_LAYOUT,
        KIND_SET_STATUS, KIND_TEXT_INPUT_PLACEHOLDER, KIND_TEXT_INPUT_RESULT, KIND_UPDATE_METRIC,
        KIND_UPDATE_PROGRESS, KIND_UPDATE_TEXT_INPUT, LIFECYCLE_PAUSE, LIFECYCLE_RESUME,
        LIFECYCLE_STOP, MAX_BUTTONS, MAX_INPUT_CHARS, MAX_METRICS, MAX_SECTIONS, MAX_TEXT_INPUTS,
        Operation, PACKET_SIZE, PROTOCOL_VERSION, RawPacket, FilePickerRequest,
    },
};
use anyhow::{Context, Result, bail, ensure};
use skyward_ui::{
    Lang,
    app::{AeraButton, AeraIcon, AeraLayout, AeraPage, AeraRow},
};
use std::{
    collections::BTreeMap,
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const OPERATION_TIMEOUT: Duration = Duration::from_secs(60);
const RATE_WINDOW: Duration = Duration::from_secs(1);
const MAX_MESSAGES: u32 = 512;
const MAX_BACKGROUND_SESSIONS: usize = 4;

#[derive(Debug, Default)]
pub struct SessionUpdate {
    pub page: Option<AeraPage>,
    pub exited: bool,
    pub open_file_picker: Option<FilePickerRequest>,
    pub close_file_picker: bool,
    pub close_text_editor: bool,
    pub review_package: Option<String>,
}

pub struct Session {
    plugin: Plugin,
    channel: OwnedFd,
    child: Child,
    _root: tempfile::TempDir,
    started: Instant,
    rate: (Instant, u32),
    owns_group: bool,
    connected: bool,
    features: u32,
    attached: bool,
    background: bool,
    pending: Option<AeraPage>,
    visible: AeraPage,
    pending_operation: Option<(u32, Operation, Instant)>,
    pending_file_picker: Option<FilePickerRequest>,
    clipboard: ClipboardTransfer,
    activity_id: u32,
    activity_storage: String,
}

impl Session {
    #[cfg(target_os = "android")]
    pub fn start(mut package: super::Package, locale: &str) -> Result<Self> {
        ensure!(package.plugin.kind == super::Kind::Ui, "not an AERA Host API 2 worker");
        ensure!(unsafe { libc::geteuid() } == 0, "AERA needs the Recovery root account");
        let root = tempfile::Builder::new().prefix("aera-p2-").tempdir_in("/tmp")?;
        let program = package.stage(root.path())?;
        let loader = root.path().join("lib/ld-musl-aarch64.so.1");
        let loader_present = match std::fs::symlink_metadata(&loader) {
            Ok(meta) => {
                use std::os::unix::fs::MetadataExt;
                ensure!(
                    meta.is_file() && meta.uid() == 0 && meta.mode() & 0o111 != 0,
                    "invalid packaged AERA loader"
                );
                true
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        let runtime = root.path().to_owned();
        let setup = |command: &mut Command| {
            command
                .env_clear()
                .env(
                    "PATH",
                    format!(
                        "{}/usr/bin:/system/bin:/system/xbin:/vendor/bin:/vendor/xbin:/sbin",
                        runtime.display()
                    ),
                )
                .env("HOME", "/tmp")
                .env("TMPDIR", "/tmp")
                .env("AERA_PLUGIN_FD", "4")
                .env("AERA_HOST_API", "2")
                .env("AERA_PLUGIN_ROOT", &runtime)
                .env("AERA_LOCALE", locale)
                .env("LANG", format!("{locale}.UTF-8"))
                .env("XDG_DATA_DIRS", runtime.join("usr/share"))
                .current_dir(&runtime)
                .arg("--aera-host-api=2");
        };
        let mut command = Command::new(&program);
        setup(&mut command);
        let fallback = loader_present.then(|| {
            let mut command = Command::new(loader);
            command
                .arg("--library-path")
                .arg(format!("{0}/usr/lib:{0}/lib", runtime.display()))
                .arg(program);
            setup(&mut command);
            command
        });
        Self::launch(command, fallback, root, package.plugin)
    }

    fn launch(
        mut command: Command,
        fallback: Option<Command>,
        root: tempfile::TempDir,
        plugin: Plugin,
    ) -> Result<Self> {
        let descriptor_limit = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
        ensure!((10..=1_048_576).contains(&descriptor_limit), "unsupported descriptor limit");
        let mut pair = [-1; 2];
        if unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
                0,
                pair.as_mut_ptr(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error().into());
        }
        let (host, worker) = unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) };
        let inherited = unsafe { libc::fcntl(worker.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10) };
        if inherited < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let inherited = unsafe { OwnedFd::from_raw_fd(inherited) };
        let source = inherited.as_raw_fd();
        let spawn = |command: &mut Command| {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0);
            unsafe {
                command.pre_exec(move || {
                    if libc::dup2(source, 4) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::fcntl(3, libc::F_SETFD, libc::FD_CLOEXEC) < 0
                        && io::Error::last_os_error().raw_os_error() != Some(libc::EBADF)
                    {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::syscall(libc::SYS_close_range, 5_u32, u32::MAX, 4_u32) != 0 {
                        for fd in 5..descriptor_limit as RawFd {
                            if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0
                                && io::Error::last_os_error().raw_os_error() != Some(libc::EBADF)
                            {
                                return Err(io::Error::last_os_error());
                            }
                        }
                    }
                    Ok(())
                });
            }
            command.spawn()
        };
        let child = match (spawn(&mut command), fallback) {
            (Err(error), Some(mut fallback)) if error.raw_os_error() == Some(libc::ENOENT) => {
                spawn(&mut fallback)
            }
            (result, _) => result,
        }
        .context("start AERA worker (runtime must be executable in this recovery)")?;
        drop(worker);
        drop(inherited);
        let started = Instant::now();
        let visible = AeraPage {
            plugin_id: plugin.id.clone(),
            title: plugin.name.clone(),
            ..Default::default()
        };
        Ok(Self {
            plugin,
            channel: host,
            child,
            _root: root,
            started,
            rate: (started, 0),
            owns_group: true,
            connected: false,
            features: 0,
            attached: true,
            background: false,
            pending: None,
            visible,
            pending_operation: None,
            pending_file_picker: None,
            clipboard: ClipboardTransfer::default(),
            activity_id: 0,
            activity_storage: String::new(),
        })
    }

    pub fn fd(&self) -> RawFd {
        self.channel.as_raw_fd()
    }

    pub fn plugin(&self) -> &Plugin {
        &self.plugin
    }

    pub fn is_background(&self) -> bool {
        self.background
    }

    pub fn supports(&self, mask: u32) -> bool {
        (self.features & mask) == mask
    }

    pub fn page(&self) -> AeraPage {
        self.visible.clone()
    }

    pub fn pending_operation(&self) -> Option<(u32, Operation)> {
        self.pending_operation.map(|(id, op, _)| (id, op))
    }

    fn send_raw(&self, bytes: &[u8; PACKET_SIZE]) -> Result<()> {
        let count = unsafe {
            libc::send(
                self.fd(),
                bytes.as_ptr().cast(),
                bytes.len(),
                libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
            )
        };
        if count < 0 {
            return Err(io::Error::last_os_error().into());
        }
        ensure!(count as usize == PACKET_SIZE, "short AERA response");
        Ok(())
    }

    fn send(&self, kind: u32, request: u32, value: u32, flags: u32, title: &str, text: &str) -> Result<()> {
        let bytes = protocol::encode_host(kind, request, value, flags, title, text);
        self.send_raw(&bytes)
    }

    pub fn action(&self, id: u32) -> Result<()> {
        ensure!(
            self.connected
                && self
                    .visible
                    .buttons
                    .iter()
                    .any(|button| button.id == id && !button.disabled),
            "unknown AERA action"
        );
        self.send(KIND_ACTION, id, 0, 0, "", "")
    }

    pub fn attach(&mut self) -> Result<AeraPage> {
        self.attached = true;
        if self.connected {
            let _ = self.send(KIND_LIFECYCLE, 0, LIFECYCLE_RESUME, 0, "", "");
        }
        Ok(self.visible.clone())
    }

    pub fn detach(&mut self) {
        self.attached = false;
        self.clipboard.reset();
        if let Some(picker) = self.pending_file_picker.take() {
            let _ = self.send(KIND_FILE_PICKER_RESULT, picker.request_id, 0, FILE_CANCELLED, "", "");
        }
        if let Some((request_id, _, _)) = self.pending_operation.take() {
            self.visible.pending_operation = None;
            let _ = self.send(
                KIND_OPERATION_RESULT,
                request_id,
                0,
                0,
                "",
                "Plugin view closed before approval.",
            );
        }
        if self.connected && self.background {
            let _ = self.send(KIND_LIFECYCLE, 0, LIFECYCLE_PAUSE, 0, "", "");
        }
    }

    pub fn submit_text_input(&mut self, field_id: u32, value: String) -> Result<()> {
        ensure!(self.connected && self.supports(FEATURE_TEXT_INPUT), "text input unavailable");
        let found = self.visible.rows.iter_mut().find_map(|row| match row {
            AeraRow::TextInput { id, value: stored, flags, max_chars, .. } if *id == field_id => {
                Some((stored, *flags, *max_chars))
            }
            _ => None,
        });
        let Some((stored, flags, max_chars)) = found else {
            return self.send(KIND_TEXT_INPUT_RESULT, field_id, 0, INPUT_ERROR, "", "Unknown text input field.");
        };
        if !protocol::valid_input_text(&value, flags, max_chars) {
            return self.send(KIND_TEXT_INPUT_RESULT, field_id, 0, INPUT_ERROR, "", "Invalid text input.");
        }
        let chars = value.chars().count() as u32;
        *stored = value.clone();
        self.send(KIND_TEXT_INPUT_RESULT, field_id, chars, INPUT_SUBMITTED, "", &value)
    }

    pub fn cancel_text_input(&self, field_id: u32) -> Result<()> {
        if !self.connected || !self.supports(FEATURE_TEXT_INPUT) {
            return Ok(());
        }
        self.send(KIND_TEXT_INPUT_RESULT, field_id, 0, INPUT_CANCELLED, "", "")
    }

    pub fn finish_operation(&mut self, request_id: u32, success: bool, message: &str) -> Result<Option<AeraPage>> {
        if !self.pending_operation.as_ref().is_some_and(|(id, _, _)| *id == request_id) {
            return Ok(None);
        }
        self.pending_operation = None;
        self.visible.pending_operation = None;
        self.visible.status = message.to_owned();
        self.send(KIND_OPERATION_RESULT, request_id, u32::from(success), 0, "", message)?;
        Ok(Some(self.visible.clone()))
    }

    pub fn select_file_picker(&mut self, request_id: u32, path: &str) -> Result<()> {
        let Some(picker) = self.pending_file_picker.take() else {
            return Ok(());
        };
        if picker.request_id != request_id {
            self.pending_file_picker = Some(picker);
            return Ok(());
        }
        match file_picker::validate_selection(path, picker.folders, &picker.extensions) {
            Ok(()) => self.send(KIND_FILE_PICKER_RESULT, request_id, 0, FILE_SELECTED, "", path),
            Err(reason) => self.send(KIND_FILE_PICKER_RESULT, request_id, 0, FILE_ERROR, "", reason),
        }
    }

    pub fn cancel_file_picker(&mut self, request_id: u32) -> Result<()> {
        if self.pending_file_picker.as_ref().is_some_and(|p| p.request_id == request_id) {
            self.pending_file_picker = None;
            return self.send(KIND_FILE_PICKER_RESULT, request_id, 0, FILE_CANCELLED, "", "");
        }
        Ok(())
    }

    pub fn cancel_activity(&mut self, activities: &mut ActivityRegistry) -> Result<bool> {
        let Some(activity_id) = activities.mark_cancelling(&self.plugin.id) else {
            return Ok(false);
        };
        self.send(KIND_ACTIVITY_CANCEL, activity_id, 0, 0, "", "")?;
        if let Some(record) = activities.get(&self.plugin.id) {
            self.visible.activity = Some(record.to_ui());
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        lang: Lang,
        clipboard: &mut SharedClipboard,
        activities: &mut ActivityRegistry,
        background_count: usize,
        host_storage_busy: bool,
        editing_field: Option<u32>,
        ui_modal_open: bool,
    ) -> Result<SessionUpdate> {
        let mut out = SessionUpdate::default();
        let now = Instant::now();
        ensure!(
            self.connected || now.duration_since(self.started) < HELLO_TIMEOUT,
            "AERA handshake timed out"
        );
        if let Some((request_id, _, started)) = self.pending_operation
            && now.duration_since(started) > OPERATION_TIMEOUT
        {
            self.pending_operation = None;
            self.visible.pending_operation = None;
            self.visible.status = "Host operation approval timed out.".into();
            let _ = self.send(
                KIND_OPERATION_RESULT,
                request_id,
                0,
                0,
                "",
                "Host operation approval timed out.",
            );
            out.page = Some(self.visible.clone());
        }

        if now.duration_since(self.rate.0) >= RATE_WINDOW {
            self.rate = (now, 0);
        }
        let mut changed = false;
        for _ in 0..64 {
            let mut bytes = [0; PACKET_SIZE];
            let count = unsafe {
                libc::recv(
                    self.fd(),
                    bytes.as_mut_ptr().cast(),
                    bytes.len(),
                    libc::MSG_DONTWAIT | libc::MSG_TRUNC,
                )
            };
            if count < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error.into());
            }
            if count == 0 {
                out.exited = true;
                return Ok(out);
            }
            self.rate.1 += 1;
            ensure!(self.rate.1 <= MAX_MESSAGES, "AERA message rate exceeded");
            ensure!(count as usize == PACKET_SIZE, "invalid AERA packet size");
            let packet = RawPacket::decode_worker(&bytes)?;
            if !self.connected {
                ensure!(
                    packet.kind == KIND_HELLO
                        && packet.value >= 1
                        && packet.value <= packet.flags
                        && packet.value <= PROTOCOL_VERSION
                        && packet.flags >= PROTOCOL_VERSION,
                    "AERA worker did not negotiate protocol 2"
                );
                self.features = protocol::negotiate_features(packet.request_id);
                self.send(KIND_HELLO_ACK, 0, PROTOCOL_VERSION, self.features, "", "")?;
                self.send(KIND_LIFECYCLE, 0, LIFECYCLE_RESUME, 0, "", "")?;
                self.connected = true;
                continue;
            }
            ensure!(packet.kind != KIND_HELLO, "AERA worker repeated handshake");

            match packet.kind {
                KIND_BEGIN_PAGE => {
                    if let Some(picker) = self.pending_file_picker.take() {
                        let _ = self.send(KIND_FILE_PICKER_RESULT, picker.request_id, 0, FILE_CANCELLED, "", "");
                        out.close_file_picker = true;
                    }
                    if let Some(field) = editing_field {
                        let _ = self.send(KIND_TEXT_INPUT_RESULT, field, 0, INPUT_CANCELLED, "", "");
                        out.close_text_editor = true;
                    }
                    self.pending = Some(AeraPage {
                        plugin_id: self.plugin.id.clone(),
                        title: packet.title_text()?,
                        body: packet.body_text()?,
                        layout: AeraLayout::List,
                        background: self.background,
                        activity: self.visible.activity.clone(),
                        ..Default::default()
                    });
                }
                KIND_ADD_TILE | KIND_ADD_BUTTON => {
                    let is_tile = packet.kind == KIND_ADD_TILE;
                    if is_tile {
                        ensure!(self.supports(FEATURE_RICH_PRESENTATION), "AERA tiles not negotiated");
                    }
                    let icon = if is_tile {
                        protocol::parse_icon(packet.value).context("invalid AERA tile icon")?
                    } else {
                        AeraIcon::Default
                    };
                    let (style, disabled) =
                        protocol::parse_button_flags(packet.flags).context("invalid AERA button flags")?;
                    let title = packet.title_text()?;
                    let detail = packet.body_text()?;
                    let page = self.pending.as_mut().context("AERA button outside a page")?;
                    ensure!(
                        packet.request_id != 0
                            && !title.is_empty()
                            && page.buttons.len() < MAX_BUTTONS
                            && !page.buttons.iter().any(|b| b.id == packet.request_id),
                        "AERA button violates Host API limits"
                    );
                    page.buttons.push(AeraButton {
                        id: packet.request_id,
                        title,
                        detail,
                        style,
                        disabled,
                        icon,
                        tile: is_tile,
                    });
                }
                KIND_SET_PAGE_LAYOUT => {
                    ensure!(self.supports(FEATURE_RICH_PRESENTATION), "AERA layout not negotiated");
                    let readable = self.supports(FEATURE_READABLE_PRESENTATION);
                    let page = self.pending.as_mut().context("AERA layout outside a page")?;
                    ensure!(
                        packet.request_id == 0
                            && packet.flags == 0
                            && packet.title.is_empty()
                            && packet.text.is_empty(),
                        "invalid AERA page layout packet"
                    );
                    page.layout = protocol::parse_layout(packet.value, readable)
                        .context("unsupported AERA page layout")?;
                }
                KIND_ADD_SECTION => {
                    let title = packet.title_text()?;
                    let page = self.pending.as_mut().context("AERA section outside a page")?;
                    let sections = page.rows.iter().filter(|r| matches!(r, AeraRow::Section(_))).count();
                    ensure!(
                        !title.is_empty() && packet.flags == 0 && sections < MAX_SECTIONS,
                        "AERA section violates Host API limits"
                    );
                    page.rows.push(AeraRow::Section(title));
                }
                KIND_ADD_PROGRESS | KIND_ADD_METRIC => {
                    let is_progress = packet.kind == KIND_ADD_PROGRESS;
                    if is_progress {
                        ensure!(
                            self.supports(FEATURE_RICH_PRESENTATION) && packet.value <= 10_000,
                            "invalid AERA progress row"
                        );
                    }
                    let tone = protocol::parse_metric_tone(packet.flags)
                        .context("invalid AERA metric flags")?;
                    let title = packet.title_text()?;
                    let text = packet.body_text()?;
                    let page = self.pending.as_mut().context("AERA metric outside a page")?;
                    let non_sections = page
                        .rows
                        .iter()
                        .filter(|r| !matches!(r, AeraRow::Section(_)))
                        .count();
                    ensure!(
                        packet.request_id != 0
                            && !title.is_empty()
                            && non_sections < MAX_METRICS
                            && !row_id_exists(&page.rows, packet.request_id),
                        "AERA metric violates Host API limits"
                    );
                    if is_progress {
                        page.rows.push(AeraRow::Progress {
                            id: packet.request_id,
                            title,
                            detail: text,
                            progress: packet.value,
                            tone,
                        });
                    } else {
                        page.rows.push(AeraRow::Metric {
                            id: packet.request_id,
                            title,
                            value: text,
                            tone,
                        });
                    }
                }
                KIND_UPDATE_PROGRESS | KIND_UPDATE_METRIC => {
                    let is_progress = packet.kind == KIND_UPDATE_PROGRESS;
                    if is_progress {
                        ensure!(
                            self.supports(FEATURE_RICH_PRESENTATION) && packet.value <= 10_000,
                            "invalid AERA progress update"
                        );
                    }
                    ensure!(self.pending.is_none() && packet.request_id != 0, "invalid AERA metric update");
                    let tone = protocol::parse_metric_tone(packet.flags)
                        .context("invalid AERA metric update flags")?;
                    let text = packet.body_text()?;
                    let mut updated = false;
                    for row in &mut self.visible.rows {
                        match row {
                            AeraRow::Progress { id, detail, progress, tone: row_tone, .. }
                                if is_progress && *id == packet.request_id =>
                            {
                                *detail = text.clone();
                                *progress = packet.value;
                                *row_tone = tone;
                                updated = true;
                                break;
                            }
                            AeraRow::Metric { id, value, tone: row_tone, .. }
                                if !is_progress && *id == packet.request_id =>
                            {
                                *value = text.clone();
                                *row_tone = tone;
                                updated = true;
                                break;
                            }
                            _ => (),
                        }
                    }
                    ensure!(updated, "AERA update refers to unknown row");
                    changed = true;
                }
                KIND_ADD_TEXT_INPUT => {
                    ensure!(self.supports(FEATURE_TEXT_INPUT), "AERA text input not negotiated");
                    let page = self.pending.as_mut().context("AERA text input outside a page")?;
                    let max_chars = if packet.value == 0 { MAX_INPUT_CHARS } else { packet.value };
                    let flags = protocol::parse_input_flags(packet.flags)
                        .context("invalid AERA text input flags")?;
                    let title = packet.title_text()?;
                    let initial = packet.raw_text_str()?;
                    let input_count = page
                        .rows
                        .iter()
                        .filter(|r| matches!(r, AeraRow::TextInput { .. }))
                        .count();
                    let non_sections = page
                        .rows
                        .iter()
                        .filter(|r| !matches!(r, AeraRow::Section(_)))
                        .count();
                    ensure!(
                        packet.request_id != 0
                            && !title.is_empty()
                            && input_count < MAX_TEXT_INPUTS
                            && non_sections < MAX_METRICS
                            && !row_id_exists(&page.rows, packet.request_id)
                            && protocol::valid_input_text(initial, flags, max_chars),
                        "invalid AERA text input field"
                    );
                    page.rows.push(AeraRow::TextInput {
                        id: packet.request_id,
                        title,
                        value: initial.to_owned(),
                        placeholder: String::new(),
                        flags,
                        max_chars,
                    });
                }
                KIND_UPDATE_TEXT_INPUT | KIND_TEXT_INPUT_PLACEHOLDER => {
                    ensure!(self.supports(FEATURE_TEXT_INPUT), "AERA text input not negotiated");
                    ensure!(
                        packet.value == 0 && packet.flags == 0 && packet.title.is_empty(),
                        "invalid AERA text input update"
                    );
                    let is_placeholder = packet.kind == KIND_TEXT_INPUT_PLACEHOLDER;
                    let text = packet.raw_text_str()?;
                    let is_visible = self.pending.is_none();
                    let target_rows = if let Some(pending) = &mut self.pending {
                        &mut pending.rows
                    } else {
                        &mut self.visible.rows
                    };
                    let found = target_rows.iter_mut().find_map(|row| match row {
                        AeraRow::TextInput { id, value, placeholder, flags, max_chars, .. }
                            if *id == packet.request_id =>
                        {
                            Some((value, placeholder, *flags, *max_chars))
                        }
                        _ => None,
                    });
                    let Some((value, placeholder, flags, max_chars)) = found else {
                        bail!("unknown AERA text input field");
                    };
                    let valid = if is_placeholder {
                        protocol::valid_input_text(text, Default::default(), MAX_INPUT_CHARS)
                    } else {
                        protocol::valid_input_text(text, flags, max_chars)
                    };
                    ensure!(valid, "invalid AERA text input update content");
                    if is_visible && editing_field == Some(packet.request_id) {
                        self.send(
                            KIND_TEXT_INPUT_RESULT,
                            packet.request_id,
                            0,
                            INPUT_ERROR,
                            "",
                            "The user is editing this field.",
                        )?;
                        continue;
                    }
                    if is_placeholder {
                        *placeholder = text.to_owned();
                    } else {
                        *value = text.to_owned();
                    }
                    if is_visible {
                        changed = true;
                    }
                }
                KIND_SET_BACK_ACTION => {
                    ensure!(
                        packet.request_id != 0
                            && packet.value == 0
                            && packet.flags == 0
                            && packet.title.is_empty()
                            && packet.text.is_empty(),
                        "invalid AERA back action"
                    );
                    self.pending
                        .as_mut()
                        .context("AERA back action outside a page")?
                        .back_action = Some(packet.request_id);
                }
                KIND_COMMIT_PAGE => {
                    let mut page = self.pending.take().context("AERA commit without begin page")?;
                    ensure!(
                        page.back_action.is_none_or(|id| {
                            page.buttons.iter().any(|button| button.id == id && !button.disabled)
                        }),
                        "AERA back action must refer to an enabled button"
                    );
                    page.background = self.background;
                    page.activity = activities.get(&self.plugin.id).map(|a| a.to_ui());
                    page.pending_operation = self.visible.pending_operation.clone();
                    self.visible = page;
                    changed = true;
                }
                KIND_SET_STATUS => {
                    self.visible.status = packet.body_text()?;
                    changed = true;
                }
                KIND_REQUEST_OPERATION => {
                    if !self.attached {
                        self.send(
                            KIND_OPERATION_RESULT,
                            packet.request_id,
                            0,
                            0,
                            "",
                            "Open the plugin before requesting a recovery operation.",
                        )?;
                        continue;
                    }
                    let Some(op) = Operation::from_u32(packet.value).filter(|_| packet.request_id != 0) else {
                        self.send(
                            KIND_OPERATION_RESULT,
                            packet.request_id,
                            0,
                            0,
                            "",
                            "Unsupported host operation.",
                        )?;
                        continue;
                    };
                    if !operations::operation_allowed(&self.plugin, op) {
                        self.send(
                            KIND_OPERATION_RESULT,
                            packet.request_id,
                            0,
                            0,
                            "",
                            "Permission denied by the AERA host.",
                        )?;
                        continue;
                    }
                    if self.pending_operation.is_some() || ui_modal_open || editing_field.is_some() {
                        self.send(
                            KIND_OPERATION_RESULT,
                            packet.request_id,
                            0,
                            0,
                            "",
                            "Another host operation is waiting for approval.",
                        )?;
                        continue;
                    }
                    self.pending_operation = Some((packet.request_id, op, Instant::now()));
                    self.visible.pending_operation = Some(operations::prompt_for(packet.request_id, op, lang));
                    self.visible.status = lang
                        .among("等待您的确认", "等待您的確認", "Waiting for your approval")
                        .into();
                    changed = true;
                }
                KIND_SET_BACKGROUND => {
                    let allowed = self.supports(FEATURE_BACKGROUND)
                        && packet.value <= 1
                        && packet.flags == 0
                        && packet.title.is_empty()
                        && packet.text.is_empty()
                        && (packet.value == 0
                            || self.background
                            || background_count < MAX_BACKGROUND_SESSIONS);
                    if allowed {
                        self.background = packet.value != 0;
                        self.visible.background = self.background;
                        changed = true;
                    }
                    let enabled = u32::from(allowed && self.background);
                    let reason = if allowed {
                        ""
                    } else {
                        "Background plugin limit reached or invalid request"
                    };
                    self.send(KIND_BACKGROUND_RESULT, packet.request_id, enabled, 0, "", reason)?;
                }
                KIND_SET_ACTIVITY_STORAGE => {
                    let storage = packet.raw_text_str()?;
                    ensure!(
                        self.supports(FEATURE_ACTIVITIES)
                            && packet.request_id != 0
                            && packet.flags == 0
                            && packet.value == 0
                            && packet.title.is_empty()
                            && (storage.is_empty() || storage.starts_with('/'))
                            && !activities.plugin_active(&self.plugin.id),
                        "invalid AERA activity storage claim"
                    );
                    self.activity_id = packet.request_id;
                    self.activity_storage = storage.to_owned();
                }
                KIND_SET_ACTIVITY => {
                    ensure!(
                        self.supports(FEATURE_ACTIVITIES) && self.activity_id == packet.request_id,
                        "invalid AERA activity update"
                    );
                    match activities.set_activity(
                        &self.plugin.id,
                        &self.plugin.name,
                        &self.activity_storage,
                        &packet,
                        host_storage_busy,
                    ) {
                        Ok(starting) => {
                            if starting {
                                self.send(KIND_ACTIVITY_RESULT, packet.request_id, 1, 0, "", "")?;
                            }
                            self.visible.activity = activities.get(&self.plugin.id).map(|a| a.to_ui());
                            changed = true;
                        }
                        Err(reason) => {
                            self.send(KIND_ACTIVITY_RESULT, packet.request_id, 0, 0, "", reason)?;
                        }
                    }
                }
                KIND_SET_ACTIVITY_FILE => {
                    ensure!(self.supports(FEATURE_PACKAGE_REVIEW), "package review not negotiated");
                    let path = packet.raw_text_str().unwrap_or("");
                    let accepted = if packet.value == 0 && packet.flags == 0 && packet.title.is_empty() {
                        activities.set_activity_file(&self.plugin.id, packet.request_id, path)
                    } else {
                        Err("The downloaded ZIP is unavailable")
                    };
                    match accepted {
                        Ok(()) => {
                            self.send(KIND_ACTIVITY_FILE_RESULT, packet.request_id, 1, 0, "", "")?;
                            self.visible.activity = activities.get(&self.plugin.id).map(|a| a.to_ui());
                            changed = true;
                        }
                        Err(reason) => {
                            self.send(KIND_ACTIVITY_FILE_RESULT, packet.request_id, 0, 0, "", reason)?;
                        }
                    }
                }
                KIND_REVIEW_PACKAGE => {
                    ensure!(self.supports(FEATURE_PACKAGE_REVIEW), "package review not negotiated");
                    let path = packet.raw_text_str().unwrap_or("");
                    if self.attached
                        && self.pending_operation.is_none()
                        && !ui_modal_open
                        && editing_field.is_none()
                        && !activities.storage_busy()
                        && packet.value == 0
                        && packet.flags == 0
                        && packet.title.is_empty()
                        && is_reviewable_package(path)
                    {
                        out.review_package = Some(path.to_owned());
                    } else {
                        self.visible.status = "The downloaded ZIP is unavailable".into();
                        changed = true;
                    }
                }
                KIND_OPEN_DESKTOP => {
                    self.send(
                        KIND_DESKTOP_READY,
                        packet.request_id,
                        0,
                        0,
                        "",
                        "Desktop request unavailable or not permitted.",
                    )?;
                }
                KIND_GET_CLIPBOARD | KIND_SET_CLIPBOARD | KIND_CLIPBOARD_CHUNK => {
                    let allowed = self.supports(FEATURE_CLIPBOARD)
                        && self.attached
                        && self.pending_operation.is_none()
                        && !ui_modal_open;
                    let reply = self.clipboard.handle(&packet, allowed, clipboard);
                    self.send_raw(&reply)?;
                }
                KIND_PICK_FILE => {
                    let allowed = self.supports(FEATURE_FILE_PICKER)
                        && self.attached
                        && self.pending_file_picker.is_none()
                        && self.pending.is_none()
                        && self.pending_operation.is_none()
                        && editing_field.is_none()
                        && !ui_modal_open;
                    if !allowed {
                        self.send(
                            KIND_FILE_PICKER_RESULT,
                            packet.request_id,
                            0,
                            FILE_ERROR,
                            "",
                            "File selection is not available now.",
                        )?;
                        continue;
                    }
                    match protocol::parse_file_picker_request(&packet) {
                        Ok(req) => {
                            self.pending_file_picker = Some(req.clone());
                            out.open_file_picker = Some(req);
                        }
                        Err(reason) => {
                            self.send(
                                KIND_FILE_PICKER_RESULT,
                                packet.request_id,
                                0,
                                FILE_ERROR,
                                "",
                                reason,
                            )?;
                        }
                    }
                }
                KIND_CLOSE => {
                    out.exited = true;
                    return Ok(out);
                }
                _ => bail!("unknown AERA command"),
            }
        }
        if self.child_exited()? {
            out.exited = true;
        }
        if changed {
            out.page = Some(self.visible.clone());
        }
        Ok(out)
    }

    fn child_exited(&mut self) -> Result<bool> {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::waitid(
                libc::P_PID,
                self.child.id(),
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        } < 0
        {
            let error = io::Error::last_os_error();
            match error.raw_os_error() {
                Some(libc::ECHILD) => {
                    self.owns_group = false;
                    return Ok(true);
                }
                Some(libc::EINTR) => return Ok(false),
                _ => return Err(error.into()),
            }
        }
        Ok(unsafe { info.si_pid() } != 0)
    }
}

fn row_id_exists(rows: &[AeraRow], target: u32) -> bool {
    rows.iter().any(|row| match row {
        AeraRow::Section(_) => false,
        AeraRow::Metric { id, .. }
        | AeraRow::Progress { id, .. }
        | AeraRow::TextInput { id, .. } => *id == target,
    })
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.connected {
            let _ = self.send(KIND_LIFECYCLE, 0, LIFECYCLE_STOP, 0, "", "");
            let _ = self.send(KIND_CLOSE, 0, 0, 0, "", "");
        }
        let _ = self.child_exited();
        if self.owns_group {
            unsafe { libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL) };
            let _ = self.child.wait();
        }
    }
}

/// Manages the active Host API 2 session, up to 4 background-retained runtimes,
/// the shared clipboard, and the activity/storage-lease registry.
#[derive(Default)]
pub struct SessionPool {
    active_id: Option<String>,
    sessions: BTreeMap<String, Session>,
    pub clipboard: SharedClipboard,
    pub activities: ActivityRegistry,
}

#[cfg(target_os = "android")]
impl SessionPool {
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub fn has_active(&self) -> bool {
        self.active_id.as_ref().is_some_and(|id| self.sessions.contains_key(id))
    }

    pub fn active(&self) -> Option<&Session> {
        self.active_id.as_ref().and_then(|id| self.sessions.get(id))
    }

    pub fn active_mut(&mut self) -> Option<&mut Session> {
        let id = self.active_id.as_ref()?;
        self.sessions.get_mut(id)
    }

    pub fn poll_fds(&self) -> Vec<RawFd> {
        self.sessions.values().map(Session::fd).collect()
    }

    pub fn background_ids(&self) -> Vec<String> {
        self.sessions
            .iter()
            .filter(|(_, session)| session.is_background())
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn storage_busy(&self) -> bool {
        self.activities.storage_busy()
    }

    pub fn open_or_resume(&mut self, package: super::Package, locale: &str) -> Result<AeraPage> {
        let id = package.plugin.id.clone();
        self.detach_active();
        if let Some(existing) = self.sessions.get_mut(&id) {
            self.active_id = Some(id);
            return existing.attach();
        }
        let session = Session::start(package, locale)?;
        let page = session.page();
        self.sessions.insert(id.clone(), session);
        self.active_id = Some(id);
        Ok(page)
    }

    pub fn detach_active(&mut self) {
        let Some(id) = self.active_id.take() else {
            return;
        };
        let keep = self.sessions.get(&id).is_some_and(Session::is_background);
        if keep {
            if let Some(session) = self.sessions.get_mut(&id) {
                session.detach();
            }
        } else {
            self.sessions.remove(&id);
            self.activities.remove(&id);
        }
    }

    pub fn stop_active(&mut self) {
        if let Some(id) = self.active_id.take() {
            self.sessions.remove(&id);
            self.activities.remove(&id);
        }
    }

    pub fn stop_all(&mut self) {
        self.active_id = None;
        self.sessions.clear();
        self.activities = ActivityRegistry::default();
    }

    pub fn cancel_active_activity(&mut self) -> Result<Option<AeraPage>> {
        let Some(id) = self.active_id.as_ref() else {
            return Ok(None);
        };
        let Some(session) = self.sessions.get_mut(id) else {
            return Ok(None);
        };
        if session.cancel_activity(&mut self.activities)? {
            Ok(Some(session.page()))
        } else {
            Ok(None)
        }
    }

    pub fn poll_all(
        &mut self,
        lang: Lang,
        host_storage_busy: bool,
        editing_field: Option<u32>,
        ui_modal_open: bool,
    ) -> (Option<SessionUpdate>, Option<String>) {
        self.activities.prune_expired();
        let bg_count = self.sessions.values().filter(|s| s.is_background()).count();
        let ids: Vec<String> = self.sessions.keys().cloned().collect();
        let mut active_update = None;
        let mut active_error = None;
        for id in ids {
            let is_active = self.active_id.as_deref() == Some(id.as_str());
            let result = {
                let Some(session) = self.sessions.get_mut(&id) else {
                    continue;
                };
                session.update(
                    lang,
                    &mut self.clipboard,
                    &mut self.activities,
                    bg_count,
                    host_storage_busy,
                    if is_active { editing_field } else { None },
                    if is_active { ui_modal_open } else { false },
                )
            };
            match result {
                Ok(update) => {
                    if update.exited {
                        self.sessions.remove(&id);
                        self.activities.remove(&id);
                        if is_active {
                            self.active_id = None;
                            active_update = Some(update);
                        }
                    } else if is_active {
                        active_update = Some(update);
                    }
                }
                Err(error) => {
                    self.sessions.remove(&id);
                    self.activities.remove(&id);
                    if is_active {
                        self.active_id = None;
                        active_error = Some(format!("{error:#}"));
                    }
                }
            }
        }
        (active_update, active_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aera::protocol::{
        CLIPBOARD_COMPLETE, CLIPBOARD_READY, FEATURE_BACK_NAVIGATION, FEATURE_METRICS,
        FEATURE_REQUEST_MAGIC, FLAG_DISABLED, FLAG_METRIC_GOOD, FLAG_PRIMARY, INPUT_NUMBER,
        KIND_CLIPBOARD_RESULT, SUPPORTED_OPTIONAL_FEATURES, encode_host, words,
    };

    const WORKER_TEST: &str = "aera::session::tests::worker_process";

    fn send_worker(message: &[u8]) {
        let wrote = unsafe { libc::send(4, message.as_ptr().cast(), message.len(), libc::MSG_NOSIGNAL) };
        assert_eq!(wrote, message.len() as isize);
    }

    fn read_host(kind: u32, id: u32, value: u32, flags: u32) -> [u8; PACKET_SIZE] {
        let mut bytes = [0; PACKET_SIZE];
        let read = unsafe { libc::recv(4, bytes.as_mut_ptr().cast(), bytes.len(), libc::MSG_TRUNC) };
        assert_eq!(read, PACKET_SIZE as isize);
        assert_eq!(words(&bytes), [protocol::MAGIC, 2, kind, id, value, flags]);
        bytes
    }

    fn test_plugin() -> Plugin {
        let manifest = serde_json::json!({
            "schema": 1,
            "type": "ui-runtime",
            "entry": "main",
            "min_host_api": 2,
            "protocol_version": 2,
            "executable": crate::aera::EXEC,
            "id": "fixture",
            "name": "Fixture",
            "version": "1.0",
            "permissions": ["display", "touch-input", "settings-backup"],
            "payload": "runtime.xz",
            "payload_size": 3,
            "expanded_size": 12,
            "member_count": 1,
            "payload_sha256": "0".repeat(64),
            "expanded_sha256": "0".repeat(64)
        });
        crate::aera::parse(&manifest.to_string().into_bytes(), None).unwrap()
    }

    #[test]
    #[ignore = "invoked as an isolated worker by the socket round-trip tests"]
    fn worker_process() {
        let mode = std::env::var("SKYWARD_TEST_AERA_WORKER");
        match mode.as_deref() {
            Ok("short") => {
                send_worker(&[0; 12]);
                return;
            }
            Ok("round-trip" | "disabled-back" | "extended") => (),
            _ => return,
        }
        if mode.as_deref() == Ok("extended") {
            let requested = FEATURE_REQUEST_MAGIC | 0xFFFF;
            send_worker(&encode_host(KIND_HELLO, requested, 2, 2, "", ""));
            let expected = FEATURE_METRICS | FEATURE_BACK_NAVIGATION | SUPPORTED_OPTIONAL_FEATURES;
            read_host(KIND_HELLO_ACK, 0, 2, expected);
            read_host(KIND_LIFECYCLE, 0, LIFECYCLE_RESUME, 0);

            // Build rich page with grid layout, tile, progress bar, text input.
            for msg in [
                encode_host(KIND_BEGIN_PAGE, 0, 0, 0, "Rich", "Extended features"),
                encode_host(KIND_SET_PAGE_LAYOUT, 0, 4, 0, "", ""),
                encode_host(KIND_ADD_PROGRESS, 10, 2500, FLAG_METRIC_GOOD, "Copy", "25%"),
                encode_host(KIND_ADD_TEXT_INPUT, 11, 16, INPUT_NUMBER, "Port", "8080"),
                encode_host(KIND_TEXT_INPUT_PLACEHOLDER, 11, 0, 0, "", "Enter port"),
                encode_host(KIND_ADD_TILE, 1, 7, FLAG_PRIMARY, "Start", "Begin"),
                encode_host(KIND_COMMIT_PAGE, 0, 0, 0, "", ""),
                encode_host(KIND_UPDATE_PROGRESS, 10, 5000, FLAG_METRIC_GOOD, "", "50%"),
                encode_host(KIND_SET_BACKGROUND, 20, 1, 0, "", ""),
            ] {
                send_worker(&msg);
            }
            read_host(KIND_BACKGROUND_RESULT, 20, 1, 0);

            // Test clipboard write + read.
            send_worker(&encode_host(KIND_SET_CLIPBOARD, 30, 5, 0, "", ""));
            read_host(KIND_CLIPBOARD_RESULT, 30, 0, CLIPBOARD_READY);
            send_worker(&encode_host(KIND_CLIPBOARD_CHUNK, 30, 0, 0, "", "hello"));
            read_host(KIND_CLIPBOARD_RESULT, 30, 5, CLIPBOARD_COMPLETE);
            send_worker(&encode_host(KIND_GET_CLIPBOARD, 31, 0, 0, "", ""));
            let got = read_host(KIND_CLIPBOARD_RESULT, 31, 5, CLIPBOARD_COMPLETE);
            assert_eq!(&got[120..125], b"hello");

            // Request file picker.
            send_worker(&encode_host(KIND_PICK_FILE, 40, 0, 0, ".zip", "/tmp"));
            read_host(KIND_FILE_PICKER_RESULT, 40, 0, FILE_CANCELLED);

            read_host(KIND_LIFECYCLE, 0, LIFECYCLE_STOP, 0);
            return;
        }

        // Legacy worker without opt-in feature bits.
        send_worker(&encode_host(KIND_HELLO, 0, 2, 2, "", ""));
        read_host(KIND_HELLO_ACK, 0, 2, 3);
        read_host(KIND_LIFECYCLE, 0, LIFECYCLE_RESUME, 0);
        for message in [
            encode_host(KIND_BEGIN_PAGE, 0, 0, 0, "SysInfo fixture", "System"),
            encode_host(KIND_ADD_BUTTON, 7, 0, 0, "Refresh", ""),
            encode_host(KIND_ADD_BUTTON, 8, 0, FLAG_DISABLED, "Disabled", ""),
            encode_host(
                KIND_SET_BACK_ACTION,
                if mode.as_deref() == Ok("disabled-back") { 8 } else { 7 },
                0,
                0,
                "",
                "",
            ),
            encode_host(KIND_ADD_SECTION, 0, 0, 0, "Group", ""),
            encode_host(KIND_ADD_METRIC, 5, 0, 0, "CPU", "Ready"),
            encode_host(KIND_COMMIT_PAGE, 0, 0, 0, "", ""),
            encode_host(KIND_REQUEST_OPERATION, 42, 2, 0, "", ""), // restore not permitted!
        ] {
            send_worker(&message);
        }
        let result = read_host(KIND_OPERATION_RESULT, 42, 0, 0);
        assert!(result[120] != 0);
        read_host(KIND_ACTION, 7, 0, 0);
        send_worker(&encode_host(KIND_UPDATE_METRIC, 5, 0, 0, "", "Updated"));
        read_host(KIND_ACTION, 7, 0, 0);
        send_worker(&encode_host(KIND_SET_STATUS, 0, 0, 0, "", "next"));
        read_host(KIND_LIFECYCLE, 0, LIFECYCLE_STOP, 0);
    }

    fn test_worker(mode: &str) -> Result<Session> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--exact", WORKER_TEST, "--ignored", "--nocapture"])
            .env("SKYWARD_TEST_AERA_WORKER", mode);
        Session::launch(command, None, tempfile::tempdir()?, test_plugin())
    }

    fn next_update(
        session: &mut Session,
        clipboard: &mut SharedClipboard,
        activities: &mut ActivityRegistry,
    ) -> Result<SessionUpdate> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let upd = session.update(Lang::En, clipboard, activities, 0, false, None, false)?;
            ensure!(!upd.exited && Instant::now() < deadline, "worker did not update the page");
            if upd.page.is_some() || upd.open_file_picker.is_some() {
                return Ok(upd);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn socket_round_trip_and_cleanup() -> Result<()> {
        let mut session = test_worker("round-trip")?;
        let mut clip = SharedClipboard::default();
        let mut acts = ActivityRegistry::default();
        let root = session._root.path().to_owned();
        let page = next_update(&mut session, &mut clip, &mut acts)?.page.unwrap();
        assert_eq!(page.title, "SysInfo fixture");
        assert_eq!(page.back_action, Some(7));
        assert_eq!(page.rows.len(), 2);
        assert!(session.action(8).is_err());
        assert!(session.action(999).is_err());
        session.action(7)?;
        let updated = next_update(&mut session, &mut clip, &mut acts)?.page.unwrap();
        assert!(matches!(&updated.rows[1], AeraRow::Metric { value, .. } if value == "Updated"));
        session.rate = (Instant::now(), MAX_MESSAGES);
        session.action(7)?;
        assert!(
            next_update(&mut session, &mut clip, &mut acts)
                .unwrap_err()
                .to_string()
                .contains("message rate")
        );
        drop(session);
        assert!(!root.exists());
        Ok(())
    }

    #[test]
    fn extended_features_negotiate_rich_ui_clipboard_background_and_picker() -> Result<()> {
        let mut session = test_worker("extended")?;
        let mut clip = SharedClipboard::default();
        let mut acts = ActivityRegistry::default();
        let mut seen_picker = None;
        let deadline = Instant::now() + Duration::from_secs(3);
        while seen_picker.is_none() && Instant::now() < deadline {
            let upd = session.update(Lang::En, &mut clip, &mut acts, 0, false, None, false)?;
            if let Some(req) = upd.open_file_picker {
                seen_picker = Some(req);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let picker = seen_picker.expect("worker requested file picker");
        assert_eq!(picker.request_id, 40);
        assert_eq!(picker.extensions, vec![".zip"]);
        assert!(session.is_background());
        assert_eq!(clip.get(), "hello");
        assert_eq!(session.visible.layout, AeraLayout::ReadableGrid);
        assert!(matches!(&session.visible.rows[0], AeraRow::Progress { progress: 5000, .. }));
        assert!(matches!(
            &session.visible.rows[1],
            AeraRow::TextInput { id: 11, placeholder, .. } if placeholder == "Enter port"
        ));
        session.cancel_file_picker(40)?;
        drop(session);
        Ok(())
    }

    #[test]
    fn rejects_short_packets_and_expired_handshakes() -> Result<()> {
        let mut clip = SharedClipboard::default();
        let mut acts = ActivityRegistry::default();
        let mut session = test_worker("short")?;
        assert!(
            next_update(&mut session, &mut clip, &mut acts)
                .unwrap_err()
                .to_string()
                .contains("packet size")
        );
        let mut session = test_worker("short")?;
        session.started = Instant::now() - HELLO_TIMEOUT;
        assert!(
            session
                .update(Lang::En, &mut clip, &mut acts, 0, false, None, false)
                .unwrap_err()
                .to_string()
                .contains("handshake timed out")
        );
        Ok(())
    }

    #[test]
    fn rejects_disabled_back_actions() -> Result<()> {
        let mut clip = SharedClipboard::default();
        let mut acts = ActivityRegistry::default();
        let mut session = test_worker("disabled-back")?;
        assert!(
            next_update(&mut session, &mut clip, &mut acts)
                .unwrap_err()
                .to_string()
                .contains("enabled button")
        );
        Ok(())
    }
}
