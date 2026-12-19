//! The page that gives the data partition's files their SELinux labels.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AvbStatus {
    pub checks: skyward_install::commands::VbmetaChecks,
    pub unlocked: Option<bool>,
}

impl AvbStatus {
    pub fn can_disable(self) -> bool {
        self.unlocked == Some(true) && (self.checks.verity || self.checks.verification)
    }
}

/// Giving the data partition's files their SELinux labels, as its page
/// shows it: how far it has come and how it ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelabelJob {
    /// Entries looked at and how many there are, 0 while they are still
    /// counted, and how many took a new label.
    pub checked: u64,
    pub total: u64,
    pub changed: u64,
    pub outcome: Option<JobEnd>,
    /// Stopping was asked for and is under way.
    pub stopping: bool,
}

impl App {
    /// Giving the data partition's files their labels has started: its page
    /// follows how far it comes.
    pub fn relabel_started(&mut self) {
        self.state.relabel = Some(RelabelJob::default());
        self.refresh();
    }

    /// How far giving the data partition's files their labels has come:
    /// entries looked at, of how many, and how many took a new label.
    pub fn relabel_progress(&mut self, checked: u64, total: u64, changed: u64) {
        let job = self.state.relabel.as_mut().expect("only work under way moves on");
        (job.checked, job.total, job.changed) = (checked, total, changed);
        if self.screen() == Screen::Relabel {
            self.refresh();
        }
    }

    /// Giving the data partition's files their labels has ended: its page
    /// says how, lit for the user to read.
    pub fn relabel_ended(&mut self, end: JobEnd, now: u64) {
        let job = self.state.relabel.as_mut().expect("only work under way ends");
        job.stopping = false;
        job.outcome = Some(end);
        self.wake(now);
        self.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::*;

    #[test]
    fn raphael_security_pages_read_status_and_confirm_changes() {
        let (fonts, info) = (fonts(), info());
        let mut app = App::new(Screen::Advanced, W, H, PPD);
        app.state.raphael_security = true;
        assert_eq!(tap(&mut app, &fonts, &info, Action::Open(Screen::Avb)), vec![Effect::ReadAvb]);

        let checks = skyward_install::commands::VbmetaChecks { verity: true, verification: false };
        app.state.avb = Some(Ok(AvbStatus { checks, unlocked: Some(false) }));
        app.refresh();
        assert!(!app.frame(&fonts, &info).hits.iter().any(|hit| hit.action == Action::Confirm(Confirm::DisableAvb)));
        app.state.avb = Some(Ok(AvbStatus { checks, unlocked: Some(true) }));
        app.refresh();
        assert_eq!(swipe(&mut app, &fonts, &info, Confirm::DisableAvb), vec![Effect::DisableAvb]);
        tap_back(&mut app, &fonts, &info, 2000);
        assert_eq!(app.screen(), Screen::Advanced);

        assert_eq!(tap_at(&mut app, &fonts, &info, Action::Open(Screen::Selinux), 3000), vec![Effect::ReadSelinux]);
        app.state.selinux = Some(Ok(false));
        app.refresh();
        assert_eq!(swipe(&mut app, &fonts, &info, Confirm::SetSelinux(true)), vec![Effect::SetSelinux(true)]);
        assert_eq!(tap_at(&mut app, &fonts, &info, Action::Open(Screen::Relabel), 4000), vec![]);
        assert_eq!(app.screen(), Screen::Relabel);
        app.state.data = Data::Mounted;
        app.refresh();
        assert_eq!(swipe(&mut app, &fonts, &info, Confirm::Relabel), vec![Effect::Relabel]);
    }

}
