use super::*;

pub(super) fn progress(text: &str) -> Option<(u64, u64)> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("PROGRESS ") {
        let (done, total) = rest.split_whitespace().next()?.split_once('/')?;
        let (done, total): (u64, u64) = (done.parse().ok()?, total.parse().ok()?);
        return (total > 0).then_some((done.min(total), total));
    }
    if let Some(rest) = text.strip_prefix("programs ") {
        let (done, total) = rest.trim().split_once(" translated of ")?;
        let (done, total): (u64, u64) = (
            done.parse().ok()?,
            total.split_whitespace().next()?.parse().ok()?,
        );
        return (total > 0).then_some((done.min(total), total));
    }
    None
}

// prepare-shaders can return success without doing useful work. PROGRESS
// includes skips, and Fast and policy exclusions can legitimately make no
// pipelines. Correlate the final stdout report with explicit stderr diagnostics
// in either order, scoped to this child only.
#[derive(Default)]
pub(super) struct Preparation {
    report: Option<(u64, u64, u64)>,
    malformed: bool,
    cache_errors: u64,
    mesh: u64,
    failures: u64,
    pub(super) no_shaders: Option<u64>,
    pub(super) no_pipelines: bool,
    pub(super) rejected_pipeline: bool,
    pub(super) unsupported_mesh: bool,
    pub(super) cache_error: bool,
    pub(super) console_rejected: bool,
}

impl Preparation {
    pub(super) fn count(text: &str) -> Option<u64> {
        if text.len() > 20 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    }

    pub(super) fn summary(text: &str) -> Option<(u64, u64, u64)> {
        let report = text.strip_prefix("prepared ")?.trim_start();
        if report == "0/0 shaders (no shader containers found)" {
            return Some((0, 0, 0));
        }
        let (counts, rest) = report.split_once(" shaders (")?;
        let (prepared, total) = counts.split_once('/')?;
        let (cached, rest) = rest.split_once(" cached, ")?;
        let (translated, rest) = rest.split_once(" newly translated, ")?;
        let (pipelines, rest) = rest.split_once(" pipelines, ")?;
        let skipped = Self::count(rest.strip_suffix(" skipped)")?)?;
        Self::count(cached)?;
        Self::count(translated)?;
        let prepared = Self::count(prepared)?;
        let total = Self::count(total)?;
        let pipelines = Self::count(pipelines)?;
        (prepared.checked_add(skipped)? == total).then_some((prepared, total, pipelines))
    }

    pub(super) fn observe(&mut self, line: &Line) {
        if line.source == "stdout" {
            if let Some((prepared, total, pipelines)) = Self::summary(&line.text) {
                self.report = Some((prepared, total, pipelines));
                self.no_shaders = (prepared == 0).then_some(total);
                self.no_pipelines = pipelines == 0;
            } else if line.text.starts_with("prepared ") {
                self.malformed = true;
            }
        } else if line.source == "stderr" {
            let Some((count, message)) = line
                .text
                .strip_prefix("Shader preparation: ")
                .and_then(|rest| rest.split_once(' '))
            else {
                return;
            };
            if !count.starts_with('0')
                && let Some(n) = Self::count(count).filter(|n| *n > 0)
            {
                match message {
                    "shader cache errors." => self.cache_errors = n,
                    "mesh pipeline checks unsupported on this device." => self.mesh = n,
                    s if s.starts_with("pipeline checks failed.") => self.failures = n,
                    _ => {}
                }
                self.cache_error |= message == "shader cache errors.";
                self.rejected_pipeline |= message.starts_with("pipeline checks failed.");
                self.unsupported_mesh |=
                    message == "mesh pipeline checks unsupported on this device.";
            }
        }
    }

    pub(super) fn incomplete(&self) -> bool {
        self.cache_error
            || self.no_shaders.is_some()
            || (self.no_pipelines && (self.rejected_pipeline || self.unsupported_mesh))
    }
}

impl Preparation {
    /// The wrapper may merge stdout and stderr. Only parse exact preparation
    /// records from that combined stream, never crash evidence.
    pub(super) fn combined(&mut self, line: &Line) {
        let source = if line.text.starts_with("Shader preparation: ") {
            "stderr"
        } else if line.text.starts_with("prepared ") {
            "stdout"
        } else {
            return;
        };
        if line.source != source {
            self.observe(&Line {
                source,
                text: line.text.clone(),
            });
        }
    }

    pub(super) fn outcome(&self, mode: &str) -> (bool, String) {
        if self.cache_errors > 0 {
            return (
                true,
                format!(
                    "{} shader cache errors. Check free space and write access.",
                    self.cache_errors
                ),
            );
        }
        if self.failures > 0 {
            return (
                true,
                format!("{} pipeline checks failed. See log.", self.failures),
            );
        }
        if self.malformed {
            return (true, "Invalid preparation summary. Check the log.".into());
        }
        let Some((done, total, pipelines)) = self.report else {
            return (
                true,
                "No preparation summary received. Check the log.".into(),
            );
        };
        if total == 0 {
            return (true, "No shaders found. Check the game folder.".into());
        }
        if done == 0 {
            return (true, "No shaders translated. Check the log.".into());
        }
        let skipped = total - done;
        let deferred = "Pipelines will compile during play.";
        if skipped > 0 {
            let detail = if mode == "fast" { deferred } else { "See log." };
            return (
                false,
                format!("{done} translated, {skipped} skipped. {detail}"),
            );
        }
        if mode == "fast" {
            return (false, format!("Translation complete. {deferred}"));
        }
        if self.mesh > 0 {
            return (
                false,
                format!(
                    "Translation complete. {pipelines} pipelines validated. {} mesh pipeline checks unsupported on this device.",
                    self.mesh
                ),
            );
        }
        if pipelines == 0 {
            return (true, "No pipelines confirmed. Check the log.".into());
        }
        (
            false,
            format!("{done} shaders prepared. {pipelines} pipelines validated."),
        )
    }
}
