use super::*;
use anyhow::bail;
use crate::twrp::{self, Action, Reply};
use skyward_install::{Event as InstallEvent, Failure, Outcome};

const USB_REPLY_DELAY_MS: u64 = 750;

pub(super) enum DataRequest {
    Mount { reply: Reply, point: &'static str },
    Decrypt { reply: Reply, user: u32, password: String },
}

pub(super) struct Install {
    reply: Option<Reply>,
    rejected_image: bool,
}

impl Pages<'_> {
    pub(super) fn defer_twrp_usb(&mut self) {
        self.twrp_usb_at = Some(monotonic_ms() + USB_REPLY_DELAY_MS);
    }

    pub(super) fn twrp_holds_usb(&self) -> bool {
        self.twrp_usb_at.is_some() || self.twrp_data.is_some() || self.twrp_erase.is_some()
            || self.twrp_install.as_ref().is_some_and(|install| install.reply.is_some())
    }

    pub(super) fn twrp_told(&mut self, now: u64) {
        let Some(server) = &self.twrp else { return };
        let request = server.receive();
        match request {
            Ok(Some((action, reply))) => {
                let mut reply = Some(reply);
                let result = self.run_twrp(action, &mut reply, now);
                if let Some(reply) = reply {
                    reply.send(result);
                }
            }
            Ok(None) => {}
            Err(error) => eprintln!("could not receive a twrp command: {error:#}"),
        }
    }

    fn run_twrp(&mut self, action: Action, reply: &mut Option<Reply>, now: u64) -> Result<String> {
        if matches!(action, Action::ListMounts) {
            return twrp::list_mounts();
        }
        ensure!(!self.layout_restart_required, "reboot after changing the partition layout");
        match action {
            Action::ListMounts => unreachable!(),
            Action::Install { zip } => {
                ensure!(zip.is_absolute(), "the package path must be absolute");
                self.start_twrp_install(Some(zip), reply, now)?;
            }
            Action::Sideload => {
                self.start_twrp_install(None, reply, now)?;
                return Ok("Sideload requested. Send the package with adb sideload.".into());
            }
            Action::Mount { volume } => self.twrp_mount(&volume, true, reply, now)?,
            Action::Unmount { volume } => self.twrp_mount(&volume, false, reply, now)?,
            Action::Wipe { volume } => {
                let steps = match twrp::volume_name(&volume)? {
                    "cache" => vec![Wipe::Cache],
                    "dalvik" | "dalvik-cache" | "art" => vec![Wipe::Art],
                    "data" => vec![Wipe::AppData, Wipe::Art, Wipe::SystemCaches],
                    "internal" | "sdcard" => vec![Wipe::Media],
                    _ => bail!("unsupported wipe volume {volume:?}"),
                };
                self.start_twrp_wipe(steps, reply, now)?;
            }
            Action::Format { volume } => {
                ensure!(twrp::volume_name(&volume)? == "data", "only data can be formatted with twrp");
                self.start_twrp_wipe(vec![Wipe::All], reply, now)?;
            }
            Action::Decrypt { password, user } => {
                self.check_twrp_busy(false)?;
                let mounted = mount::is_mount_point(Path::new(skyward_crypto::data::MOUNT))?;
                if mounted {
                    if self.start_twrp_unlock(user, password)? {
                        self.twrp_data = Some(DataRequest::Decrypt {
                            reply: reply.take().expect("twrp reply"), user, password: String::new(),
                        });
                    }
                } else {
                    self.start_twrp_data_open()?;
                    self.twrp_data = Some(DataRequest::Decrypt {
                        reply: reply.take().expect("twrp reply"), user, password,
                    });
                }
            }
            Action::Reboot { target } => {
                let target = match target.as_str() {
                    "system" => Target::System,
                    "recovery" => Target::Recovery,
                    "fastboot" => Target::Fastboot,
                    "bootloader" | "download" => Target::Bootloader,
                    "edl" => Target::Edl,
                    "off" | "poweroff" => Target::PowerOff,
                    _ => bail!("unknown reboot target {target:?}"),
                };
                self.check_twrp_busy(false)?;
                ensure!(self.can_leave_for(target, now)?, "recovery cannot reboot to that target now");
                self.done_with_request()?;
                self.leave = target;
                self.leave_at = Some(now + LEAVE_AFTER_MS);
            }
        }
        Ok(String::new())
    }

    fn check_twrp_busy(&self, storage: bool) -> Result<()> {
        if let Some(reason) = self.op_blocker(storage) {
            bail!("{reason}");
        }
        Ok(())
    }

