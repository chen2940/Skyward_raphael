//! Small offline tools that are useful while the phone is in recovery.

use super::{App, Drag, Effect, Screen};
use crate::geom::Rect;
use crate::theme::Theme;

const TIMER_FACE_UPDATE_MS: u64 = 33;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClockTab {
    #[default]
    Clock,
    Stopwatch,
    Countdown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockAction {
    Select(ClockTab),
    Open(ClockTab),
    Toggle(ClockTab),
    Reset(ClockTab),
    Adjust { unit: usize, up: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClockTools {
    pub tab: ClockTab,
    uptime: u64,
    suspend_offset: u64,
    elapsed: u64,
    stopwatch_started: Option<u64>,
    pub preset: [u8; 3],
    remaining: Option<u64>,
    countdown_ends: Option<u64>,
    pub(super) completed_countdown: Option<u64>,
}

impl ClockTools {
    fn preset_ms(&self) -> u64 {
        let [hours, minutes, seconds] = self.preset.map(u64::from);
        (hours * 3600 + minutes * 60 + seconds) * 1000
    }

    pub fn running(&self, tab: ClockTab) -> bool {
        match tab {
            ClockTab::Clock => false,
            ClockTab::Stopwatch => self.stopwatch_started.is_some(),
            ClockTab::Countdown => self.countdown_ends.is_some(),
        }
    }

    pub fn editable(&self) -> bool {
        self.countdown_ends.is_none() && self.remaining.is_none()
    }

    pub fn milliseconds(&self, tab: ClockTab) -> u64 {
        match tab {
            ClockTab::Clock => 0,
            ClockTab::Stopwatch => {
                self.elapsed + self.stopwatch_started.map_or(0, |start| self.uptime.saturating_sub(start))
            }
            ClockTab::Countdown => self.countdown_ends.map_or_else(
                || self.remaining.unwrap_or_else(|| self.preset_ms()),
                |end| end.saturating_sub(self.uptime),
            ),
        }
    }

    pub fn seconds(&self, tab: ClockTab) -> u64 {
        let milliseconds = self.milliseconds(tab);
        if tab == ClockTab::Countdown { milliseconds.div_ceil(1000) } else { milliseconds / 1000 }
    }

    pub fn next_update(&self, now: u64, display_on: bool, visible_tab: Option<ClockTab>) -> Option<u64> {
        let stopwatch = self.stopwatch_started.filter(|_| display_on).map(|_| {
            1000 - self.milliseconds(ClockTab::Stopwatch) % 1000
        });
        let countdown = self.countdown_ends.map(|end| {
            let left = end.saturating_sub(self.uptime);
            if display_on && left > 0 { (left - 1) % 1000 + 1 } else { left }
        });
        let face = visible_tab.filter(|&tab| self.running(tab)).map(|_| TIMER_FACE_UPDATE_MS);
        stopwatch.into_iter().chain(countdown).chain(face).min().map(|delay| now.saturating_add(delay))
    }

    fn advance(&mut self, now: u64) -> bool {
        self.uptime = self.uptime.max(now.saturating_add(self.suspend_offset));
        if self.countdown_ends.is_some_and(|end| self.uptime >= end) {
            self.countdown_ends = None;
            self.remaining = Some(0);
            self.completed_countdown = Some(self.preset_ms());
            true
        } else {
            false
        }
    }

    fn apply(&mut self, action: ClockAction) {
        match action {
            ClockAction::Select(tab) | ClockAction::Open(tab) => self.tab = tab,
            ClockAction::Toggle(ClockTab::Stopwatch) => {
                if let Some(start) = self.stopwatch_started.take() {
                    self.elapsed += self.uptime.saturating_sub(start);
                } else {
                    self.stopwatch_started = Some(self.uptime);
                }
            }
            ClockAction::Toggle(ClockTab::Countdown) => {
                if let Some(end) = self.countdown_ends.take() {
                    self.remaining = Some(end.saturating_sub(self.uptime));
                } else {
                    let remaining = self.remaining.unwrap_or(0);
                    let duration = if remaining > 0 { remaining } else { self.preset_ms() };
                    if duration > 0 {
                        self.remaining = None;
                        self.countdown_ends = Some(self.uptime.saturating_add(duration));
                    }
                }
            }
            ClockAction::Reset(ClockTab::Stopwatch) => {
                self.stopwatch_started = None;
                self.elapsed = 0;
            }
            ClockAction::Reset(ClockTab::Countdown) => {
                self.countdown_ends = None;
                self.remaining = None;
            }
            ClockAction::Adjust { unit, up } if unit < self.preset.len() && self.editable() => {
                let cycle = if unit == 0 { 24 } else { 60 };
                let value = &mut self.preset[unit];
                *value = (*value + if up { 1 } else { cycle - 1 }) % cycle;
            }
            _ => {}
        }
    }
}

pub fn duration_text(seconds: u64) -> String {
    let (hours, mins, secs) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours:02}:{mins:02}:{secs:02}") } else { format!("{mins:02}:{secs:02}") }
}

impl App {
    pub(super) fn clock_badges(&self, theme: &Theme) -> impl Iterator<Item = (ClockTab, Rect)> + '_ {
        let metrics = &theme.m;
        let (left, width, gap, height, top) = (metrics.dp(86.0), metrics.dp(63.0), metrics.dp(4.0), metrics.dp(36.0), metrics.status_cy - metrics.dp(18.0));
        [ClockTab::Stopwatch, ClockTab::Countdown].into_iter()
            .filter(|&tab| self.state.clock_tools.running(tab))
            .enumerate().map(move |(index, tab)| (tab, Rect::new(left + index as f32 * (width + gap), top, width, height)))
    }

    pub(super) fn can_open_clock(&self) -> bool {
        !matches!(self.screen(), Screen::PartWork | Screen::Fastboot | Screen::Install | Screen::BackupJob | Screen::FileJob)
    }

    pub fn clock_boottime(&mut self, monotonic: u64, boot: u64) {
        self.state.clock_tools.suspend_offset = boot.saturating_sub(monotonic);
    }

    pub(super) fn visible_clock_tab(&self) -> Option<ClockTab> {
        (self.screen() == Screen::Clock && self.display_on && !self.wake_locked
            && self.charging.is_none() && self.state.clock_tools.completed_countdown.is_none())
            .then_some(self.state.clock_tools.tab)
    }

    pub(super) fn tick_clock(&mut self, now: u64) -> Option<Effect> {
        let visible_tab = self.visible_clock_tab();
        let timers = &mut self.state.clock_tools;
        let before = [timers.seconds(ClockTab::Stopwatch), timers.seconds(ClockTab::Countdown)];
        let face_before = visible_tab.map(|tab| timers.milliseconds(tab));
        let finished = timers.advance(now);
        if finished {
            self.drop_button();
            match std::mem::replace(&mut self.drag, Drag::Idle) {
                Drag::Confirm { which, track, .. } => self.move_knob(which, track, 0.0),
                Drag::Pattern => self.state.pattern.clear(),
                _ => {}
            }
            self.state.held = None;
            self.row_press = None;
            self.row_art = None;
            self.redraw();
            return self.state.vibrate.then_some(Effect::Haptic);
        }
        let after = [timers.seconds(ClockTab::Stopwatch), timers.seconds(ClockTab::Countdown)];
        if face_before != visible_tab.map(|tab| timers.milliseconds(tab)) {
            let theme = self.theme();
            let center = crate::pages::clock_face_y(&theme);
            let half = theme.m.dp(40.0);
            let rows = ((center - half).floor().max(0.0) as u32, (center + half).ceil() as u32);
            if !self.stale.contains(&rows) {
                self.refresh_rows(rows.0, rows.1);
            }
        }
        if before != after && self.display_on && self.state.clock_tools.completed_countdown.is_none() {
            self.redraw();
        }
        None
    }

    pub(super) fn dismiss_countdown(&mut self) {
        let timers = &mut self.state.clock_tools;
        if timers.completed_countdown.take().is_some() {
            timers.remaining = None;
            self.drag = Drag::Idle;
            self.refresh();
        }
    }

    pub(super) fn clock_action(&mut self, action: ClockAction, now: u64) -> Vec<Effect> {
        let alert = self.tick_clock(now);
        if self.state.clock_tools.completed_countdown.is_some() {
            return alert.into_iter().collect();
        }
        self.state.clock_tools.apply(action);
        if matches!(action, ClockAction::Open(_)) && self.screen() != Screen::Clock {
            self.open(Screen::Clock);
            return self.arrive_at(Screen::Clock);
        }
        self.refresh();
        Vec::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalcOp { Add, Subtract, Multiply, Divide }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalcKey {
    Digit(u8), Decimal, Add, Subtract, Multiply, Divide, Equals, Clear, Backspace, Percent, Sign,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Calculator {
    display: String,
    expression: String,
    accumulator: Option<f64>,
    operator: Option<CalcOp>,
    waiting: bool,
    error: bool,
}

impl Default for Calculator {
    fn default() -> Self { Self { display: "0".into(), expression: String::new(), accumulator: None, operator: None, waiting: false, error: false } }
}

impl Calculator {
    pub fn display(&self) -> &str { &self.display }

    pub fn expression(&self) -> String {
        let Some(operator) = self.operator else { return self.expression.clone() };
        let symbol = match operator { CalcOp::Add => "+", CalcOp::Subtract => "−", CalcOp::Multiply => "×", CalcOp::Divide => "÷" };
        if self.waiting { format!("{} {symbol}", self.expression) } else { format!("{} {symbol} {}", self.expression, self.display) }
    }

    pub fn press(&mut self, key: CalcKey) {
        if self.error && key != CalcKey::Clear { *self = Self::default(); }
        if self.operator.is_none() && matches!(key, CalcKey::Digit(_) | CalcKey::Decimal | CalcKey::Sign | CalcKey::Percent | CalcKey::Backspace) {
            self.expression.clear();
        }
        match key {
            CalcKey::Digit(d) if d < 10 => {
                if self.waiting || self.display == "0" { self.display.clear(); self.waiting = false; }
                if self.display.len() < 18 { self.display.push(char::from(b'0' + d)); }
            }
            CalcKey::Decimal => {
                if self.waiting { self.display = "0".into(); self.waiting = false; }
                if !self.display.contains('.') { self.display.push('.'); }
            }
            CalcKey::Clear => *self = Self::default(),
            CalcKey::Backspace => {
                if !self.waiting {
                    self.display.pop();
                    if self.display.is_empty() || self.display == "-" { self.display = "0".into(); }
                }
            }
            CalcKey::Sign => {
                if self.waiting && self.operator.is_some() { return; }
                if self.display != "0" {
                    if self.display.starts_with('-') { self.display.remove(0); } else { self.display.insert(0, '-'); }
                }
            }
            CalcKey::Percent => {
                if self.waiting && self.operator.is_some() { return; }
                if let Ok(value) = self.display.parse::<f64>() { self.display = format_value(value / 100.0); }
            }
            CalcKey::Add | CalcKey::Subtract | CalcKey::Multiply | CalcKey::Divide => {
                let op = match key { CalcKey::Add => CalcOp::Add, CalcKey::Subtract => CalcOp::Subtract, CalcKey::Multiply => CalcOp::Multiply, CalcKey::Divide => CalcOp::Divide, _ => unreachable!() };
                let value = self.display.parse::<f64>().unwrap_or(0.0);
                if let (Some(left), Some(previous)) = (self.accumulator, self.operator) {
                    if !self.waiting {
                        let expression = self.expression();
                        if let Some(result) = calculate(left, value, previous) {
                            self.display = format_value(result);
                            self.expression = if expression.len() < 160 { format!("({expression})") } else { self.display.clone() };
                            self.accumulator = Some(result);
                        } else {
                            self.expression = expression;
                            self.operator = None;
                            self.display = "错误".into(); self.error = true; return;
                        }
                    }
                } else {
                    self.accumulator = Some(value);
                    self.expression = self.display.clone();
                }
                self.operator = Some(op);
                self.waiting = true;
            }
            CalcKey::Equals => {
                let expression = self.expression();
                if let (Some(left), Some(op)) = (self.accumulator.take(), self.operator.take()) {
                    let right = self.display.parse::<f64>().unwrap_or(0.0);
                    self.expression = if self.waiting { format!("{expression} {} =", self.display) } else { format!("{expression} =") };
                    if let Some(result) = calculate(left, right, op) { self.display = format_value(result); self.waiting = true; }
                    else { self.display = "错误".into(); self.error = true; }
                }
            }
            CalcKey::Digit(_) => {}
        }
    }
}

fn calculate(left: f64, right: f64, op: CalcOp) -> Option<f64> {
    let result = match op { CalcOp::Add => left + right, CalcOp::Subtract => left - right, CalcOp::Multiply => left * right, CalcOp::Divide if right != 0.0 => left / right, CalcOp::Divide => return None };
    result.is_finite().then_some(result)
}

fn format_value(value: f64) -> String {
    if !value.is_finite() { return "错误".into(); }
    let mut text = format!("{value:.10}");
    while text.contains('.') && text.ends_with('0') { text.pop(); }
    if text.ends_with('.') { text.pop(); }
    if text == "-0" { "0".into() } else { text }
}

pub const GPT_CAPACITIES: [u16; 4] = [64, 128, 256, 512];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GptRestoreInfo {
    pub bytes: u64,
    pub detected: Option<u16>,
    pub compatible: [bool; 4],
    pub already_stock: bool,
}

impl App {
    pub fn gpt_already_stock(&mut self, now: u64) {
        if let Some(Ok(info)) = self.state.gpt_restore.as_mut() {
            info.already_stock = true;
        }
        self.state.part_work = None;
        self.state.confirm = 0.0;
        self.back(now);
    }
}

impl super::State {
    pub fn gpt_restore_choice(&self) -> Option<(u64, u16)> {
        let info = self.gpt_restore.as_ref()?.as_ref().ok()?;
        if info.already_stock { return None; }
        let capacity = self.gpt_capacity.or(info.detected)?;
        let index = GPT_CAPACITIES.iter().position(|&item| item == capacity)?;
        info.compatible[index].then_some((info.bytes, capacity))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Action, Key, Touch, testing::*};

    #[test]
    fn verified_stock_gpt_can_return_home_without_restoring() {
        use crate::app::{Confirm, PartKind};
        let (fonts, device) = (fonts(), info());
        let mut app = App::new(Screen::Home, W, H, PPD);
        app.state.raphael_layout = Some(false);
        app.act(Action::Open(Screen::Advanced), 0);
        assert_eq!(app.act(Action::Open(Screen::GptRestore), 0), vec![Effect::ReadGptRestore]);
        app.state.gpt_restore = Some(Ok(GptRestoreInfo {
            bytes: 121_425_100_800,
            detected: Some(128),
            compatible: [false, true, false, false],
            already_stock: false,
        }));
        assert_eq!(app.state.gpt_restore_choice(), Some((121_425_100_800, 128)));
        app.part_work_started(PartKind::SwitchLayout, false);
        app.gpt_already_stock(10);
        assert_eq!(app.screen(), Screen::GptRestore);
        assert!(app.state.part_work.is_none());
        assert!(app.confirmed(Confirm::RestoreGpt, 10).is_empty());
        assert_eq!(tap(&mut app, &fonts, &device, Action::Dismiss), vec![Effect::Dismiss]);
        assert_eq!(app.screen(), Screen::Home);
    }

    #[test]
    fn file_manager_opens_usb_media_without_unlocking_data() {
        use crate::app::manager::{FileKind, FileLocation, USB_DRIVE, UsbDrive};
        use crate::media::Kind;
        let mut app = App::new(Screen::Tools, W, H, PPD);
        let (fonts, device) = (fonts(), info());
        assert!(!app.state.data.storage_open());
        let actions: Vec<_> = app.frame(&fonts, &device).hits.iter().map(|hit| hit.action).collect();
        assert_eq!(actions, [
            Action::Open(Screen::Clock), Action::Open(Screen::Calculator),
            Action::Open(Screen::FilePlaces), Action::Open(Screen::AeraSettings),
        ]);
        assert!(tap(&mut app, &fonts, &device, Action::Open(Screen::FilePlaces)).is_empty());
        assert_eq!(app.screen(), Screen::FilePlaces);
        app.set_usb_drive(Some(UsbDrive::Shown));
        assert_eq!(tap(&mut app, &fonts, &device, Action::BrowseFiles(FileLocation::Usb)), vec![Effect::ReadDir(USB_DRIVE.into())]);
        app.set_files(USB_DRIVE.into(), Ok(vec![entry("clip.mp4", FileKind::File)]), LISTED);
        assert_eq!(tap(&mut app, &fonts, &device, Action::OpenEntry(0)), vec![Effect::OpenMedia { path: format!("{USB_DRIVE}/clip.mp4"), kind: Kind::Video }]);
        assert_eq!(app.screen(), Screen::Media);
        assert!(!app.state.data.storage_open());
    }

    #[test]
    fn tools_shows_flashlight_first_and_launches_aera_from_its_group() {
        use crate::{app::{AeraCatalog, AeraCatalogEntry, AeraPage, Switch}, widgets::Glyph};
        let mut app = App::new(Screen::Tools, W, H, PPD);
        app.state.raphael_layout = Some(false);
        let (fonts, device) = (fonts(), info());
        assert_eq!(app.frame(&fonts, &device).hits[0].action, Action::ToggleTorch);
        assert_eq!(tap(&mut app, &fonts, &device, Action::ToggleTorch), vec![Effect::Torch(true)]);
        assert!(app.arrive().is_empty());
        assert!(app.act(Action::ScanAera, 0).is_empty());
        assert!(app.frame(&fonts, &device).button.is_none());
        app.data_waiting(None);
        assert!(app.act(Action::ScanAera, 1).is_empty());
        assert!(app.act(Action::SelectAera(0), 1).is_empty());
        assert!(tap(&mut app, &fonts, &device, Action::Open(Screen::AeraSettings)).is_empty());
        assert_eq!(app.screen(), Screen::AeraSettings);
        assert!(app.act(Action::Toggle(Switch::UnofficialAeraPlugins), 2).is_empty());
        assert!(!app.state.allow_unofficial_aera_plugins);
        assert!(tap(&mut app, &fonts, &device, Action::Toggle(Switch::AeraPlugins)).is_empty());
        assert!(tap(&mut app, &fonts, &device, Action::Toggle(Switch::UnofficialAeraPlugins)).is_empty());
        assert!(app.state.allow_unofficial_aera_plugins);
        assert_eq!(app.key(Key::Back, 30), vec![Effect::ScanAera]);
        assert_eq!(app.screen(), Screen::Tools);
        assert_eq!(app.frame(&fonts, &device).button, Some((Glyph::Refresh, Action::ScanAera)));
        assert_eq!(tap_button(&mut app, &fonts, &device, 1000), vec![Effect::ScanAera]);
        app.set_aera_catalog(Ok(AeraCatalog { plugins: vec![
            AeraCatalogEntry { id: "legacy".into(), name: "Legacy".into(), details: "Unsupported".into(), launchable: false, background: false },
            AeraCatalogEntry { id: "example".into(), name: "Example".into(), details: "1.0".into(), launchable: true, background: false },
        ], ..Default::default() }));
        assert!(app.act(Action::SelectAera(0), 1000).is_empty());
        assert!(!app.frame(&fonts, &device).hits.iter().any(|hit| hit.action == Action::SelectAera(0)));
        assert!(app.act(Action::SelectAera(2), 1000).is_empty());
        assert_eq!(tap(&mut app, &fonts, &device, Action::SelectAera(1)), vec![Effect::SelectAera(1)]);
        app.open_aera(AeraPage {
            buttons: vec![crate::app::AeraButton {
                id: 42,
                title: "Example".into(),
                detail: String::new(),
                style: crate::app::AeraButtonStyle::Primary,
                disabled: false,
                icon: crate::app::AeraIcon::Default,
                tile: false,
            }],
            back_action: Some(42),
            ..Default::default()
        });
        assert_eq!(app.screen(), Screen::Aera);
        assert_eq!(tap(&mut app, &fonts, &device, Action::AeraButton(42)), vec![Effect::AeraButton(42)]);
        assert_eq!(app.edge_back(1100), vec![Effect::AeraButton(42)]);
        assert_eq!(app.screen(), Screen::Aera);
        assert_eq!(app.key(Key::Back, 1200), vec![Effect::CloseAera]);
        assert_eq!(app.screen(), Screen::Tools);
        assert_eq!(app.act(Action::SelectAera(1), 1201), vec![Effect::SelectAera(1)]);
        assert!(app.act(Action::Open(Screen::Clock), 1202).is_empty());
        assert_eq!(app.key(Key::Back, 1203), vec![Effect::ScanAera]);
        assert!(app.state.aera_catalog.is_none());
    }

    #[test]
    fn aera_debug_settings_can_revoke_both_permissions_while_storage_is_locked() {
        use crate::app::Switch;
        let mut app = App::new(Screen::Settings, W, H, PPD);
        let (fonts, device) = (fonts(), info());
        assert!(!app.state.data.storage_open());
        assert!(tap(&mut app, &fonts, &device, Action::Open(Screen::AeraSettings)).is_empty());
        assert_eq!(app.screen(), Screen::AeraSettings);
        app.act(Action::Toggle(Switch::AeraPlugins), 1);
        app.act(Action::Toggle(Switch::UnofficialAeraPlugins), 2);
        assert!(app.state.allow_unofficial_aera_plugins);
        app.act(Action::Toggle(Switch::AeraPlugins), 3);
        assert!(!app.state.allow_aera_plugins);
        assert!(!app.state.allow_unofficial_aera_plugins);
    }

    #[test]
    fn aerap_in_files_is_not_a_launch_entry() {
        use crate::app::FileKind;
        let mut app = App::new(Screen::Files, W, H, PPD);
        app.state.files.entries = Ok(vec![entry("example.AERAP", FileKind::File)]);
        assert!(app.act(Action::OpenEntry(0), 0).is_empty());
        assert_eq!(app.screen(), Screen::FileInfo);
    }

    #[test]
    fn aera_metrics_extend_past_three_screens() {
        use crate::app::{AeraPage, AeraRow, AeraTone};
        use crate::pages::{self, Band, Ctx};
        let mut app = App::new(Screen::Files, W, H, PPD);
        app.open_aera(AeraPage {
            rows: (1..=64).map(|id| AeraRow::Metric {
                id,
                title: format!("Metric {id}"),
                value: "Value".into(),
                tone: AeraTone::Normal,
            }).collect(),
            ..Default::default()
        });
        let (fonts, device) = (fonts(), info());
        let height = app.frame(&fonts, &device).canvas.h;
        assert!(height > H * 3);
        let theme = app.theme();
        let band = Band { rows: (height - H, height), cols: (0, W) };
        let context = Ctx { t: &theme, f: &fonts, info: &device, state: &app.state, term: None, band: Some(band) };
        let tail = pages::render(Screen::Aera, &context).canvas;
        assert_eq!(tail.h, height);
        assert_eq!(tail.held(), height - H..height);
    }

    #[test]
    fn aera_page_replacement_drops_the_old_button_highlight() {
        use crate::app::{AeraButton, AeraButtonStyle, AeraIcon, AeraPage, AeraRow, AeraTone};
        let mut app = App::new(Screen::Tools, W, H, PPD);
        app.state.allow_aera_plugins = true;
        app.data_waiting(None);
        let (fonts, device) = (fonts(), info());
        let mut canvas = crate::Canvas::new(W, H);
        app.open_aera(AeraPage {
            title: "System information".into(),
            rows: (1..=32).map(|id| AeraRow::Metric {
                id,
                title: format!("Metric {id}"),
                value: "Ready".into(),
                tone: AeraTone::Normal,
            }).collect(),
            buttons: vec![AeraButton {
                id: 101,
                title: "Live monitor".into(),
                detail: String::new(),
                style: AeraButtonStyle::Primary,
                disabled: false,
                icon: AeraIcon::Default,
                tile: false,
            }],
            ..Default::default()
        });
        app.compose(&mut canvas, &fonts, &device, "12:00", 1000);
        app.top_mut().1 = app.max_scroll();
        app.compose(&mut canvas, &fonts, &device, "12:00", 2000);
        let action = Action::AeraButton(101);
        let (x, y) = spot(&mut app, &fonts, &device, action);
        assert!(y < H as f32);
        app.touch(Touch::Down(x, y), &fonts, 2010);
        assert!(app.row_press.is_some());
        assert!(app.touch(Touch::Up, &fonts, 2020).contains(&Effect::AeraButton(101)));

        app.aera_page(AeraPage { title: "Live monitor".into(), ..Default::default() });
        app.compose(&mut canvas, &fonts, &device, "12:00", 2030);
        assert!(app.row_press.is_none());
    }

    #[test]
    fn aera_text_input_file_picker_and_operation_modals_round_trip() {
        use crate::app::{
            AeraAction, AeraEffect, AeraFilePicker, AeraFilePickerEntry, AeraInputFlags,
            AeraOperationPrompt, AeraPage, AeraRow, Cap,
        };
        let mut app = App::new(Screen::Tools, W, H, PPD);
        app.state.allow_aera_plugins = true;
        app.data_waiting(None);
        let (fonts, device) = (fonts(), info());
        app.open_aera(AeraPage {
            title: "Plugin".into(),
            rows: vec![AeraRow::TextInput {
                id: 9,
                title: "Port".into(),
                value: "80".into(),
                placeholder: "Port".into(),
                flags: AeraInputFlags { number: true, ..Default::default() },
                max_chars: 5,
            }],
            ..Default::default()
        });
        assert!(tap(&mut app, &fonts, &device, Action::Aera(AeraAction::OpenTextInput(9))).is_empty());
        assert_eq!(app.aera_editing_field(), Some(9));
        // Non-digits rejected in number mode.
        assert!(app.act(Action::Type(Cap::Char('a')), 10).is_empty());
        assert!(app.act(Action::Type(Cap::Char('8')), 11).is_empty());
        assert_eq!(
            tap(&mut app, &fonts, &device, Action::Aera(AeraAction::SubmitTextInput)),
            vec![Effect::Aera(AeraEffect::TextInputSubmit { field_id: 9, value: "808".into() })]
        );
        assert_eq!(app.aera_editing_field(), None);

        app.aera_open_file_picker(AeraFilePicker {
            request_id: 17,
            folders: false,
            directory: "/sdcard".into(),
            extensions: vec![".zip".into()],
            entries: Ok(vec![
                AeraFilePickerEntry { name: "Download".into(), path: "/sdcard/Download".into(), is_dir: true },
                AeraFilePickerEntry { name: "rom.zip".into(), path: "/sdcard/rom.zip".into(), is_dir: false },
            ]),
        });
        assert_eq!(
            tap(&mut app, &fonts, &device, Action::Aera(AeraAction::PickNavigate(0))),
            vec![Effect::Aera(AeraEffect::FilePickerBrowse { directory: "/sdcard/Download".into() })]
        );
        assert_eq!(
            tap(&mut app, &fonts, &device, Action::Aera(AeraAction::PickNavigate(1))),
            vec![Effect::Aera(AeraEffect::FilePickerSelect { request_id: 17, path: "/sdcard/rom.zip".into() })]
        );

        app.state.aera.as_mut().unwrap().pending_operation = Some(AeraOperationPrompt {
            request_id: 21,
            title: "Backup?".into(),
            prompt: "Save settings".into(),
            destructive: false,
        });
        assert_eq!(
            tap(&mut app, &fonts, &device, Action::Aera(AeraAction::ApproveOperation(21))),
            vec![Effect::Aera(AeraEffect::OperationDecision { request_id: 21, approved: true })]
        );
    }

    #[test]
    fn calculates_and_chains_four_operations() {
        let mut calc = Calculator::default();
        for key in [CalcKey::Digit(1), CalcKey::Digit(2), CalcKey::Add, CalcKey::Digit(3), CalcKey::Multiply, CalcKey::Digit(4), CalcKey::Equals] { calc.press(key); }
        assert_eq!(calc.display(), "60");
        assert_eq!(calc.expression(), "(12 + 3) × 4 =");
        calc.press(CalcKey::Digit(6));
        assert_eq!(calc.display(), "6");
        assert!(calc.expression().is_empty());
    }

    #[test]
    fn replacing_a_pending_operator_does_not_use_the_left_number_twice() {
        let mut calc = Calculator::default();
        for key in [CalcKey::Digit(2), CalcKey::Add, CalcKey::Multiply, CalcKey::Digit(3)] { calc.press(key); }
        assert_eq!(calc.expression(), "2 × 3");
        calc.press(CalcKey::Equals);
        assert_eq!(calc.display(), "6");
    }

    #[test]
    fn the_calculator_keys_sit_near_the_bottom() {
        let (fonts, device) = (fonts(), info());
        let mut app = App::new(Screen::Calculator, W, H, PPD);
        let frame = app.frame(&fonts, &device);
        assert_eq!(frame.hits.len(), 20);
        for hit in frame.hits.iter().rev().take(4) {
            assert!((H as f32 - hit.rect.y - hit.rect.h - 27.0 * PPD).abs() < 1.0);
        }
    }

    #[test]
    fn bottom_tabs_and_the_running_stopwatch_chip_are_tappable() {
        let (fonts, device) = (fonts(), info());
        let mut app = App::new(Screen::Tools, W, H, PPD);
        tap(&mut app, &fonts, &device, Action::Open(Screen::Clock));
        let dock = app.frame(&fonts, &device).dock.as_ref().unwrap();
        let tab = dock.hits[1].rect;
        let tab_top = H as f32 - dock.canvas.h as f32;
        app.touch(Touch::Down(tab.x + tab.w / 2.0, tab_top + tab.y + tab.h / 2.0), &fonts, 1000);
        app.touch(Touch::Up, &fonts, 1000);
        assert_eq!(app.state.clock_tools.tab, ClockTab::Stopwatch);
        tap_at(&mut app, &fonts, &device, Action::Clock(ClockAction::Toggle(ClockTab::Stopwatch)), 1100);
        app.key(Key::Back, 1200);
        app.tick(2600);
        assert_eq!(app.screen(), Screen::Tools);
        assert_eq!(app.state.clock_tools.seconds(ClockTab::Stopwatch), 1);
        let badge = app.clock_badges(&app.theme()).next().unwrap().1;
        app.frame(&fonts, &device);
        app.touch(Touch::Down(badge.x + badge.w / 2.0, badge.y + badge.h / 2.0), &fonts, 2600);
        app.touch(Touch::Up, &fonts, 2600);
        assert_eq!(app.screen(), Screen::Clock);
        assert_eq!(app.state.clock_tools.tab, ClockTab::Stopwatch);
        app.act(Action::Clock(ClockAction::Toggle(ClockTab::Stopwatch)), 2800);
        assert!(app.clock_badges(&app.theme()).next().is_none());
    }

    #[test]
    fn countdown_and_stopwatch_run_independently_and_count_suspend_time() {
        let mut app = App::new(Screen::Clock, W, H, PPD);
        app.state.vibrate = false;
        app.act(Action::Clock(ClockAction::Adjust { unit: 2, up: true }), 1000);
        app.act(Action::Clock(ClockAction::Adjust { unit: 2, up: true }), 1000);
        app.act(Action::Clock(ClockAction::Toggle(ClockTab::Countdown)), 1000);
        app.act(Action::Clock(ClockAction::Toggle(ClockTab::Stopwatch)), 1000);
        assert_eq!(app.clock_badges(&app.theme()).count(), 2);
        app.act(Action::Clock(ClockAction::Toggle(ClockTab::Countdown)), 1600);
        app.tick(2500);
        assert_eq!(app.state.clock_tools.seconds(ClockTab::Countdown), 2);
        assert_eq!(app.state.clock_tools.milliseconds(ClockTab::Countdown), 1400);
        app.act(Action::Clock(ClockAction::Toggle(ClockTab::Countdown)), 2500);
        app.clock_boottime(2700, 4300);
        assert!(app.tick(2700).is_empty());
        assert!(!app.state.clock_tools.running(ClockTab::Countdown));
        assert_eq!(app.state.clock_tools.seconds(ClockTab::Countdown), 0);
        assert_eq!(app.state.clock_tools.seconds(ClockTab::Stopwatch), 3);
        assert_eq!(app.state.clock_tools.completed_countdown, Some(2000));
        app.dismiss_countdown();
        assert!(app.state.clock_tools.editable());
        assert_eq!(app.state.clock_tools.seconds(ClockTab::Countdown), 2);
    }

    #[test]
    fn stopwatch_renders_milliseconds_to_the_right_at_a_smaller_size() {
        let (fonts, device) = (fonts(), info());
        let mut app = App::new(Screen::Clock, W, H, PPD);
        app.act(Action::Clock(ClockAction::Select(ClockTab::Stopwatch)), 1000);
        app.act(Action::Clock(ClockAction::Toggle(ClockTab::Stopwatch)), 1000);
        app.frame(&fonts, &device);
        app.tick(1123);
        assert_eq!(app.state.clock_tools.next_update(1123, true, app.visible_clock_tab()), Some(1156));
        assert_eq!(app.state.clock_tools.next_update(1123, true, None), Some(2000));

        crate::canvas::watch_texts();
        app.frame(&fonts, &device);
        let drawn = crate::canvas::take_watched().drawn;
        let main = drawn.iter().find(|item| item.text == "00:00").unwrap();
        let fraction = drawn.iter().find(|item| item.text == ".123").unwrap();
        assert!(fraction.left > main.right);
        assert_eq!(fraction.bottom, main.bottom);
        assert!(fraction.top > main.top);
        app.act(Action::Clock(ClockAction::Toggle(ClockTab::Stopwatch)), 1150);
        app.tick(1600);
        assert_eq!(app.state.clock_tools.milliseconds(ClockTab::Stopwatch), 150);
    }

    #[test]
    fn countdown_completion_covers_the_current_page_until_acknowledged() {
        let (fonts, device) = (fonts(), info());
        let mut app = App::new(Screen::Home, W, H, PPD);
        app.open(Screen::Clock);
        app.state.lang = crate::Lang::Hans;
        app.state.vibrate = true;
        app.state.clock_tools.preset = [0, 0, 2];
        app.act(Action::Clock(ClockAction::Toggle(ClockTab::Countdown)), 1000);
        app.key(Key::Back, 1100);
        let mut out = crate::Canvas::new(W, H);
        app.compose(&mut out, &fonts, &device, "12:00", 1500);
        let (x, y) = spot(&mut app, &fonts, &device, Action::Open(Screen::Install));
        app.touch(Touch::Down(x, y), &fonts, 2999);
        assert_eq!(app.tick(3000), vec![Effect::Haptic]);
        assert!(app.tick(3001).is_empty());
        assert!(app.touch(Touch::Up, &fonts, 3001).is_empty());
        assert_eq!(app.screen(), Screen::Home);

        crate::canvas::watch_texts();
        app.compose(&mut out, &fonts, &device, "12:00", 3100);
        let drawn = crate::canvas::take_watched().drawn;
        for label in ["倒计时结束", "计时总时长", "00:02", ".000", "完成"] {
            assert!(drawn.iter().any(|item| item.text == label), "missing {label}");
        }

        let button = crate::pages::countdown_done_button(&app.theme());
        let (x, y) = button.centre();
        app.touch(Touch::Down(x, y), &fonts, 3200);
        app.touch(Touch::Up, &fonts, 3200);
        app.tick(3300);
        assert!(app.state.clock_tools.completed_countdown.is_none());
        assert_eq!(app.screen(), Screen::Home);
    }
    #[test]
    fn handles_decimal_clear_backspace_and_divide_by_zero() {
        let mut calc = Calculator::default();
        for key in [CalcKey::Digit(8), CalcKey::Decimal, CalcKey::Digit(5), CalcKey::Backspace] { calc.press(key); }
        assert_eq!(calc.display(), "8.");
        calc.press(CalcKey::Clear);
        for key in [CalcKey::Digit(4), CalcKey::Divide, CalcKey::Digit(0), CalcKey::Equals] { calc.press(key); }
        assert_eq!(calc.display(), "错误");
    }
}
