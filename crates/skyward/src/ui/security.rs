use super::Pages;
use anyhow::{Context, Result, ensure};
use skyward_install::commands::{disable_vbmeta_checks, vbmeta_checks};
use skyward_ui::app::AvbStatus;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

const ENFORCE: &str = "/sys/fs/selinux/enforce";

fn vbmeta() -> Result<PathBuf> {
    ensure!(skyward_block::slot_suffix()?.is_none(), "Raphael requires unslotted vbmeta");
    crate::raphael_parts::device("vbmeta")
}

fn unlocked() -> Option<bool> {
    let device = skyward_sys::prop("ro.boot.vbmeta.device_state");
    let flash = skyward_sys::prop("ro.boot.flash.locked");
    match (device.as_deref(), flash.as_deref()) {
        (Some("locked"), _) | (_, Some("1")) => Some(false),
        (Some("unlocked"), _) | (None, Some("0")) => Some(true),
        _ => None,
    }
}

fn enforcing() -> Result<bool> {
    match fs::read_to_string(ENFORCE).context("read Recovery SELinux mode")?.trim() {
        "1" => Ok(true),
        "0" => Ok(false),
        mode => anyhow::bail!("unknown Recovery SELinux mode: {mode}"),
    }
}

fn set_enforcing(want: bool) -> Result<()> {
    if enforcing()? != want {
        let mut file = OpenOptions::new().write(true).open(ENFORCE).context("open Recovery SELinux mode for writing")?;
        file.write_all(if want { b"1" } else { b"0" }).context("write Recovery SELinux mode")?;
    }
    ensure!(enforcing()? == want, "Recovery SELinux mode did not change");
    Ok(())
}

impl Pages<'_> {
    pub(super) fn read_avb(&mut self) {
        let status = || Ok(AvbStatus { checks: vbmeta_checks(&vbmeta()?)?, unlocked: unlocked() });
        self.app.state.avb = Some(status().map_err(|error: anyhow::Error| format!("{error:#}")));
        self.app.refresh();
    }

    pub(super) fn disable_avb(&mut self, now: u64) {
        if let Some(reason) = self.op_blocker(false) {
            self.app.report(reason, now);
            return;
        }
        let disable = || -> Result<()> {
            disable_vbmeta_checks(&vbmeta()?, unlocked() == Some(true)).context("disable AVB on Raphael")
        };
        if let Err(error) = disable() {
            self.app.report(&format!("{error:#}"), now);
        }
        self.read_avb();
    }

    pub(super) fn read_selinux(&mut self) {
        self.app.state.selinux = Some(enforcing().map_err(|error| format!("{error:#}")));
        self.app.refresh();
    }

    pub(super) fn set_selinux(&mut self, enforcing: bool, now: u64) {
        if let Some(reason) = self.op_blocker(false) {
            self.app.report(reason, now);
            return;
        }
        if let Err(error) = set_enforcing(enforcing) {
            self.app.report(&format!("{error:#}"), now);
        }
        self.read_selinux();
    }
}
