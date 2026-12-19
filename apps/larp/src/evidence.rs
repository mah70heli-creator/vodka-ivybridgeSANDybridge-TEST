//! Opt-in process-bound evidence for Full and Play. This stream is separate
//! from tracing (filtered, asynchronous and potentially lossy).
mod inventory;
mod settings;
mod windows;

use anyhow::{Context, Result, bail, ensure};
use settings::Settings;
use std::{
    env,
    fmt::Write as _,
    io::{self, Write},
    path::Path,
    sync::{Mutex, OnceLock},
};
use windows::{Clock, sha256};

type Device = (String, String, u64, u32);
type Observer = fn(&str, &[(&str, u64)]);
struct Bridge {
    install: fn(Observer, bool),
    device: fn(Option<u32>) -> Option<Device>,
    prepare: fn() -> (bool, u64),
}

fn gpu_bridge() -> Result<Bridge> {
    use larp_gpu::pipeline::{evidence_device, evidence_prepare, install_evidence};
    Ok(Bridge {
        install: install_evidence,
        device: evidence_device,
        prepare: evidence_prepare,
    })
}

fn quote(value: &str) -> String {
    let mut text = String::with_capacity(value.len() + 2);
    text.push('"');
    for c in value.chars() {
        match c {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            '\x08' => text.push_str("\\b"),
            '\x0c' => text.push_str("\\f"),
            c if c < ' ' => write!(text, "\\u{:04x}", c as u32).unwrap(),
            _ => text.push(c),
        }
    }
    text.push('"');
    text
}

struct Stream {
    clock: Clock,
    payload: String,
    digest: String,
}

impl Stream {
    fn emit(&mut self, out: &mut impl Write, event: &str, fields: &str) -> Result<()> {
        let (qpc, utc) = self.clock.stamp()?;
        let line = format!(
            "VODKA_EVIDENCE {{\"event\":{},\"pid\":{},\"processStartUtc\":\"{}\",\"utc\":\"{utc}\",\"qpcNs\":{qpc}{fields}}}\n",
            quote(event),
            std::process::id(),
            self.clock.start
        );
        out.write_all(line.as_bytes())?;
        out.flush()?;
        Ok(())
    }

    fn effective(
        &mut self,
        out: &mut impl Write,
        settings: &str,
        hit: bool,
        fallback: bool,
        reuse: &str,
    ) -> Result<()> {
        self.digest = sha256(settings.as_bytes())?;
        let fields = format!(
            ",\"settings\":{settings},\"settingsSha256\":\"{}\",\"payloadSha256\":\"{}\",\"profileHit\":{hit},\"sourceFallbackTested\":{fallback}{reuse}",
            self.digest, self.payload
        );
        self.emit(out, "effective", &fields)
    }

    fn prepared(
        &mut self,
        out: &mut impl Write,
        pipelines: usize,
        translated: usize,
        writes: u64,
        refused: u64,
        stores: u64,
    ) -> Result<()> {
        let fields = format!(
            ",\"pipelines\":{pipelines},\"translated\":{translated},\"write_failed\":{writes},\
             \"replacement_refused\":{refused},\"shader_store_failures\":{stores}"
        );
        self.emit(out, "end", &fields)
    }
}

pub(crate) struct Launch {
    bridge: Bridge,
    stream: Stream,
    settings: Settings,
    force: bool,
}