    fn twrp_mount(&mut self, volume: &str, mounting: bool, reply: &mut Option<Reply>, now: u64) -> Result<()> {
        let name = twrp::volume_name(volume)?;
        if matches!(name, "data" | "sdcard") {
            use skyward_crypto::data::{MOUNT, SDCARD};
            let point = if name == "data" { MOUNT } else { SDCARD };
            if mount::is_mount_point(Path::new(point))? == mounting {
                return Ok(());
            }
            self.check_twrp_busy(true)?;
            if mounting {
                self.start_twrp_data_open()?;
                self.twrp_data = Some(DataRequest::Mount { reply: reply.take().expect("twrp reply"), point });
            } else {
                ensure!(name == "data", "unmount data to release its shared storage");
                let result = self.close_data(now);
                self.defer_twrp_usb();
                result?;
                ensure!(!mount::is_mount_point(Path::new(MOUNT))?, "data is still mounted");
            }
            return Ok(());
        }
        self.check_twrp_busy(false)?;
        if self.cfg.raphael_retrofit || crate::standalone::enabled(self.cfg) {
            let rows = self.mounts().map_err(anyhow::Error::msg)?;
            let row = rows.iter().find(|row| row.base == name)
                .with_context(|| format!("unknown recovery volume {volume:?}"))?;
            if row.mounted != mounting {
                change_mount(self.cfg, name, mounting)?;
                self.app.set_mounts(self.mounts());
            }
        } else {
            let point = format!("/{name}");
            let entry = fstab::read(&point)?.into_iter().next().or(fstab::partition(name)?)
                .with_context(|| format!("unknown recovery volume {volume:?}"))?;
            let at = Path::new(&entry.mount_point);
            ensure!(at.is_absolute() && at != Path::new("/"), "invalid recovery mountpoint");
            if mount::is_mount_point(at)? != mounting {
                if mounting {
                    fs::create_dir_all(at)?;
                    mount::mount(Path::new(&fstab::device(&entry)?), at, &entry.filesystem, &entry.options)?;
                } else {
                    mount::umount(at)?;
                }
            }
        }
        Ok(())
    }

    fn start_twrp_data_open(&mut self) -> Result<()> {
        self.decryptor = Some(Decryptor::start(decrypt::Job::Open {
            allow_old_userdata: false,
            raphael: self.cfg.device.codename == "raphael",
            raphael_retrofit: self.cfg.raphael_retrofit,
            raphael_dual_layout: self.cfg.raphael_dual_layout,
            read_remembered: false,
        })?);
        Ok(())
    }

    fn start_twrp_unlock(&mut self, user: u32, password: String) -> Result<bool> {
        if !self.closed.iter().any(|closed| closed.user == user && !closed.made_up) {
            let user_dir = Path::new("/data/user_de").join(user.to_string());
            ensure!(user_dir.is_dir() || (user == 0 && self.app.state.data.storage_open()),
                "data for user {user} is unavailable");
            return Ok(false);
        }
        self.decryptor = Some(Decryptor::start(decrypt::Job::Unlock {
            closed: self.closed.clone(),
            user,
            credential: password.into_bytes(),
            static_raphael: self.cfg.raphael_dual_layout && !self.cfg.raphael_retrofit,
        })?);
        Ok(true)
    }

    pub(super) fn finish_twrp_data(&mut self, result: Result<bool, String>) {
        let Some(request) = self.twrp_data.take() else { return };
        self.defer_twrp_usb();
        match request {
            DataRequest::Mount { reply, point } => {
                reply.send(result.map_err(anyhow::Error::msg).and_then(|_| {
                    ensure!(mount::is_mount_point(Path::new(point))?, "{point} is not available");
                    Ok(String::new())
                }));
            }
            DataRequest::Decrypt { reply, user, password } => match result {
                Ok(true) => match self.start_twrp_unlock(user, password) {
                    Ok(true) => self.twrp_data = Some(DataRequest::Decrypt { reply, user, password: String::new() }),
                    Ok(false) => reply.send(Ok(String::new())),
                    Err(error) => reply.send(Err(error)),
                },
                Ok(false) => reply.send(Ok(String::new())),
                Err(error) => reply.send(Err(anyhow!("{error}"))),
            },
        }
    }

    fn start_twrp_wipe(&mut self, steps: Vec<Wipe>, reply: &mut Option<Reply>, now: u64) -> Result<()> {
        if let Some(reason) = self.start_wipe(steps, self.app.state.cache_partition, now)? {
            bail!("{reason}");
        }
        ensure!(self.eraser.is_some(), "there is no data to wipe");
        self.twrp_erase = reply.take();
        Ok(())
    }

    fn start_twrp_install(&mut self, zip: Option<PathBuf>, reply: &mut Option<Reply>, now: u64) -> Result<()> {
        if let Some(reason) = self.install_preflight(now)? {
            bail!("{reason}");
        }
        let (detach, options) = self.installer_options();
        let (installer, pending_reply) = if let Some(zip) = zip {
            let installer = Installer::open(zip.clone(), detach, options)?;
            self.app.start_cli_install(&zip);
            (installer, reply.take())
        } else {
            let installer = Installer::start_after(detach, options, Duration::from_millis(USB_REPLY_DELAY_MS))?;
            self.app.start_sideload();
            self.sideloading = true;
            (installer, None)
        };
        self.installer = Some(installer);
        self.twrp_install = Some(Install { reply: pending_reply, rejected_image: false });
        Ok(())
    }

    pub(super) fn twrp_install_event(&mut self, event: &InstallEvent) -> Result<()> {
        if let Some(cli) = &mut self.twrp_install {
            let installer = self.installer.as_ref().context("twrp install is no longer running")?;
            match event {
                InstallEvent::Script { .. } => installer.install(),
                InstallEvent::Image { .. } => {
                    cli.rejected_image = true;
                    installer.cancel()?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn take_twrp_install_result(&mut self, outcome: &Outcome) -> Option<(Reply, Result<String>)> {
        let Install { reply, rejected_image } = self.twrp_install.take()?;
        let result = match outcome {
            Outcome::Ran { .. } => Ok(String::new()),
            _ if rejected_image => Err(anyhow!("twrp install expects a ZIP package")),
            Outcome::Failed(Failure::Error(error) | Failure::Unreadable(error)) => Err(anyhow!("{error}")),
            outcome => Err(anyhow!("installation ended with {outcome:?}")),
        };
        Some((reply?, result))
    }
}
