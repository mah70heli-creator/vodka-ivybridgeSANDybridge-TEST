use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

pub(crate) mod crash;

use crate::{
    config::{self, Config, PlayStationInput},
    settings::{self, DEFAULT, SETTINGS, Values},
};

#[cfg(all(test, windows))]
use crate::config::GAME_EXE;
mod diagnose;
use diagnose::*;
mod environment;
use crate::platform::LaunchContext;
#[cfg(target_os = "linux")]
pub(crate) use environment::dry_check;
#[cfg(windows)]
pub(crate) use environment::is_managed_larp_env;
pub(crate) use environment::LAUNCH_RT;
use environment::*;
mod evidence;
use evidence::*;
mod output;
pub(crate) use output::Output;
use output::read_lines;
mod plan;
#[cfg(windows)]
pub(crate) use plan::export_playtest_plan;
use plan::*;
mod preparation;
use preparation::*;
mod runner;
use runner::*;
mod runtimes;
pub use runtimes::runtime_dir;
use runtimes::*;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Play,
    Shaders,
    Profile,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Shaders => "Prepare Shaders",
            Self::Profile => "NVIDIA Shader Profile",
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    kind: Kind,
    active: bool,
    message: String,
    done: Option<u64>,
    total: Option<u64>,
    failed: bool,
    cancelled: bool,
    startup_error: Option<StartupError>,
    crash: Option<crash::Crash>,
}

#[derive(Serialize, Clone)]
pub struct Line {
    pub source: &'static str,
    pub text: String,
}

#[derive(Default)]
struct Active {
    kind: Option<Kind>,
    cancelled: bool,
}

#[derive(Clone, Default)]
pub struct Runner {
    active: Arc<Mutex<Active>>,
    pub(crate) history: Arc<Mutex<crate::diagnostics::History>>,
}

pub(crate) use crate::platform::{command, ensure_nvprofile, run_nvprofile_elevated};
#[cfg(all(test, windows))]
use crate::platform::{nvprofile_probe, ps_single_quote};

#[cfg(all(test, windows))]
mod tests_contract;

#[cfg(test)]
mod tests_evidence;
#[cfg(all(test, windows))]
mod tests_launch;
#[cfg(test)]
mod tests_preparation;

#[cfg(all(test, target_os = "linux"))]
mod tests_linux;
