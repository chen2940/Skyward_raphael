//! AERA plugin, browser, font, and media playback handlers for [`Pages`].

use super::Pages;
use anyhow::{Context, Result};
use skyward_crypto::data::SDCARD;
use skyward_ui::app::Screen;
use std::path::Path;
use std::time::Instant;

impl Pages<'_> {
    pub(super) fn aera_available(&self) -> bool {
        self.app.state.allow_aera_plugins && self.app.state.data.storage_open()
            && !self.settings_busy() && self.decryptor.is_none() && self.skyward_updater.is_none()
    }

    pub(super) fn launch_aera_browser(&mut self, package: crate::aera::Package, address: Option<String>) -> Result<()> {
        let lang = self.app.state.lang;
        let dns = self.servers.lock().ok().and_then(|servers| servers.iter().copied().find(|server| !server.is_unspecified()))
            .context(lang.among("请先连接提供 DNS 的 Wi-Fi。", "請先連線到提供 DNS 的 Wi-Fi。", "Connect to Wi-Fi with DNS first."))?;
        let font = self.aera_stock_fonts.as_ref().map(|_| (self.fonts.ui_font_bytes(), self.fonts.info.family.as_str()));
        let volume = self.cfg.raphael_image().then(|| (self.app.state.media_volume * 100.0).round() as u8);
        self.aera_browser = Some(crate::aera::browser::BrowserSession::start(package, dns, address, font, volume)?);
        Ok(())
    }

    pub(super) fn activate_aera_font(&mut self, mut package: crate::aera::Package) -> Result<()> {
        let fonts = self.fonts.with_ui_font(package.font_bytes()?)?;
        self.app.state.aera_font = Some(fonts.info.family.clone());
        let prior = std::mem::replace(&mut self.fonts, fonts);
        if let Some((_, official)) = self.aera_stock_fonts.as_mut() {
            *official = package.plugin.official;
        } else {
            self.aera_stock_fonts = Some((prior, package.plugin.official));
        }
        self.app.refresh();
        Ok(())
    }

    pub(super) fn unload_aera_font(&mut self) {
        if let Some((stock, _)) = self.aera_stock_fonts.take() {
            self.fonts = stock;
            self.app.state.aera_font = None;
            self.app.refresh();
        }
    }

    pub(super) fn restore_aera_font(&mut self) {
        if !self.app.state.allow_aera_plugins || !self.app.state.data.storage_open() {
            self.aera_font_checked = None;
            self.unload_aera_font();
            return;
        }
        let allow_unofficial = self.app.state.allow_unofficial_aera_plugins;
        if self.aera_stock_fonts.as_ref().is_some_and(|(_, official)| !official && !allow_unofficial) {
            self.unload_aera_font();
        }
        if self.aera_font_checked == Some(allow_unofficial) || !self.aera_available() {
            return;
        }
        self.aera_font_checked = Some(allow_unofficial);
        if self.aera_stock_fonts.is_none()
            && let Some(saved) = self.app.state.aera_font_selection.as_ref().filter(|saved| saved.official || allow_unofficial)
            && let Err(error) = crate::aera::reopen_font(Path::new(SDCARD), saved, allow_unofficial)
                .and_then(|package| self.activate_aera_font(package))
        {
            let _ = skyward_sys::kmsg(&format!("saved AERA font not loaded: {error:#}"));
        }
    }

    pub(super) fn aera_host_storage_busy(&self) -> bool {
        self.installer.is_some()
            || self.sideloading
            || self.eraser.is_some()
            || self.backuper.is_some()
            || self.worker.is_some()
            || self.part_worker.is_some()
            || self.root_worker.is_some()
            || self.decryptor.is_some()
            || self.skyward_updater.is_some()
    }

    pub(super) fn aera_locale(&self) -> &'static str {
        self.app.state.lang.among("zh_CN", "zh_TW", "en_US")
    }

    pub(super) fn aera_told(&mut self, now: u64) -> Result<()> {
        self.restore_aera_font();
        let available = self.aera_available();
        let browser_visible = available && self.app.screen() == Screen::Aera && self.app.state.aera_browser.is_some();
        if !available || self.app.screen() != Screen::Aera { self.aera_browser_selection = None; }
        if let Some(browser) = &mut self.aera_browser {
            if !browser_visible { browser.close(); }
            match browser.reap() {
                Ok(Some(status)) => {
                    let report = browser_visible.then(|| browser.exit_report());
                    let retro = browser.is_retro();
                    self.aera_browser = None;
                    self.aera_frame_sample = None;
                    if let Some(report) = report {
                        if retro {
                            let notice = report.host_error.or(report.worker_error)
                                .unwrap_or_else(|| format!("RetroArch: {status}"));
                            self.app.end_aera_browser(notice);
                            return Ok(());
                        }
                        let lang = self.app.state.lang;
                        let notice = match status.code() {
                            Some(0) => lang.among("浏览器连接意外结束，运行时未报告退出原因。", "瀏覽器連線意外結束，執行階段未回報原因。", "Browser channel closed unexpectedly; no exit reason was reported."),
                            Some(78) => lang.among("浏览器运行时拒绝了隔离环境 (78)。", "瀏覽器執行階段拒絕了隔離環境 (78)。", "Browser runtime rejected the sandbox (78)."),
                            Some(79) => lang.among("无法建立浏览器隔离环境 (79)。", "無法建立瀏覽器隔離環境 (79)。", "Could not set up the browser sandbox (79)."),
                            Some(80) => lang.among("找不到浏览器所需的 GPU 或内存分配设备 (80)。", "找不到瀏覽器所需的 GPU 或記憶體配置裝置 (80)。", "Required GPU or memory allocator device not found (80)."),
                            Some(81) => lang.among("隔离账户无法访问 GPU 或内存分配设备 (81)。", "隔離帳戶無法存取 GPU 或記憶體配置裝置 (81)。", "Sandbox account cannot access the GPU or memory allocator (81)."),
                            Some(82) => lang.among("无法执行浏览器运行时，请检查文件权限和动态加载器 (82)。", "無法執行瀏覽器執行階段，請檢查檔案權限與動態載入器 (82)。", "Cannot execute browser runtime. Check file permissions and the dynamic loader (82)."),
                            _ => "",
                        };
                        let (kind, notice) = if report.web_process_stopped {
                            ("web-process-stopped", lang.among("网页进程已终止。", "網頁程序已終止。", "The web process stopped.").into())
                        } else if let Some(error) = report.host_error {
                            ("host-error", error)
                        } else if let Some(error) = report.worker_error {
                            ("worker-error", format!("AERA Browser ({status}): {error}"))
                        } else if notice.is_empty() {
                            ("abnormal-exit", format!("AERA Browser: {status}"))
                        } else {
                            (if status.success() { "unexpected-eof" } else { "launcher-exit" }, notice.into())
                        };
                        let _ = skyward_sys::kmsg(&format!("AERA Browser: {kind} ({status})"));
                        self.app.end_aera_browser(notice);
                    }
                }
                Ok(None) if browser_visible => match browser.update() {
                    Ok(view) => {
                        let frame = view.frame.is_some();
                        let at = Instant::now();
                        self.app.aera_browser_update(view.frame, view.uri, view.notice, view.keyboard);
                        if frame { self.aera_receive_us = (view.copy_us, at.elapsed().as_micros() as u64); }
                        if let Some((loading, percent)) = view.progress { self.app.aera_browser_progress(loading, percent); }
                        self.app.aera_browser_downloads(view.downloads);
                    }
                    Err(error) => browser.fail(error),
                },
                Ok(None) => (),
                Err(error) => browser.fail(error),
            }
        }
        if !available || !matches!(self.app.screen(), Screen::Tools | Screen::Aera) {
            self.aera_catalog = None;
        }
        if !available {
            self.aera.stop_all();
            self.app.aera_set_background_plugins(Vec::new());
            return Ok(());
        }
        if self.app.screen() != Screen::Aera {
            self.aera.detach_active();
        }
        if self.aera.is_empty() {
            self.app.aera_set_background_plugins(Vec::new());
            return Ok(());
        }
        let host_storage_busy = self.aera_host_storage_busy();
        let editing_field = self.app.aera_editing_field();
        let modal_open = self.app.aera_modal_open();
        let lang = self.app.state.lang;
        let (active_update, active_error) = self.aera.poll_all(lang, host_storage_busy, editing_field, modal_open);
        self.app.aera_set_background_plugins(self.aera.background_ids());
        if self.app.screen() != Screen::Aera {
            return Ok(());
        }
        if let Some(error) = active_error {
            self.app.aera_page(skyward_ui::app::AeraPage { status: error, ..Default::default() });
            return Ok(());
        }
        if let Some(update) = active_update {
            if update.exited {
                let status = lang.among("插件已退出", "外掛已結束", "Plugin exited").into();
                self.app.aera_page(skyward_ui::app::AeraPage { status, ..Default::default() });
                return Ok(());
            }
            if update.close_file_picker {
                self.app.aera_close_file_picker();
            }
            if let Some(mut page) = update.page {
                if let Some(existing) = self.app.state.aera.as_ref() {
                    if !update.close_file_picker && page.file_picker.is_none() {
                        page.file_picker = existing.file_picker.clone();
                    }
                    if !update.close_text_editor
                        && let Some(editor) = &existing.text_editor
                        && page.rows.iter().any(|row| matches!(row, skyward_ui::app::AeraRow::TextInput { id, .. } if *id == editor.field_id))
                    {
                        page.text_editor = Some(editor.clone());
                    }
                }
                self.app.aera_page(page);
            }
            if let Some(request) = update.open_file_picker {
                let picker = crate::aera::file_picker::open_picker(&request, Path::new(SDCARD));
                self.app.aera_open_file_picker(picker);
            }
            if let Some(path) = update.review_package {
                if let Ok(meta) = std::fs::symlink_metadata(&path) && meta.is_file() {
                    let mut queue = std::collections::VecDeque::from(
                        self.app.review_aera_package(path, meta.len(), now),
                    );
                    while let Some(fx) = queue.pop_front() {
                        queue.extend(self.effect(fx, now)?);
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn media_told(&mut self, now: u64) {
        let Some(media) = &self.media else { return };
        for event in media.events() {
            if self.pending_media.is_some() && !matches!(&event, crate::media::Event::Done(_)) { continue }
            match event {
                crate::media::Event::Frame(frame) => self.app.media_frame(frame),
                crate::media::Event::Duration(duration) => self.app.video_duration(duration),
                crate::media::Event::VideoReady => unreachable!("media worker resolves the video mailbox"),
                crate::media::Event::VideoFrame { frame, position, generation } => self.app.video_frame(frame, position, generation, now),
                crate::media::Event::VideoEnd { position, generation } => self.app.video_ended(position, generation, now),
                crate::media::Event::AudioDuration(duration) => self.app.audio_duration(duration),
                crate::media::Event::AudioProgress { position, generation, ended } => self.app.audio_progress(position, generation, ended),
                crate::media::Event::Done(result) => {
                    self.media = None;
                    if let Some((path, kind)) = self.pending_media.take() {
                        self.open_media(path, kind);
                    } else if self.app.screen() == Screen::Media {
                        let lang = self.app.state.lang;
                        if let Err(error) = result {
                            let _ = skyward_sys::kmsg(&format!("media: playback failed: {error:#}"));
                            self.app.video_failed();
                            self.app.audio_failed(format!("{}: {error:#}", lang.among("无法打开媒体", "無法開啟媒體", "Could not open media")));
                        } else if self.app.state.media.as_ref().is_some_and(|view| view.kind == skyward_ui::media::Kind::Audio) {
                            self.app.audio_failed(lang.among("播放已停止", "播放已停止", "Playback stopped").into());
                        }
                    }
                }
            }
        }
    }

    pub(super) fn open_media(&mut self, path: String, kind: skyward_ui::media::Kind) {
        if self.app.screen() != Screen::Media || self.settings_busy() || self.skyward_updater.is_some() { return }
        if let Some(media) = &self.media {
            self.pending_media = Some((path, kind));
            media.cancel();
        } else {
            let bounds = (self.screen.w, self.screen.h);
            let volume = (self.app.state.media_volume * 100.0).round() as u8;
            match crate::media::Worker::start(path, kind, bounds, self.cfg.raphael_image(), volume) {
                Ok(worker) => self.media = Some(worker),
                Err(error) => self.app.audio_failed(format!("{error:#}")),
            }
        }
    }
}
