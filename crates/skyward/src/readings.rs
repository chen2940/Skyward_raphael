//! The phone's readings taken on a thread of their own, so the screen keeps
//! up: the battery's driver takes milliseconds to answer each read.

use anyhow::{Context, Result};
use skyward_config::DeviceConfig;
use skyward_info::{Battery, DeviceInfo};
use skyward_sys::worker::{self, Told};
use std::fs::File;
use std::os::fd::RawFd;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

/// The battery is read this often, and at once when asked; all the
/// readings every so many times instead.
const BATTERY_EVERY: Duration = Duration::from_secs(1);
const ALL_EVERY: u32 = 30;

pub enum Reading {
    /// The battery, and when reading it started.
    Battery(Result<Option<Battery>>, Instant),
    /// All the readings, and when taking them started.
    All(Box<Result<DeviceInfo>>, Instant),
    SystemKernel(Result<Option<String>>),
}

enum Ask {
    Now,
    SystemKernel,
    Active(bool),
}

pub struct Readings {
    taken: Told<Reading>,
    asks: Sender<Ask>,
    active: bool,
}

impl Readings {
    /// Start taking the readings of the phone `cfg` describes, the first a
    /// second from now. The thread ends once the screen lets them go.
    pub fn start(cfg: &DeviceConfig) -> Result<Readings> {
        let (tell, taken) = worker::telling().context("make the readings' wake pipe")?;
        let (asks, asked) = mpsc::channel::<Ask>();
        let cfg = cfg.clone();
        thread::Builder::new()
            .name("readings".into())
            .spawn(move || {
                let mut ticks = 0u32;
                let mut active = true;
                loop {
                    let mut at_once = false;
                    let mut system_kernel = false;
                    let first = if active {
                        match asked.recv_timeout(BATTERY_EVERY) {
                            Ok(msg) => Some(msg),
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    } else {
                        match asked.recv() {
                            Ok(msg) => Some(msg),
                            Err(_) => return,
                        }
                    };
                    let mut handle = |msg: Ask| {
                        match msg {
                            Ask::Now => at_once = true,
                            Ask::SystemKernel => system_kernel = true,
                            Ask::Active(on) => {
                                if on && !active {
                                    at_once = true;
                                }
                                active = on;
                            }
                        }
                    };
                    if let Some(msg) = first {
                        handle(msg);
                        while let Ok(msg) = asked.try_recv() {
                            handle(msg);
                        }
                        if system_kernel && !tell.tell(Reading::SystemKernel(installed_kernel(&cfg))) {
                            return;
                        }
                        if !at_once {
                            continue;
                        }
                    }
                    if !at_once {
                        ticks += 1;
                    }
                    let at = Instant::now();
                    let reading = if !at_once && ticks.is_multiple_of(ALL_EVERY) {
                        Reading::All(Box::new(skyward_info::collect(&cfg)), at)
                    } else {
                        Reading::Battery(skyward_info::battery_now(), at)
                    };
                    if !tell.tell(reading) {
                        return;
                    }
                }
            })
            .context("start the readings thread")?;
        Ok(Readings { taken, asks, active: true })
    }

    /// Readable while readings wait.
    pub fn fd(&self) -> RawFd {
        self.taken.fd()
    }

    /// Read the battery at once.
    pub fn ask(&self) {
        self.asks.send(Ask::Now).expect("the readings thread runs while its readings are taken");
    }

    pub fn ask_system_kernel(&self) {
        self.asks.send(Ask::SystemKernel).expect("the readings thread runs while its readings are taken");
    }

    /// Pause periodic polling while the screen is off, keeping immediate
    /// event-driven reads active.
    pub fn set_active(&mut self, active: bool) {
        if self.active != active {
            self.active = active;
            self.asks.send(Ask::Active(active)).expect("the readings thread runs while its readings are taken");
        }
    }

    /// The readings taken since the last call.
    pub fn taken(&self) -> Vec<Reading> {
        self.taken.take()
    }
}

fn installed_kernel(cfg: &DeviceConfig) -> Result<Option<String>> {
    let path = if cfg.device.ab {
        let slot = skyward_block::slot_suffix()?.as_deref().and_then(skyward_vab::Slot::from_suffix)
            .context("no current Android boot slot")?;
        Path::new(skyward_block::BY_NAME).join(format!("boot{}", slot.suffix()))
    } else if cfg.device.codename == "raphael" {
        crate::raphael_parts::device("boot")?
    } else {
        Path::new(skyward_block::BY_NAME).join("boot")
    };
    let boot = File::open(&path).with_context(|| format!("open {}", path.display()))?;
    skyward_bootimg::kernel_release(boot).with_context(|| format!("read kernel release from {}", path.display()))
}