fn enabled(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

pub(crate) fn begin(path: &Path, full: bool) -> Result<Option<Launch>> {
    if !enabled(env::var_os("LARP_EVIDENCE_TELEMETRY").as_deref()) {
        return Ok(None);
    }
    let force = enabled(env::var_os("LARP_EVIDENCE_TEST_SOURCE_FALLBACK").as_deref());
    ensure!(
        !full || !force,
        "source fallback proof is only valid on restart"
    );
    let bridge = gpu_bridge()?;
    let payload = inventory::installed()?;
    let ini = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let settings = Settings::resolve(&ini, larp_gpu::console::current(), |k| env::var(k).ok())?;
    let stream = Stream {
        clock: Clock::new()?,
        payload,
        digest: String::new(),
    };
    let launch = Launch {
        bridge,
        stream,
        settings,
        force,
    };
    launch.install(full)?;
    Ok(Some(launch))
}

impl Launch {
    fn install(&self, full: bool) -> Result<()> {
        // Registration can synchronously deliver checkpoints before the
        // gameplay device is available. Full has no Play event stream.
        if !full {
            let play = Play {
                force: self.force,
                ..Play::default()
            };
            PLAY.set(Mutex::new(play))
                .map_err(|_| anyhow::anyhow!("duplicate evidence session"))?;
        }
        (self.bridge.install)(observe, self.force);
        Ok(())
    }

    fn device(&self) -> Result<Device> {
        (self.bridge.device)(self.settings.requested).context("selected GPU evidence unavailable")
    }

    pub(crate) fn device_ready(self) -> Result<()> {
        let device = self.device()?;
        let play = PLAY.get().context("missing evidence session")?;
        let mut play = play.lock().unwrap_or_else(|e| e.into_inner());
        play.pending = Some((self.stream, self.settings, device));
        play.flush_ready(&mut io::stdout().lock())
    }

    pub(crate) fn finish_full(
        mut self,
        pipelines: usize,
        translated: usize,
        stores: u64,
    ) -> Result<()> {
        let device = self.device()?;
        let settings = self.settings.canonical(device, None)?;
        let (hit, writes) = (self.bridge.prepare)();
        let refused = larp_gpu::shader_replace::counts()[1];
        let mut out = io::stdout().lock();
        self.stream.effective(&mut out, &settings, hit, false, "")?;
        self.stream
            .prepared(&mut out, pipelines, translated, writes, refused, stores)
    }
}

static PLAY: OnceLock<Mutex<Play>> = OnceLock::new();

pub(crate) fn startup_output(w: u32, h: u32) {
    let Some(play) = PLAY.get() else {
        return;
    };
    let mut play = play.lock().unwrap_or_else(|e| e.into_inner());
    if play.output.is_none() {
        play.output = Some((w, h));
        if let Err(e) = play.flush_ready(&mut io::stdout().lock()) {
            play.ended = true;
            eprintln!("Runtime evidence error: {e:#}");
        }
    }
}

#[derive(Default)]
struct Play {
    pending: Option<(Stream, Settings, Device)>,
    active: Option<Stream>,
    output: Option<(u32, u32)>,
    reuse: Option<(bool, String)>,
    force: bool,
    checkpoints: Vec<(String, String)>,
    ended: bool,
}

// Forward the existing interval snapshot, never take/reset host counters here.
const SAMPLE: &str = "dropped_count indirect_count pending making late_work order_violations shader_misses \
shader_store_failures made_without no_entry damaged blob_refused write_failed no_blob_from_host \
not_kept_no_room pending_writes replacement_refused listing waiting present frames draws RayTracing \
Bind used capacity card_refused pressure disk_loaded";

fn counter(fields: &[(&str, u64)], key: &str) -> Result<u64> {
    let mut found = fields.iter().filter(|(name, _)| *name == key);
    let value = found
        .next()
        .with_context(|| format!("missing GPU counter {key}"))?
        .1;
    ensure!(found.next().is_none(), "duplicate GPU counter {key}");
    Ok(value)
}

impl Play {
    // Device selection, startup output and the two fences can arrive in
    // any order. Publish the identity before replaying either snapshot.
    fn flush_ready(&mut self, out: &mut impl Write) -> Result<()> {
        let (Some((_, settings, _)), Some((hit, reuse))) = (&self.pending, &self.reuse) else {
            return Ok(());
        };
        if self.ended || (settings.size.is_none() && self.output.is_none()) {
            return Ok(());
        }
        let (mut stream, settings, device) = self.pending.take().unwrap();
        let canonical = settings.canonical(device, self.output)?;
        stream.effective(out, &canonical, *hit, self.force, reuse)?;
        for (name, values) in &self.checkpoints {
            stream.emit(out, name, values)?;
        }
        self.active = Some(stream);
        Ok(())
    }

    fn event(&mut self, out: &mut impl Write, event: &str, fields: &[(&str, u64)]) -> Result<()> {
        if self.ended {
            return Ok(());
        }
        let get = |k| counter(fields, k);
        match event {
            "startup" | "render phases" => {
                if self.checkpoints.iter().any(|(seen, _)| seen == event) {
                    return Ok(());
                }
                let order = get("order_violations")?;
                let refused = larp_gpu::shader_replace::counts()[1];
                let misses = larp_gpu::shader_cache::stats().1;
                let stores = larp_gpu::shader_cache::store_failures();
                let snapshot = format!(
                    ",\"replacement_refused\":{refused},\"shader_misses\":{misses},\
                     \"shader_store_failures\":{stores},\"order_violations\":{order}"
                );
                self.checkpoints.push((event.to_owned(), snapshot));
                if self.checkpoints.len() < 2 {
                    return Ok(());
                }
                // Only the second fence has observed all startup reuse. Keep
                // both snapshots, in arrival order, behind the identity line.
                let hit = get("profile_hit")?;
                let fallback = get("source_fallback_verified")?;
                ensure!(
                    hit <= 1 && fallback == u64::from(self.force) && (!self.force || hit == 1),
                    "unverified source fallback or profile hit"
                );
                let manifest = match get("manifest_current")? {
                    1 => "current",
                    0 => "not-current",
                    _ => bail!("ambiguous manifest state"),
                };
                let reuse = format!(
                    ",\"manifest\":\"{manifest}\",\"entries\":{},\"manifest_skipped\":{}",
                    get("entries")?,
                    get("manifest_skipped")?
                );
                self.reuse = Some((hit == 1, reuse));
                self.flush_ready(out)?;
            }
            "sample" => {
                let Some(stream) = &mut self.active else {
                    return Ok(());
                };
                let mut values = format!(",\"settingsSha256\":\"{}\"", stream.digest);
                for key in SAMPLE.split_ascii_whitespace() {
                    write!(values, ",\"{key}\":{}", get(key)?)?;
                }
                if fields.iter().any(|(k, _)| *k == "gpuPercent") {
                    write!(values, ",\"gpuPercent\":{}", get("gpuPercent")?)?;
                }
                stream.emit(out, event, &values)?;
            }
            "end" => {
                self.ended = true;
                let stream = self
                    .active
                    .as_mut()
                    .context("closed before evidence readiness")?;
                stream.emit(out, "end", "")?;
            }
            _ => bail!("unknown evidence checkpoint"),
        }
        Ok(())
    }
}

fn observe(event: &str, fields: &[(&str, u64)]) {
    let Some(play) = PLAY.get() else {
        return;
    };
    let mut play = play.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = play.event(&mut io::stdout().lock(), event, fields) {
        play.ended = true;
        eprintln!("Runtime evidence error: {e:#}");
    }
}

pub(crate) fn end() {
    observe("end", &[]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_gpu::console::Console;
    use std::{fs, path::PathBuf, process::Command};

    fn device() -> Device {
        (
            "  RTX 4080 \0ignored".into(),
            "32.0.15.7216".into(),
            16384,
            larp_gpu::dlss::DLSS,
        )
    }

    fn options(ini: &str, vars: &[(&str, &str)], console: Console) -> Result<Settings> {
        Settings::resolve(ini, console, |name| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        })
    }

    fn settings() -> Settings {
        let ini = "\u{feff}[picture]\nresolution=1280x720\nframe_rate=40\nvignette=ON\n\
                   texture_detail=1 ; note\nupscaler_mode=performance\ngraphics_quality_preset=3\n\
                   left_stick_curve=quadratic\npanel_scale=125%\nperf_alerts=always";
        let env = [
            ("LARP_RESOLUTION", "1920x1080"),
            ("LARP_FRAME_RATE", "60"),
            ("LARP_UPSCALER_SCALE", "0.6666666666666666"),
            ("LARP_RR", "yes"),
            ("LARP_VSYNC", "TRUE"),
            ("LARP_FRAME_GENERATION", "4"),
            ("LARP_HDR", "1"),
            ("LARP_VIGNETTE", "off"),
            ("LARP_DISPLAY_MODE", "fullscreen"),
            ("LARP_WEATHER", "storm"),
            ("LARP_RAIN_FIX", "on"),
            ("LARP_EVIDENCE_TEST_SOURCE_FALLBACK", "1"),
        ];
        options(ini, &env, Console::SeriesX).unwrap()
    }

    // Generated with proof.canonical and proof.digest on the closed settings object.
    const CANONICAL: &str = r#"{"adapter":"RTX 4080","driver":"32.0.15.7216","fg":true,"frameCap":60,"hdr":true,"height":1080,"internalScale":67,"lazy":false,"overrides":["display_mode=borderless","texture_detail=1 level down","vignette=off"],"preset":"3","profile":"series-x","quality":"quality","rr":true,"sync":true,"time":"track","upscaler":"dlss","vramMB":16384,"weather":"rain","width":1920}"#;
    const DIGEST: &str = "702204e4ba261b426f2a88d9bd4333cb1240b1f78a1e07fb830fa9713dad6f58";

    #[test]
    fn canonical_settings_and_sha_match_proof() {
        let s = settings();
        assert_eq!(s.requested, None);
        let actual = s.canonical(device(), None).unwrap();
        assert_eq!(actual, CANONICAL);
        assert_eq!(sha256(actual.as_bytes()).unwrap(), DIGEST);
        assert_eq!(
            quote("\u{e9}\t\n\"\\\x01\x08\x0c"),
            "\"\u{e9}\\t\\n\\\"\\\\\\u0001\\b\\f\""
        );
    }

    #[test]
    fn ini_only_resolution_is_ignored() {
        let resolve = || options("resolution=1280x720", &[], Console::SeriesX).unwrap();
        assert!(resolve().canonical(device(), None).is_err());
        let text = resolve().canonical(device(), Some((1920, 1080))).unwrap();
        assert!(text.contains(r#""width":1920"#));
        assert!(text.contains(r#""height":1080"#));
    }

    #[test]
    fn local_is_a_lock_name_and_raw_ratio_is_not_rounded_for_choice() {
        let s = options(
            "upscaler=fsr\nupscaler_mode=quality\nframe_rate=30",
            &[
                ("LARP_RESOLUTION", "1280x720"),
                ("LARP_UPSCALER_SCALE", "0.67"),
                ("LARP_LAZY_PIPELINES", "true"),
                ("LARP_FRAME_RATE", "invalid"),
            ],
            Console::SeriesS,
        )
        .unwrap();
        assert_eq!(s.requested, Some(larp_gpu::dlss::FSR));
        let mut gpu = device();
        gpu.3 = larp_gpu::dlss::FSR;
        let text = s.canonical(gpu, None).unwrap();
        for field in [
            r#""preset":"default""#,
            r#""profile":"series-s""#,
            r#""quality":"custom""#,
            r#""internalScale":67"#,
            r#""lazy":true"#,
            r#""overrides":[]"#,
            r#""frameCap":30"#,
            r#""upscaler":"fsr""#,
        ] {
            assert!(text.contains(field), "{text}");
        }
        assert!(!text.contains("local"));
        for (console, quality) in [
            (Console::SeriesS, "quality"),
            (Console::SeriesX, "performance"),
        ] {
            let text = options("", &[], console)
                .unwrap()
                .canonical(device(), Some((1920, 1080)))
                .unwrap();
            assert!(text.contains(&format!("\"quality\":\"{quality}\"")));
        }
    }

    #[test]
    fn weather_combinations_and_missing_inputs() {
        for (fix, label) in [
            (None, "track"),
            (Some("1"), "on"),
            (Some("off"), "off"),
            (Some("true"), "on"),
        ] {
            let vars = fix.map(|v| vec![("LARP_RAIN_FIX", v)]).unwrap_or_default();
            let text = options("", &vars, Console::SeriesX)
                .unwrap()
                .canonical(device(), Some((1920, 1080)))
                .unwrap();
            assert!(text.contains(&format!("\"weather\":\"{label}\"")));
        }
        for (key, value) in [
            ("LARP_WEATHER", "rain"),
            ("LARP_WEATHER", ""),
            ("LARP_RAIN_FIX", "unknown"),
        ] {
            assert!(options("", &[(key, value)], Console::SeriesX).is_err());
        }
        assert!(
            options(
                "",
                &[("LARP_WEATHER", "rain"), ("LARP_RAIN_FIX", "0")],
                Console::SeriesX
            )
            .is_err()
        );
        assert!(options("hdr=1\nhdr=off", &[], Console::SeriesX).is_err());
        assert!(options("hdr=1\0", &[], Console::SeriesX).is_err());
        assert!(
            options("", &[], Console::SeriesX)
                .unwrap()
                .canonical(device(), None)
                .is_err()
        );
        let mut gpu = device();
        gpu.1 = "unknown".into();
        assert!(settings().canonical(gpu, None).is_err());
    }

    #[test]
    fn unset_telemetry_emits_nothing_even_with_fallback_requested() {
        if env::var_os("VODKA_TEST_OPT_OUT_CHILD").is_some() {
            assert!(begin(Path::new("nonexistent"), true).unwrap().is_none());
            assert!(begin(Path::new("nonexistent"), false).unwrap().is_none());
            observe("sample", &[]);
            end();
            return;
        }
        for value in ["yes", "true", "on", " 1", "0", ""] {
            assert!(!enabled(Some(value.as_ref())));
        }
        assert!(enabled(Some("1".as_ref())));
        let result = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "evidence::tests::unset_telemetry_emits_nothing_even_with_fallback_requested",
                "--nocapture",
            ])
            .env_remove("LARP_EVIDENCE_TELEMETRY")
            .env_remove("LARP_EVIDENCE_INVENTORY")
            .env("LARP_EVIDENCE_TEST_SOURCE_FALLBACK", "1")
            .env("VODKA_TEST_OPT_OUT_CHILD", "1")
            .output()
            .unwrap();
        assert!(result.status.success());
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        for log in [&result.stdout, &result.stderr] {
            assert!(!String::from_utf8_lossy(log).contains("VODKA_EVIDENCE "));
        }
    }

    #[test]
    fn absolute_qpc_never_repeats() {
        let mut clock = Clock::new().unwrap();
        let mut prev = 0;
        for _ in 0..1000 {
            let (tick, utc) = clock.stamp().unwrap();
            assert!(tick > prev && utc >= clock.start && utc.ends_with('Z'));
            prev = tick;
        }
    }

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(label: &str) -> Self {
            let dir = env::current_exe().unwrap().parent().unwrap().join(format!(
                "evidence-{label}-{}-{}",
                std::process::id(),
                Clock::new().unwrap().stamp().unwrap().0
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn python(&self, code: &str) -> String {
            let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/evidence");
            let script = format!(
                "import sys,pathlib\nsys.path.insert(0,sys.argv[1])\n\
                 import telemetry,proof\nroot=pathlib.Path(sys.argv[2])\n{code}"
            );
            let output = Command::new("python")
                .args(["-I", "-B", "-c", &script])
                .arg(scripts)
                .arg(&self.0)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn inventory_checks_bytes_digest_and_nested_replacements() {
        let dir = Fixture::new("package");
        let root = &dir.0;
        fs::create_dir_all(root.join("shader-replace/nvidia-od")).unwrap();
        for name in [
            "vodka.exe",
            "vodka-launcher.exe",
            "shader-replace/a.dxil",
            "shader-replace/nvidia-od/b.dxil",
            "data-\u{1f4c1}.bin",
        ] {
            fs::write(root.join(name), b"payload").unwrap();
        }
        let output = dir.python(
            "import json\npkg=proof.package(root,'a'*40,'test','1')\n\
             print(pkg['payloadSha256'])\nprint(json.dumps(pkg))",
        );
        let mut lines = output.lines();
        let expected = lines.next().unwrap();
        let json = lines.next().unwrap();
        fs::write(root.join("unrelated.log"), "ignored").unwrap();
        assert_eq!(inventory::verify(root, json).unwrap(), expected);
        for bad in [
            json.replace(expected, &"0".repeat(64)),
            json.replace("vodka.exe", "../vodka.exe"),
            json.replace("vodka.exe", "NUL.exe"),
            json.replace("vodka.exe", "vodka.exe:alt"),
            json.replacen("\"role\"", "\"path\"", 1),
            format!("{json}0"),
        ] {
            assert!(inventory::verify(root, &bad).is_err());
        }
        let extra = root.join("shader-replace/nvidia-od/extra.bin");
        fs::write(&extra, "new").unwrap();
        assert!(inventory::verify(root, json).is_err());
        fs::remove_file(extra).unwrap();
        fs::write(root.join("shader-replace/nvidia-od/b.dxil"), "changed").unwrap();
        assert!(inventory::verify(root, json).is_err());
    }

    fn stream() -> Stream {
        Stream {
            clock: Clock::new().unwrap(),
            payload: "a".repeat(64),
            digest: String::new(),
        }
    }
    fn play() -> Play {
        Play {
            pending: Some((stream(), settings(), device())),
            force: true,
            ..Play::default()
        }
    }
    const READY: &[(&str, u64)] = &[
        ("order_violations", 0),
        ("profile_hit", 1),
        ("source_fallback_verified", 1),
        ("manifest_current", 1),
        ("entries", 2),
        ("manifest_skipped", 1),
    ];

    #[test]
    fn observer_preserves_early_checkpoints_and_ends_once() {
        // Isolate the process-wide observer and inspect its flushed stdout.
        if env::var_os("VODKA_TEST_OBSERVER_CHILD").is_some() {
            let launch = Launch {
                bridge: Bridge {
                    install: |observer, force| {
                        assert!(force);
                        (gpu_bridge().unwrap().install)(observer, force);
                        observer("render phases", &[("order_violations", 7)]);
                        observer("startup", READY);
                    },
                    device: |_| Some(device()),
                    prepare: || unreachable!(),
                },
                stream: stream(),
                settings: options("", &[], Console::SeriesX).unwrap(),
                force: true,
            };
            launch.install(false).unwrap();
            launch.device_ready().unwrap();
            startup_output(1920, 1080);
            larp_gpu::dlss::nr::clean_exit(1);
            assert!(!PLAY.get().unwrap().lock().unwrap().ended);
            larp_gpu::dlss::nr::clean_exit(0);
            assert!(PLAY.get().unwrap().lock().unwrap().ended);
            end();
            return;
        }
        let result = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "evidence::tests::observer_preserves_early_checkpoints_and_ends_once",
                "--nocapture",
            ])
            .env("VODKA_TEST_OBSERVER_CHILD", "1")
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let stdout = String::from_utf8(result.stdout).unwrap();
        let events: Vec<_> = stdout
            .lines()
            .filter_map(|line| line.split_once("VODKA_EVIDENCE ").map(|(_, json)| json))
            .collect();
        assert_eq!(events.len(), 4, "{stdout}");
        for (line, name) in events
            .iter()
            .zip(["effective", "render phases", "startup", "end"])
        {
            assert!(
                line.starts_with(&format!("{{\"event\":\"{name}\",")),
                "{line}"
            );
        }
        assert!(events[1].contains("\"order_violations\":7"));
        assert!(events[2].contains("\"order_violations\":0"));
    }

    #[test]
    fn unverified_fallback_missing_counters_and_early_close_fail_closed() {
        for (key, value) in [
            ("profile_hit", 0),
            ("source_fallback_verified", 0),
            ("source_fallback_verified", 2),
        ] {
            let mut run = play();
            let mut log = Vec::new();
            let mut fields = READY.to_vec();
            fields.iter_mut().find(|(k, _)| *k == key).unwrap().1 = value;
            run.event(&mut log, "startup", READY).unwrap();
            assert!(run.event(&mut log, "render phases", &fields).is_err());
            assert!(log.is_empty());
        }
        assert!(play().event(&mut Vec::new(), "end", &[]).is_err());
        assert!(play().event(&mut Vec::new(), "startup", &[]).is_err());
    }

    #[test]
    fn ordinary_play_has_no_forced_fallback_and_rejects_incomplete_samples() {
        let mut run = play();
        run.force = false;
        let mut log = Vec::new();
        let mut fields = READY.to_vec();
        fields
            .iter_mut()
            .find(|(k, _)| *k == "source_fallback_verified")
            .unwrap()
            .1 = 0;
        run.event(&mut log, "startup", &fields).unwrap();
        run.event(&mut log, "render phases", &fields).unwrap();
        assert!(String::from_utf8_lossy(&log).contains("\"sourceFallbackTested\":false"));
        assert!(run.event(&mut log, "sample", &[("frames", 1)]).is_err());
        assert!(counter(&[("frames", 1), ("frames", 2)], "frames").is_err());
    }

    #[test]
    fn full_accepts_the_gameplay_console() {
        use clap::Parser;
        let cli = crate::Cli::try_parse_from([
            "vodka",
            "prepare-shaders",
            "--prepare-mode",
            "full",
            "--console",
            "series-s",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            crate::Command::PrepareShaders {
                console: crate::Console::SeriesS,
                ..
            }
        ));
    }

    #[test]
    fn telemetry_py_replays_full_and_play() {
        let dir = Fixture::new("parser");
        let mut log = Vec::new();
        let mut full = stream();
        full.effective(&mut log, CANONICAL, true, false, "")
            .unwrap();
        full.prepared(&mut log, 10, 11, 0, 0, 0).unwrap();
        fs::write(dir.0.join("prepare"), &log).unwrap();
        log.clear();
        let mut run = play();
        run.event(&mut log, "sample", &[]).unwrap();
        run.event(&mut log, "render phases", READY).unwrap();
        run.event(&mut log, "render phases", READY).unwrap();
        run.event(&mut log, "startup", READY).unwrap();
        for present in [25, 50] {
            let mut sample = SAMPLE
                .split_ascii_whitespace()
                .map(|k| {
                    (
                        k,
                        match k {
                            "frames" => 25,
                            "present" => present,
                            "draws" => 2000,
                            "RayTracing" | "Bind" | "capacity" => 100,
                            "used" => 30,
                            "disk_loaded" => 3,
                            _ => 0,
                        },
                    )
                })
                .collect::<Vec<_>>();
            sample.push(("gpuPercent", 80));
            run.event(&mut log, "sample", &sample).unwrap();
        }
        run.event(&mut log, "end", &[]).unwrap();
        run.event(&mut log, "end", &[]).unwrap();
        fs::write(dir.0.join("restart"), log).unwrap();
        dir.python(r#"
for mode in ['prepare','restart']:
    log=(root/mode).read_bytes()
    for role in ['stdout','stderr','victory']:
        (root/role).write_bytes(b'' if role=='stderr' else log)
    refs=[proof.reference(root,role,role) for role in ['stdout','stderr','victory']]
    rows=telemetry.records(root,refs)
    start=rows[0]
    s=start['settings']
    proof.schema(s,'settings')
    assert proof.digest(s)==start['settingsSha256']
    lock=dict(name='local',settings=s)
    lock['sha256']=proof.digest(lock)
    assert proof.profile_settings(lock,local=True)==s
    assert start['profileHit'] and start['sourceFallbackTested']==(mode=='restart')
    if mode=='restart':
        assert start['manifest']=='current' and start['entries']==2 and start['manifest_skipped']==1
    p=dict(mode=mode,pid=start['pid'],processStartUtc=start['processStartUtc'],endedUtc=rows[-1]['utc'],
           settingsSha256=proof.digest(s),package=dict(payloadSha256='a'*64),
           telemetry=dict(samples=2,logSha256=refs[-1]['sha256'],startQpcNs=rows[-3]['qpcNs'] if mode=='restart' else 0,
                          endQpcNs=rows[-2]['qpcNs']-1))
    assert len(telemetry.parse(root,dict(payload=p,artifacts=refs)))==2
"#);
    }
}
