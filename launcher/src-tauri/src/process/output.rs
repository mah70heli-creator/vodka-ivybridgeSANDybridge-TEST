use super::*;
use std::{borrow::Cow, sync::LazyLock};

const TRUNCATED: &str = " [truncated]";

// Adapted from joshdude/PengVIn (GPL-3.0-or-later), 988fe7da and 92932246.
// https://git.gtahub.st/joshdude/PengVIn
// Strip complete CSI controls (including SGR) only at the log boundary. Keep
// raw evidence for startup and preparation, and never consume the next line.
fn plain_logs(lines: &[Line]) -> Cow<'_, [Line]> {
    static CSI: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?:\x1b\[|\x{9b})[0-?]*[ -/]*[@-~]").unwrap());
    let mut plain = Cow::Borrowed(lines);
    for (i, line) in lines.iter().enumerate() {
        if !line.text.contains(['\x1b', '\u{9b}']) {
            continue;
        }
        // A truncated CSI could otherwise absorb the marker's opening bracket.
        let body = line.text.strip_suffix(TRUNCATED).unwrap_or(&line.text);
        if let Cow::Owned(mut text) = CSI.replace_all(body, "") {
            text.push_str(&line.text[body.len()..]);
            plain.to_mut()[i].text = text;
        }
    }
    plain
}

pub(super) fn read_lines(stream: impl Read, source: &'static str, output: mpsc::SyncSender<Line>) {
    let mut reader = BufReader::new(stream);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        const LIMIT: u64 = 16 * 1024;
        match (&mut reader).take(LIMIT).read_until(b'\n', &mut bytes) {
            Ok(0) => break,
            Ok(_) => {
                if bytes.len() == LIMIT as usize && bytes.last() != Some(&b'\n') {
                    // Drain a single oversized record without parsing its suffix as evidence.
                    if reader.skip_until(b'\n').is_err() {
                        break;
                    }
                    bytes.extend_from_slice(TRUNCATED.as_bytes());
                }
                let text = String::from_utf8_lossy(&bytes)
                    .trim_end_matches(['\n', '\r'])
                    .to_owned();
                if output.send(Line { source, text }).is_err() {
                    break;
                }
            }
            Err(error) => {
                let _ = output.send(Line {
                    source,
                    text: format!("Reading process output: {error}"),
                });
                break;
            }
        }
    }
}

pub(crate) struct Output {
    pub(super) installation: crate::instance::Installation,
    pub(super) app: AppHandle,
    pub(super) log: File,
    pub(super) status: Status,
    pub(super) history: Arc<Mutex<crate::diagnostics::History>>,
}

impl Output {
    pub(crate) fn message(&mut self, message: impl Into<String>) {
        self.status.message = message.into();
        let _ = self.app.emit("process-status", &self.status);
    }

    pub(super) fn lines(&mut self, lines: &[Line]) {
        let lines = plain_logs(lines);
        for line in lines.iter() {
            let _ = writeln!(self.log, "[{}] {}", line.source, line.text);
        }
        let events: Vec<_> = lines
            .iter()
            .map(|line| {
                crate::diagnostics::LogEvent::new(line, self.status.kind, self.status.failed)
            })
            .collect();
        self.history
            .lock()
            .unwrap()
            .record(&events, self.status.crash.as_ref());
        let _ = self.app.emit("process-log", &events);
    }

    pub(crate) fn note(&mut self, text: impl Into<String>) {
        self.lines(&[Line {
            source: "launcher",
            text: text.into(),
        }]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Line {
        Line {
            source: "stderr",
            text: text.into(),
        }
    }

    #[test]
    fn colored_logs_match_plain_queries_without_changing_evidence() {
        let lines = [
            line("\x1b[?25l🔎 \x1b[1;32mshader_misses\x1b[0m=\u{9b}38:5:2m0\x1b[m"),
            line("unchanged [31m"),
        ];
        let plain = plain_logs(&lines);
        assert!(plain[0].text.contains("shader_misses=0"));
        assert_eq!(plain[0].text, "🔎 shader_misses=0");
        assert_eq!(plain[0].source, "stderr");
        assert_eq!(plain[1].text, lines[1].text);
        assert!(lines[0].text.contains('\x1b'));
        assert!(matches!(plain_logs(&plain), Cow::Borrowed(_)));
    }

    #[test]
    fn incomplete_controls_do_not_consume_neighboring_text_or_lines() {
        let lines = [
            line("a\x1b[31"),
            line("mshader_misses=0\x1b"),
            line("\x1b[12💡\x1b[0mOK"),
            line("\x1b[0mOK\x1b[31 [truncated]"),
        ];
        let plain = plain_logs(&lines);
        assert_eq!(plain[0].text, lines[0].text);
        assert_eq!(plain[1].text, lines[1].text);
        assert_eq!(plain[2].text, "\x1b[12💡OK");
        assert_eq!(plain[3].text, "OK\x1b[31 [truncated]");
    }
}
