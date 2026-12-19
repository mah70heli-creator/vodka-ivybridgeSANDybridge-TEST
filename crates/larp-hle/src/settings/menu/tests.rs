use super::*;
use crate::modules::gameinput::mnk;
use crate::settings::{QUEUED, file, state};
use change::change;
use input::{poll, poll_with_pad_ids};
use larp_game::settings::{Target as OptionTarget, When};
use larp_overlay::{Point, settings::{Control, Row}};
use pointer::Pointer;

// Run tests that touch the camera, GPU settings or live controls in a fresh
// process. Never let a test initialize the player's bindings store.
fn isolated(extra: &[(&str, &str)]) -> bool {
    const CHILD: &str = "LARP_TEST_MENU_CHILD";
    let current = std::thread::current();
    let name = current.name().unwrap();
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, name)
        .env("LARP_MNK", "0")
        .envs(extra.iter().copied())
        .output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed;"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

fn open_menu() -> State {
    State {
        path: Default::default(),
        file: file::File::parse(""),
        opts: Vec::new(),
        menu: Menu { open: true, ..Menu::default() },
        manager: None,
        live: false,
        applied: false,
    }
}

fn select(s: &mut State, tab: Tab, item: Item) {
    s.menu.page = Tab::ALL.iter().position(|&t| t == tab).unwrap();
    s.menu.positions[s.menu.page].item = Some(item);
    s.menu.reveal = true;
    s.menu.shown = Some(view::build(s));
    assert_eq!(s.menu.selected(), Some(item));
}

fn menu_with_options() -> State {
    let mut s = open_menu();
    s.opts = crate::settings::options(&s.path, &s.file);
    for opt in &mut s.opts {
        opt.env = None;
    }
    s
}

#[test]
fn close_returns_gameplay_at_the_deadline_and_tracks_only_the_original_press() {
    for (action, keys) in [(TOGGLE, &[0x79][..]), (BACK, &[0x1b][..]), (PAD_BACK, &[][..])] {
        let mut s = open_menu();
        assert!(poll(&mut s, action, true, keys));
        assert!(!s.menu.open);
        assert!(poll(&mut s, action, true, keys));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        let mut moving = keys.to_vec();
        moving.push(b'W');
        assert!(!poll(&mut s, action | UP, true, &moving));
        assert_eq!(s.menu.swallow.as_ref().unwrap().sources, action);
        assert!(!poll(&mut s, UP, true, b"W"));
        assert!(s.menu.swallow.is_none());
        assert!(!poll(&mut s, 0, false, &[]));
        assert!(!poll(&mut s, BACK, true, &[0x1b]));
    }
}

#[test]
fn closing_back_follows_only_continuous_visible_connections() {
    use crate::modules::gameinput::back_sample;
    let sample = |reports: &[(u64, bool)]| back_sample(true, Some((1, true)), true, reports);
    let hid = sample(&[(8, true)]);
    let replaced = sample(&[(7, true), (8, false)]);
    let disconnected = sample(&[(7, true)]);
    let overlap = back_sample(false, Some((1, true)), false, &[(8, true)]);
    let host = back_sample(false, Some((1, true)), false, &[]);
    let script = back_sample(false, None, true, &[]);
    let script_on_idle_pad = back_sample(false, Some((1, false)), true, &[]);
    assert_eq!(script_on_idle_pad.held, SCRIPT_BACK);
    let both = back_sample(false, Some((1, true)), true, &[]);
    assert_eq!(hid.held, PAD_BACK << 4);
    assert_eq!(sample(&[(7, false), (8, true)]).held, 0);
    assert_eq!(both.held, PAD_BACK | SCRIPT_BACK);
    assert_eq!(overlap.held, PAD_BACK | (PAD_BACK << 4));
    let read = |s: &mut State, b: BackPads| poll_with_pad_ids(s, b.held, b.held != 0, &[], b.ids);
    for (first, next, last, taken) in [
        (hid, hid, hid, true),
        (hid, replaced, replaced, false),
        (hid, replaced, hid, false),
        (hid, disconnected, disconnected, false),
        (overlap, host, host, true),
        (overlap, hid, hid, true),
        (host, both, script, false),
        (script, both, host, false),
        (script_on_idle_pad, both, host, false),
        (both, script, script, true),
        (host, host, back_sample(false, Some((2, true)), false, &[]), false),
        (both, hid, hid, false),
    ] {
        let mut s = open_menu();
        assert!(read(&mut s, first));
        assert!(!s.menu.open);
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now() + Duration::from_secs(3600);
        assert!(read(&mut s, next));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!read(&mut s, last));
        assert_eq!(s.menu.swallow.is_some(), taken, "{first:?} -> {next:?} -> {last:?}");
    }
}

fn poll_back(s: &mut State, sources: u32) -> bool {
    let keys: &[u8] = if sources & BACK != 0 { &[0x1b] } else { &[] };
    poll(s, sources, sources != 0, keys)
}

#[test]
fn back_handoff_without_a_neutral_poll_keeps_only_the_grace_period() {
    for (first, second) in [(BACK, PAD_BACK), (PAD_BACK, BACK), (PAD_BACK, PAD_BACK << 1)] {
        let mut s = open_menu();
        assert!(poll_back(&mut s, first));
        assert!(!s.menu.open);
        assert!(poll_back(&mut s, second));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!poll_back(&mut s, second));
        assert!(s.menu.swallow.is_none());
    }
}

#[test]
fn back_handoff_during_overlap_waits_only_for_continuous_closing_presses() {
    for (first, second) in [(BACK, PAD_BACK), (PAD_BACK, BACK), (PAD_BACK << 4, PAD_BACK << 1)] {
        let mut s = open_menu();
        assert!(poll_back(&mut s, first));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!poll_back(&mut s, first | second));
        assert_eq!(s.menu.swallow.as_ref().unwrap().sources, first);
        assert!(!poll_back(&mut s, second));
        assert!(s.menu.swallow.is_none());

        // Both closed together. Once released, the first button cannot
        // take over again when the second is finally released.
        let mut s = open_menu();
        assert!(poll_back(&mut s, first | second));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!poll_back(&mut s, second));
        assert!(!poll_back(&mut s, first | second));
        assert_eq!(s.menu.swallow.as_ref().unwrap().sources, second);
        assert!(!poll_back(&mut s, first));
        assert!(s.menu.swallow.is_none());
    }
}

#[test]
fn a_neutral_poll_releases_immediately_but_drift_and_unrelated_holds_are_bounded() {
    let mut s = open_menu();
    assert!(poll(&mut s, TOGGLE, true, &[0x79]));
    assert!(!poll(&mut s, 0, false, &[]));
    assert!(!poll(&mut s, 0, true, b"W"));

    // A trigger or mild drift contributes only to "anything". Larger
    // left-stick drift also contributes a menu direction.
    for (held, keys) in [(0, &[][..]), (UP, &[][..]), (0, &b"W"[..]), (BACK, &[0x1b][..])] {
        let mut s = open_menu();
        assert!(poll(&mut s, TOGGLE | held, true, &[0x79]));
        assert!(poll(&mut s, held, true, keys));
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!poll(&mut s, held, true, keys));
        assert!(s.menu.swallow.is_none());
        assert!(!poll(&mut s, held, true, keys));
    }
}

#[test]
fn reopening_cancels_the_previous_hold_and_a_new_back_press_is_not_the_old_one() {
    let mut s = open_menu();
    assert!(poll(&mut s, TOGGLE, true, &[0x79]));
    assert!(poll(&mut s, 0, true, &[]));
    assert!(poll(&mut s, TOGGLE, true, &[0x79]));
    assert!(s.menu.open && s.menu.swallow.is_none());
    assert!(poll(&mut s, 0, false, &[]));

    assert!(poll(&mut s, PAD_BACK, true, &[]));
    assert!(poll(&mut s, 0, true, &[]));
    s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
    assert!(!poll(&mut s, PAD_BACK, true, &[]));
}

#[test]
fn escape_cancels_even_when_confirm_releases_in_the_same_poll() {
    for confirm in [0, CONFIRM] {
        let mut s = open_menu();
        s.menu.rebind = Some(Rebind { wait_release: true, ..Default::default() });
        assert!(poll(&mut s, CONFIRM, true, &[0x0d]));
        assert!(poll(&mut s, confirm | BACK, true, &[0x1b]));
        assert!(s.menu.open && s.menu.rebind.is_none());
        assert_eq!(s.menu.status.as_ref().map(|s| s.text.as_str()), Some("Rebind cancelled."));
        assert!(poll(&mut s, BACK, true, &[0x1b, b'K']));
        assert!(s.menu.open && s.menu.rebind.is_none());
    }
}

#[test]
fn escape_beats_a_fresh_key_and_click_on_release_or_during_rebind() {
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN;

    // The bindings store and mouse queue are process-wide. An empty file
    // loads built-in defaults. Block the atomic writer even on regression.
    const CHILD: &str = "LARP_TEST_REBIND_ESCAPE";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = std::env::temp_dir().join(format!("larp-rebind-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("bindings.ini");
        std::fs::File::create_new(&path).unwrap();
        let blocker = path.with_extension("ini.new");
        std::fs::create_dir(&blocker).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env(CHILD, &root)
            .env("LARP_MNK", "1")
            .env("LARP_MNK_BINDINGS", &path)
            .env("LARP_DATA_DIR", &path)
            .output();
        std::fs::remove_dir(blocker).unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
        let output = output.unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let root = std::path::PathBuf::from(root);
    let path = root.join("bindings.ini");
    assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
    assert_eq!(std::env::var_os("LARP_MNK_BINDINGS").as_deref(), Some(path.as_os_str()));
    assert!(path.is_file() && path.with_extension("ini.new").is_dir());
    assert_eq!(mnk::bindings_path(), Some(path));

    for (capturing, click) in [(false, false), (true, false), (true, true)] {
        let mut s = open_menu();
        select(&mut s, Tab::KeyBindings, Item::Control(Id::Bind(0)));
        assert!(poll(&mut s, CONFIRM, true, &[0x0d, b'W']));
        assert!(s.menu.rebind.as_ref().unwrap().wait_release);
        if capturing {
            assert!(poll(&mut s, 0, true, b"W"));
            assert!(!s.menu.rebind.as_ref().unwrap().wait_release);
        }
        if click {
            assert_eq!(mnk::window_message(std::ptr::null_mut(), WM_LBUTTONDOWN, 0, 0), Some(0));
        }
        // K precedes Escape so ordinary first-key selection would try to save.
        assert!(poll(&mut s, BACK, true, &[b'W', b'K', 0x1b]));
        assert!(s.menu.open && s.menu.rebind.is_none());
        // A save attempt, including a failed one, reports a different note.
        assert_eq!(s.menu.status.as_ref().map(|s| s.text.as_str()), Some("Rebind cancelled."));
        assert_eq!(mnk::take_rebind_mouse_vk(), None);
        assert!(poll(&mut s, BACK, true, &[b'W', b'K', 0x1b]));
        assert!(s.menu.open);

        // Start another edit without releasing W or K. Neither key nor
        // the cancelled click may complete it, even after both keys lift.
        assert!(poll(&mut s, CONFIRM, true, &[0x0d, b'W', b'K']));
        assert!(poll(&mut s, 0, true, b"WK"));
        assert!(poll(&mut s, 0, true, b"WK"));
        assert!(poll(&mut s, 0, false, &[]));
        let rb = s.menu.rebind.as_mut().unwrap();
        assert!(!rb.wait_release);
        assert_eq!(rb.next_key(b"K"), Some(b'K'));
        assert!(poll(&mut s, BACK, true, &[0x1b]));
        assert_eq!(s.menu.status.as_ref().map(|s| s.text.as_str()), Some("Rebind cancelled."));
    }
}

#[test]
fn rebind_skips_fullscreen_in_either_release_order_but_accepts_standalone_keys() {
    for alt in [0x12, 0xA4, 0xA5] {
        for last in [alt, 0x0D] {
            let mut rb = Rebind::default();
            assert_eq!(rb.next_key(&[alt]), None);
            assert_eq!(rb.next_key(&[alt, 0x0D]), None);
            assert_eq!(rb.next_key(&[last]), None);
            assert_eq!(rb.next_key(&[]), None);
            assert_eq!(rb.next_key(&[0x0D]), Some(0x0D));
        }
        let mut rb = Rebind::default();
        assert_eq!(rb.next_key(&[alt]), None);
        assert_eq!(rb.next_key(&[]), Some(alt));
    }
}

#[test]
fn rebind_ignores_preexisting_keys_and_f10_can_always_close() {
    let mut s = open_menu();
    s.menu.rebind = Some(Rebind { wait_release: true, ..Default::default() });
    assert!(poll(&mut s, CONFIRM, true, &[0x0d, b'W']));
    assert!(poll(&mut s, 0, true, b"W"));
    let rb = s.menu.rebind.as_mut().unwrap();
    assert!(!rb.wait_release);
    assert_eq!(rb.next_key(b"W"), None);
    assert_eq!(rb.next_key(&[b'W', 0x10, b'K']), Some(b'K'));
    assert_eq!(rb.next_key(&[]), None);
    assert_eq!(rb.next_key(b"W"), Some(b'W'));
    // Escape cancels the rebind. A held Escape must not close the menu too.
    assert!(poll(&mut s, BACK, true, &[0x1b]));
    assert!(s.menu.open && s.menu.rebind.is_none());
    assert!(poll(&mut s, BACK, true, &[0x1b]));
    assert!(s.menu.open);
    assert!(poll(&mut s, BACK | TOGGLE, true, &[0x1b, 0x79]));
    assert!(!s.menu.open);
    for wait_release in [false, true] {
        let mut s = open_menu();
        s.menu.rebind = Some(Rebind { wait_release, ..Default::default() });
        assert!(poll(&mut s, CONFIRM | TOGGLE, true, &[0x0d, 0x79]));
        assert!(!s.menu.open && s.menu.rebind.is_none());
        s.menu.swallow.as_mut().unwrap().deadline = Instant::now();
        assert!(!poll(&mut s, TOGGLE, true, &[0x79]));
        assert_eq!(s.menu.swallow.as_ref().unwrap().sources, TOGGLE);
        assert!(!poll(&mut s, CONFIRM, true, &[0x0d]));
    }
}

#[test]
fn reflection_quality_waits_for_restart_in_both_directions() {
    use crate::settings::{BLOCK_SIZE, applying, load};
    use std::sync::atomic::Ordering;

    if !isolated(&[]) { return }
    let root = std::env::temp_dir().join(format!("larp-reflections-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("settings.ini");
    std::fs::write(&path, "[untested]\nreflection_quality = default\n").unwrap();
    let apply = |title: i32| {
        let mut block = [0u8; BLOCK_SIZE];
        block[0x4c4..0x4c8].copy_from_slice(&title.to_le_bytes());
        // SAFETY: this test owns a complete, writable settings block.
        unsafe { applying(block.as_mut_ptr()) };
        i32::from_le_bytes(block[0x4c4..0x4c8].try_into().unwrap())
    };
    load(path.clone());
    assert_eq!(apply(0), 0);
    for (choice, saved, title, current, next) in [
        (Some(3), "ultra", 0, 0, 3),
        (Some(0), "low", 1, 3, 0),
        (None, "default", 1, 0, 1),
    ] {
        {
            let mut guard = state();
            let s = guard.as_mut().unwrap();
            s.live = true;
            let i = s.opts.iter().position(|o| o.def.key == "reflection_quality").unwrap();
            change(s, i, choice);
            let opt = &s.opts[i];
            assert!(matches!(opt.when(s.live), When::Start(_)));
            assert_ne!(opt.wanted, opt.running);
            assert_eq!(opt.queued, None);
            assert!(!QUEUED.load(Ordering::Acquire));
        }
        assert_eq!(apply(title), current);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("[untested]\nreflection_quality = {saved}\n")
        );
        load(path.clone());
        assert_eq!(apply(1), next);
    }

    let mut guard = state();
    let s = guard.as_mut().unwrap();
    s.live = true;
    for (key, when) in [("mirror_quality", When::Reset), ("particle_quality", When::Now)] {
        let i = s.opts.iter().position(|o| o.def.key == key).unwrap();
        assert_eq!(s.opts[i].when(s.live), when);
        change(s, i, Some(1));
        assert_eq!(s.opts[i].queued, Some(Some(1)));
        assert!(QUEUED.swap(false, Ordering::AcqRel));
    }
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn upscaler_mode_default_resets_without_baking_in_the_profile() {
    use crate::console::{self, Console};
    if !isolated(&[]) { return }
    let mut s = open_menu();
    s.path = std::env::temp_dir().join(format!("larp-upscaler-menu-{}.ini", std::process::id()));
    let contents = "[picture]\nupscaler = off\nupscaler_mode = performance\n";
    std::fs::write(&s.path, contents).unwrap();
    s.file = file::File::parse(contents);
    s.opts = crate::settings::options(&s.path, &s.file);
    let i = s.opts.iter().position(|o| o.def.target == OptionTarget::UpscalerScale).unwrap();
    s.opts[i].env = None;

    for (profile, label) in [
        (Console::SeriesX, "default (performance)"),
        (Console::SeriesS, "default (quality)"),
        (Console::SeriesX, "default (performance)"),
    ] {
        console::set(profile);
        assert_eq!(s.opts[i].text(None), label);

        assert_eq!(s.opts[i].text(s.opts[i].wanted), "performance");
    }
    console::set(Console::SeriesS);
    assert!(!larp_gpu::dlss::native_available());
    let performance = s.opts[i].wanted;
    let native = s.opts[i].def.choices.iter().position(|c| c.text == "native").unwrap();
    s.opts[i].wanted = Some(native);
    let steps = change::Steps::option(&s, &s.opts[i]);
    assert!(!steps.order.contains(&native));
    assert_eq!(s.opts[i].def.choices[steps.order[steps.at.unwrap()]].text, "quality");
    assert_eq!(s.opts[i].wanted, Some(native));
    s.opts[i].wanted = performance;
    let mut request = 0_u8;
    larp_gpu::dlss::reset_hooked(&raw mut request as usize);
    larp_gpu::dlss::render_thread_hooked();
    assert_eq!(s.opts[i].when(s.live), When::Reset);
    for choice in [None, performance, None] {
        change(&mut s, i, choice);
        assert_eq!(s.opts[i].running, choice);
        assert_eq!(s.opts[i].text(choice), if choice.is_some() { "performance" } else { "default (quality)" });
        let saved = std::fs::read_to_string(&s.path).unwrap();
        assert!(saved.contains("upscaler = off"));
        assert_eq!(crate::settings::options(&s.path, &file::File::parse(&saved))[i].running, choice);
    }
    std::fs::remove_file(s.path).unwrap();
}

#[test]
fn rain_fix_changes_live_and_reset_restores_the_launcher_default() {
    if !isolated(&[]) { return }
    let mut s = open_menu();
    s.path = std::env::temp_dir().join(format!("larp-rain-menu-{}.ini", std::process::id()));
    let contents = "[picture]\nrain_fix = default\n; keep\n";
    std::fs::write(&s.path, contents).unwrap();
    s.file = file::File::parse(contents);
    s.opts = crate::settings::options(&s.path, &s.file);
    let i = s.opts.iter().position(|o| o.def.target == OptionTarget::RainFix).unwrap();

    assert_eq!(s.opts[i].when(false), When::Now);
    assert_eq!(s.opts[i].written(), None);
    for (pick, expected) in [(Some(1), Some(true)), (Some(0), Some(false)), (None, None)] {
        change(&mut s, i, pick);
        assert_eq!(crate::settings::rain_fix(), expected);
        let saved = std::fs::read_to_string(&s.path).unwrap();
        assert!(saved.contains("; keep"));
        let reread = crate::settings::options(&s.path, &file::File::parse(&saved));
        assert_eq!(reread[i].running, pick);
    }
    std::fs::remove_file(s.path).unwrap();
}

#[test]
fn neural_rendering_round_trips_launcher_and_f10_choices() {
    if !isolated(&[]) { return }
    use crate::settings::options;
    use larp_gpu::dlss::nr;

    let mut s = open_menu();
    s.path = std::env::temp_dir().join(format!("larp-nr-menu-{}.ini", std::process::id()));
    let launcher = "[picture]\nneural_rendering = off\nneural_rendering_scale = 75%\n; keep\n";
    std::fs::write(&s.path, launcher).unwrap();
    s.file = file::File::parse(launcher);
    s.opts = options(&s.path, &s.file);
    let find = |target| s.opts.iter().position(|o| o.def.target == target).unwrap();
    let on = find(OptionTarget::NeuralRendering);
    let scale = find(OptionTarget::NeuralRenderingScale);
    for index in [on, scale] {
        let opt = &s.opts[index];

        assert_eq!(opt.when(false), When::Now);
        crate::settings::ours(opt.def, opt.written());
    }
    assert!(!nr::asked());
    assert_eq!(nr::scale(), 0.75);
    change(&mut s, on, Some(1));
    change(&mut s, scale, Some(2));
    assert!(nr::asked());
    assert_eq!(nr::scale(), 0.5);
    let saved = std::fs::read_to_string(&s.path).unwrap();
    assert!(saved.contains("; keep"));
    let reread = options(&s.path, &file::File::parse(&saved));
    assert_eq!(reread[on].written(), Some(1.0));
    assert_eq!(reread[scale].written(), Some(0.5));
    change(&mut s, on, None);
    change(&mut s, scale, None);
    assert!(!nr::asked());
    assert_eq!(nr::scale(), 1.0);
    std::fs::remove_file(s.path).unwrap();
}

fn press(s: &mut State, key: u32) {
    let now = s.menu.sampled.unwrap_or_else(Instant::now);
    assert!(input::poll_at(s, key, true, &[], now));
    assert!(input::poll_at(s, 0, false, &[], now));
}

#[test]
fn pad_settings_and_f7_still_work_without_mouse_and_keyboard() {
    if !isolated(&[("LARP_PROMPTS", "dualsense")]) { return }
    assert!(!mnk::enabled());
    let mut s = menu_with_options();
    s.path = std::env::temp_dir().join(format!("larp-pad-menu-{}.ini", std::process::id()));
    std::fs::write(&s.path, "[picture]\n; keep\n").unwrap();
    let key = "right_stick_curve";
    select(&mut s, Tab::Controls, Item::Option(key));
    press(&mut s, RIGHT);
    press(&mut s, DOWN);
    let opt = option(&s, key).unwrap();
    assert!(opt.running.is_some() && opt.running == opt.wanted && opt.queued.is_none());
    press(&mut s, UP);
    press(&mut s, RESET);
    assert_eq!(option(&s, key).unwrap().running, None);
    select(&mut s, Tab::Controls, Item::Control(Id::InvertY));
    press(&mut s, CONFIRM);
    assert!(s.menu.status.as_ref().unwrap().problem && s.menu.pending.is_none());
    select(&mut s, Tab::Controls, Item::Control(Id::PromptStyle));
    let v = s.menu.shown.as_ref().unwrap();
    let Row::Setting(row) = &v.rows[v.selected] else { panic!() };
    assert_eq!(row.control, Control::Fixed("PlayStation".into()));
    assert_eq!(row.tag, Some("Environment".into()));
    assert!(!v.info.reset && v.info.about.contains("LARP_PROMPTS"));
    for action in [Action::Step(-1), Action::Reset] {
        assert!(!act(&mut s, action, Instant::now()));
    }
    assert!(poll(&mut s, BACK, true, &[]));
    assert!(!poll(&mut s, 0, false, &[]));
    for on in [true, false] {
        assert!(!poll(&mut s, FIRST_PERSON, true, &[]));
        assert_eq!(crate::firstperson::on(), on);
        assert!(!poll(&mut s, 0, false, &[]));
    }
    assert!(std::fs::read_to_string(&s.path).unwrap().contains("; keep"));
    std::fs::remove_file(s.path).unwrap();
}

#[test]
fn tabs_wrap_and_remember_the_selection_and_scroll() {
    if !isolated(&[]) { return }
    let mut s = menu_with_options();
    s.menu.shown = Some(view::build(&mut s));
    let mut positions = Vec::new();
    for tab in Tab::ALL {
        assert_eq!(Tab::ALL[s.menu.page], tab);
        press(&mut s, UP);
        let view = s.menu.shown.as_ref().unwrap();
        assert_eq!(view.selected, s.menu.items.len() - 1);
        positions.push((s.menu.selected(), view.scroll));
        press(&mut s, NEXT_PAGE);
    }
    assert_eq!(s.menu.page, 0);
    assert!(positions.iter().any(|p| p.1 > 0.0));
    for pos in positions.into_iter().rev() {
        press(&mut s, PREV_PAGE);
        assert_eq!((s.menu.selected(), s.menu.shown.as_ref().unwrap().scroll), pos);
    }
}

#[test]
fn dependent_rows_follow_the_preview_and_environment_pins_block_edits() {
    let mut s = menu_with_options();
    let hdr = Item::Option("hdr");
    select(&mut s, Tab::Display, hdr);
    assert!(s.menu.items.contains(&Some(Item::Option("gamma"))));
    press(&mut s, CONFIRM);
    assert_eq!(s.menu.selected(), Some(hdr));
    assert_eq!(s.menu.shown_index(hdr), Some(1));
    assert_eq!(change::effective(&s, option(&s, "hdr").unwrap()), Some(1.0));
    assert!(!s.menu.items.contains(&Some(Item::Option("gamma"))));
    assert!(s.menu.items.contains(&Some(Item::Option("hdr_peak_brightness"))));
    assert_eq!(option(&s, "hdr").unwrap().wanted, None);
    s.menu.pending = None;
    s.opts.iter_mut().find(|o| o.def.key == "hdr").unwrap().env = Some(("on".into(), 1.0));
    let v = view::build(&mut s);
    let Row::Setting(row) = &v.rows[v.selected] else { panic!() };
    assert_eq!(row.tag, Some("Environment".into()));
    assert_eq!(row.control, Control::Fixed("On".into()));
    assert!(!v.info.reset && v.info.about.contains("LARP_HDR"));
    for key in [CONFIRM, LEFT, RESET] {
        press(&mut s, key);
        assert!(s.menu.pending.is_none());
        assert_eq!(option(&s, "hdr").unwrap().wanted, None);
    }
}

#[test]
fn repeat_pause_selection_tab_close_and_reset_commit_the_last_step() {
    let mut s = menu_with_options();
    let key = "reflection_quality";
    s.path = std::env::temp_dir().join(format!("larp-step-{}.ini", std::process::id()));
    s.opts.iter_mut().find(|o| o.def.key == key).unwrap().title = Some(0.0);
    select(&mut s, Tab::Advanced, Item::Option(key));
    assert!(s.menu.shown.as_ref().unwrap().status.as_ref().unwrap().problem);
    let start = Instant::now();
    let held = |s: &mut State, ms| input::poll_at(s, RIGHT, true, &[], start + Duration::from_millis(ms));
    assert!(held(&mut s, 0));
    assert!(held(&mut s, 349));
    assert_eq!(s.menu.pending.as_ref().unwrap().index, 1);
    assert!(held(&mut s, 350));
    assert_eq!(s.menu.pending.as_ref().unwrap().index, 2);
    assert!(input::poll_at(&mut s, 0, false, &[], start + Duration::from_millis(749)));
    assert!(!s.path.exists());
    assert!(input::poll_at(&mut s, 0, false, &[], start + Duration::from_millis(750)));
    assert_eq!(option(&s, key).unwrap().wanted, Some(2));
    assert_eq!(option(&s, key).unwrap().running, None);
    press(&mut s, LEFT);
    press(&mut s, DOWN);
    assert_eq!(option(&s, key).unwrap().wanted, Some(1));
    press(&mut s, UP);
    press(&mut s, RESET);
    assert_eq!(option(&s, key).unwrap().wanted, None);
    assert!(std::fs::read_to_string(&s.path).unwrap().contains("reflection_quality = default"));
    press(&mut s, RIGHT);
    press(&mut s, NEXT_PAGE);
    assert_eq!(option(&s, key).unwrap().wanted, Some(1));
    press(&mut s, PREV_PAGE);
    press(&mut s, RIGHT);
    assert!(input::poll_at(&mut s, TOGGLE, true, &[], start + Duration::from_millis(751)));
    assert!(!s.menu.open && s.menu.pending.is_none());
    assert_eq!(option(&s, key).unwrap().wanted, Some(2));
    assert!(std::fs::read_to_string(&s.path).unwrap().contains("reflection_quality = high"));
    std::fs::remove_file(&s.path).unwrap();
}

#[test]
fn mouse_uses_the_displayed_rows_and_drags_outside_until_release_or_focus_loss() {
    if !isolated(&[]) { return }
    use crate::settings::first_person_fov;
    let mut s = menu_with_options();
    let path = std::env::temp_dir().join(format!("larp-menu-drag-{}.ini", std::process::id()));
    let text = "[picture]\nfirst_person = on\n; keep\nfirst_person_fov = 91\n";
    std::fs::write(&path, text).unwrap();
    s.path = path.clone();
    s.file = file::File::parse(text);
    s.opts = crate::settings::options(&path, &s.file);
    for o in &mut s.opts {
        o.env = None;
    }
    let item = Item::Option("first_person_fov");
    select(&mut s, Tab::Display, item);
    // Put just the two controls in a fake view. Discover their actual hit
    // boxes from the layout, without copying its row heights or track bounds.
    let mut v = s.menu.shown.take().unwrap();
    let switch = Item::Option("first_person");
    let i = s.menu.items.iter().position(|&i| i == Some(switch)).unwrap();
    v.rows = vec![v.rows[i].clone(), v.rows[v.selected].clone()];
    v.scroll = 0.0;
    v.selected = 1;
    s.menu.items = vec![Some(switch), Some(item)];
    let find = |x, target: fn(Target) -> bool| (0..640).map(|y| Point::new(x, y as f32))
        .find(|&p| v.target(p).is_some_and(target)).unwrap();
    let above = find(80.0, |t| t == Target::Row(0));
    let slider = find(560.0, |t| matches!(t, Target::Slider(1, _)));
    s.menu.shown = Some(v);
    let now = Instant::now();
    assert!(!mouse::handle(&mut s, Pointer::default(), above, now));
    assert_eq!(s.menu.selected(), Some(item));
    let moved = Pointer { moved: true, ..Pointer::default() };
    assert!(mouse::handle(&mut s, moved, above, now));
    assert_eq!(s.menu.selected(), Some(switch));
    let down = Pointer { down: true, pressed: true, ..moved };
    assert!(mouse::handle(&mut s, down, slider, now));
    assert_eq!(s.menu.selected(), Some(item));
    assert!(mouse::handle(&mut s, Pointer { down: true, ..moved }, Point::new(2000.0, -10.0), now));
    assert_eq!(first_person_fov(), Some(120.0));
    assert_eq!(s.file.text(), text);
    assert!(mouse::handle(&mut s, Pointer { released: true, ..moved }, Point::new(2000.0, -10.0), now));
    assert!(s.menu.drag.is_none() && s.menu.pending.is_none());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text.replace("91", "120"));

    // Saving through a file as its own parent fails. Roll back the preview.
    s.path = path.join("settings.ini");
    assert!(mouse::handle(&mut s, down, slider, now));
    assert_ne!(first_person_fov(), Some(120.0));
    assert!(mouse::poll(&mut s, None, now));
    assert!(s.menu.drag.is_none() && s.menu.status.as_ref().unwrap().problem);
    assert_eq!(first_person_fov(), Some(120.0));
    s.path = path.clone();
    assert!(act(&mut s, Action::Reset, now));
    assert_eq!(first_person_fov(), None);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text.replace("91", "default"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn settings_mouse_clicks_the_displayed_switch_and_scrolls_both_ways() {
    if !isolated(&[]) { return }
    let mut s = menu_with_options();
    s.path = std::env::temp_dir().join(format!("larp-menu-click-{}.ini", std::process::id()));
    std::fs::write(&s.path, "").unwrap();
    let switch = Item::Option("first_person");
    select(&mut s, Tab::Display, switch);
    let view = s.menu.shown.as_ref().unwrap();
    let row = view.selected;
    let y = (0..larp_overlay::settings::SIZE.height as i32).step_by(4)
        .find(|&y| view.target(Point::new(80.0, y as f32)) == Some(Target::Row(row))).unwrap();
    let at = (0..larp_overlay::settings::SIZE.width as i32).step_by(8)
        .map(|x| Point::new(x as f32, y as f32 + 18.0))
        .find(|&p| view.target(p) == Some(Target::Switch(row))).unwrap();
    let now = Instant::now();
    let hover = Pointer { moved: true, ..Pointer::default() };
    assert!(mouse::handle(&mut s, hover, at, now));
    assert_eq!(s.menu.hover, Some(Target::Switch(row)));
    let click = Pointer { pressed: true, released: true, ..Pointer::default() };
    assert!(mouse::handle(&mut s, click, at, now));
    change::flush(&mut s);
    assert!(std::fs::read_to_string(&s.path).unwrap().contains("first_person = on"));
    let mut view = view::build(&mut s);
    view.scroll = 0.0;
    let step = view.scroll_most().min(100.0);
    assert!(step > 0.0);
    s.menu.shown = Some(view);
    let scroll = |wheel| Pointer { wheel, ..Pointer::default() };
    assert!(mouse::handle(&mut s, scroll(1), at, now));
    assert_eq!(s.menu.positions[s.menu.page].scroll, step);
    assert_eq!(s.menu.hover, None);
    s.menu.shown.as_mut().unwrap().scroll = step;
    assert!(mouse::handle(&mut s, scroll(-1), at, now));
    assert_eq!(s.menu.positions[s.menu.page].scroll, 0.0);
    std::fs::remove_file(s.path).unwrap();
}

#[test]
fn a_setting_that_only_appeared_is_not_edited_when_the_change_before_it_is_not_saved() {
    if !isolated(&[]) { return }
    use crate::settings::first_person_fov;
    let mut s = menu_with_options();
    let parent = std::env::temp_dir().join(format!("larp-menu-unsaved-{}", std::process::id()));
    std::fs::write(&parent, "").unwrap();
    s.path = parent.join("settings.ini"); // A file as its parent: no save succeeds.
    let (switch, fov) = (Item::Option("first_person"), Item::Option("first_person_fov"));
    select(&mut s, Tab::Display, switch);
    press(&mut s, CONFIRM);
    let i = s.menu.items.iter().position(|&i| i == Some(fov)).unwrap();
    let view = s.menu.shown.as_ref().unwrap();
    let at = (0..640).map(|y| Point::new(560.0, y as f32))
        .find(|&p| matches!(view.target(p), Some(Target::Slider(row, _)) if row == i)).unwrap();
    let click = Pointer { down: true, pressed: true, moved: true, ..Pointer::default() };
    assert!(mouse::handle(&mut s, click, at, Instant::now()));
    assert_eq!(s.menu.selected(), Some(switch));
    assert!(s.menu.status.as_ref().unwrap().problem);
    assert!(s.menu.pending.is_none() && s.menu.drag.is_none());
    assert_eq!(first_person_fov(), None);
    std::fs::remove_file(parent).unwrap();
}

#[test]
fn losing_focus_disarms_the_keyboard_reset_and_refreshes_its_prompt() {
    if !isolated(&[]) { return }
    let mut s = menu_with_options();
    s.menu.armed = true;
    select(&mut s, Tab::KeyBindings, Item::Control(Id::ResetDefaults));
    let prompt = |s: &State| {
        let view = s.menu.shown.as_ref().unwrap();
        let Row::Setting(row) = &view.rows[view.selected] else { panic!() };
        row.control.clone()
    };
    assert_eq!(prompt(&s), Control::Button("Press again to reset".into()));
    input::suspend_at(&mut s, Instant::now());
    assert!(s.menu.open && !s.menu.armed);
    assert_eq!(prompt(&s), Control::Button("Reset".into()));
}

#[test]
fn losing_focus_ends_a_rebind_and_ignores_what_is_still_held_on_return() {
    if !isolated(&[]) { return }
    let mut s = menu_with_options();
    select(&mut s, Tab::KeyBindings, Item::Control(Id::Bind(0)));
    s.menu.rebind = Some(Rebind::default());
    input::suspend_at(&mut s, Instant::now());
    assert!(s.menu.open && s.menu.rebind.is_none());
    let page = s.menu.page;
    assert!(poll(&mut s, NEXT_PAGE | TOGGLE | PAD_BACK, true, b"W"));
    assert!(s.menu.open && s.menu.page == page);
    assert!(poll(&mut s, 0, false, &[]));
    assert!(poll(&mut s, NEXT_PAGE, true, &[]));
    assert_ne!(s.menu.page, page);
}

#[test]
fn advanced_defaults_include_the_draw_distance() {
    let mut s = menu_with_options();
    for (key, title) in [("grass_lod", 1.0), ("lod_scale", 1.0), ("small_cull_threshold", 1.0)] {
        s.opts.iter_mut().find(|o| o.def.key == key).unwrap().title = Some(title);
    }
    let shown = |s: &State, key| change::effective(s, option(s, key).unwrap()).unwrap();
    assert_eq!(shown(&s, "grass_lod"), 1.0);
    let draw = s.opts.iter_mut().find(|o| o.def.target == OptionTarget::DrawScale).unwrap();
    draw.running = draw.def.choices.iter().position(|c| c.value == 0.5);
    assert!(draw.running.is_some());
    assert_eq!(["grass_lod", "lod_scale", "small_cull_threshold"].map(|key| shown(&s, key)), [0.5, 0.5, 2.0]);
}

#[test]
fn choosing_xess_frame_generation_waits_for_the_next_start() {
    let mut s = menu_with_options();
    let opt = s.opts.iter_mut().find(|o| o.def.target == OptionTarget::FrameGenerator).unwrap();
    let at = |text| opt.def.choices.iter().position(|c| c.text == text);
    let (fsr, xess) = (at("fsr"), at("xess"));
    opt.wanted = xess;
    assert!(matches!(opt.when(false), When::Start(_)));
    opt.wanted = fsr;
    assert_eq!(opt.when(false), When::Now);
}

#[test]
fn panel_edits_preview_before_save_round_trip_and_reset() {
    if !isolated(&[]) { return }
    use overlay::PanelPosition::*;
    let mut s = menu_with_options();
    s.path = std::env::temp_dir().join(format!("larp-overlays-{}.ini", std::process::id()));
    let text = "[picture]\n; keep\npanel_position = default\nmenu_scale = default\noverlay_opacity = default\n";
    std::fs::write(&s.path, text).unwrap();
    let state = || (overlay::panel_position(), overlay::menu_scale(), overlay::overlay_opacity());
    let defaults = (TopLeft, 100, 80);
    assert_eq!(state(), defaults);
    let now = Instant::now();
    for (key, action, saved, expected) in [
        ("panel_position", Action::Step(1), "top-right", (TopRight, 100, 80)),
        ("panel_position", Action::Fraction(1.0), "bottom-right", (BottomRight, 100, 80)),
        ("menu_scale", Action::Fraction(0.125), "80%", (TopLeft, 80, 80)),
        ("menu_scale", Action::Fraction(1.0), "115%", (TopLeft, 115, 80)),
        ("overlay_opacity", Action::Fraction(0.0), "40%", (TopLeft, 100, 40)),
        ("overlay_opacity", Action::Step(1), "85%", (TopLeft, 100, 85)),
    ] {
        assert!(file::default_text().contains(&format!("{key} = default\n")));
        select(&mut s, Tab::Display, Item::Option(key));
        assert!(act(&mut s, action, now));
        assert_eq!(state(), expected);
        assert_eq!(std::fs::read_to_string(&s.path).unwrap(), text);
        assert!(act(&mut s, Action::Release, now));
        let changed = std::fs::read_to_string(&s.path).unwrap();
        assert_eq!(changed, text.replace(&format!("{key} = default"), &format!("{key} = {saved}")));
        let opts = crate::settings::options(&s.path, &file::File::parse(&changed));
        let opt = opts.iter().find(|o| o.def.key == key).unwrap();
        assert_eq!(opt.def.choices[opt.running.unwrap()].text, saved);
        assert!(act(&mut s, Action::Reset, now));
        assert_eq!(state(), defaults);
        assert_eq!(std::fs::read_to_string(&s.path).unwrap(), text);
        assert!(!QUEUED.load(std::sync::atomic::Ordering::Acquire));
    }
    let path = s.path.clone();
    s.path = path.join("settings.ini");
    assert!(act(&mut s, Action::Fraction(0.0), now));
    assert_eq!(overlay::overlay_opacity(), 40);
    assert!(!change::flush(&mut s));
    assert_eq!(state(), defaults);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn overlay_environment_overrides_are_fixed_and_leave_the_file_alone() {
    if !isolated(&[
        ("LARP_PANEL_POSITION", "BOTTOM-LEFT"), ("LARP_MENU_SCALE", "0.85"), ("LARP_OVERLAY_OPACITY", "55%"),
    ]) { return }
    let mut s = open_menu();
    let text = "[picture]\npanel_position = top-right\nmenu_scale = 110%\noverlay_opacity = 95%\n";
    s.file = file::File::parse(text);
    s.opts = crate::settings::options(&s.path, &s.file);
    for (key, label) in [("panel_position", "Bottom left"), ("menu_scale", "85%"), ("overlay_opacity", "55%")] {
        let opt = option(&s, key).unwrap();
        crate::settings::ours(opt.def, opt.written());
        select(&mut s, Tab::Display, Item::Option(key));
        let v = s.menu.shown.as_ref().unwrap();
        let Row::Setting(row) = &v.rows[v.selected] else { panic!() };
        assert_eq!(row.control, Control::Fixed(label.into()));
        assert!(!act(&mut s, Action::Reset, Instant::now()));
        assert!(!act(&mut s, Action::Step(1), Instant::now()));
    }
    assert_eq!(overlay::panel_position(), overlay::PanelPosition::BottomLeft);
    assert_eq!(overlay::menu_scale(), 85);
    assert_eq!(overlay::overlay_opacity(), 55);
    assert_eq!(s.file.text(), text);
}

#[test]
fn dragging_menu_size_keeps_the_row_captured_through_redraw_and_release() {
    if !isolated(&[]) { return }
    let mut s = menu_with_options();
    s.path = std::env::temp_dir().join(format!("larp-resize-menu-{}.ini", std::process::id()));
    let text = "[picture]\nmenu_scale = default\n";
    std::fs::write(&s.path, text).unwrap();
    let item = Item::Option("menu_scale");
    select(&mut s, Tab::Display, item);
    let v = s.menu.shown.as_ref().unwrap();
    let at = (0..640).map(|y| Point::new(560.0, y as f32))
        .find(|&p| matches!(v.target(p), Some(Target::Slider(i, _)) if i == v.selected)).unwrap();
    let now = Instant::now();
    let down = Pointer { down: true, moved: true, ..Pointer::default() };
    assert!(mouse::handle(&mut s, Pointer { pressed: true, ..down }, at, now));
    for (x, size) in [(0.0, 75), (2000.0, 115), (0.0, 75)] {
        s.menu.shown = Some(view::build(&mut s));
        mouse::handle(&mut s, down, Point::new(x, -20.0), now);
        assert_eq!(s.menu.selected(), Some(item));
        assert!(s.menu.drag.is_some());
        assert_eq!(overlay::menu_scale(), size);
        assert_eq!(std::fs::read_to_string(&s.path).unwrap(), text);
    }
    let up = Pointer { released: true, ..Pointer::default() };
    assert!(mouse::handle(&mut s, up, Point::new(0.0, -20.0), now));
    assert!(s.menu.drag.is_none() && s.menu.pending.is_none());
    assert_eq!(std::fs::read_to_string(&s.path).unwrap(), text.replace("default", "75%"));
    std::fs::remove_file(s.path).unwrap();
}

/// The reported RTX 3070 session: frame generation off at launch, DLSS not
/// loaded, then DLSS and 2x to 4x picked while the game runs.
#[test]
fn f10_never_shows_unloaded_dlss_frame_generation_as_active() {
    use larp_gpu::dlssfg::{Blocked, Cap, Live};
    if !isolated(&[]) { return }
    let mut s = menu_with_options();
    s.path = std::env::temp_dir().join(format!("larp-frame-gen-{}.ini", std::process::id()));
    std::fs::write(&s.path, "[picture]\nframe_generation = default\nframe_generator = default\n").unwrap();
    let two = Cap { most: 2, known: true };
    s.menu.frame_gen = Live {
        generators: [Err(Blocked::NeedsUnlock), Ok(two), Err(Blocked::Startup)],
        auto: Some(larp_gpu::dlssfg::Backend::Fsr),
        upscaling: true,
        ..Live::default()
    };
    let now = Instant::now();
    let (rate, kind) = (Item::Option("frame_generation"), Item::Option("frame_generator"));
    let shown = |s: &State| {
        let v = s.menu.shown.as_ref().unwrap();
        let Row::Setting(row) = &v.rows[v.selected] else { panic!() };
        let value = match &row.control {
            Control::Stepper { value, .. } => value.clone(),
            other => panic!("{other:?}"),
        };
        let fact = |name: &str| v.info.facts.iter().find(|(k, _)| k == name).unwrap().1.clone();
        (value, row.tag.clone(), v.info.notice.clone(), fact("Applies"), fact("Ready now"), v.status.clone())
    };

    select(&mut s, Tab::Graphics, rate);
    let (value, tag, notice, applies, ready, _) = shown(&s);
    assert_eq!((value.as_str(), tag, notice, applies.as_str(), ready.as_str()), ("Off", None, None, "Now", "FSR"));

    // Auto works at once, through the generator that is there.
    assert!(act(&mut s, Action::Step(1), now));
    assert!(act(&mut s, Action::Release, now));
    select(&mut s, Tab::Graphics, kind);
    let (value, tag, notice, applies, ..) = shown(&s);
    assert_eq!((value.as_str(), tag, notice, applies.as_str()), ("Auto (FSR)", None, None, "Now"));

    // DLSS warns as soon as it shows, before and after it is saved.
    assert!(act(&mut s, Action::Step(-1), now));
    for saved in [false, true] {
        if saved {
            assert!(act(&mut s, Action::Release, now));
            let said = s.menu.status.take().unwrap();
            assert!(said.text.contains("DLSS") && said.text.contains("Restart required"), "{}", said.text);
        }
        for (item, name) in [(kind, "DLSS"), (rate, "2x")] {
            if !saved && item == rate { continue }
            select(&mut s, Tab::Graphics, item);
            let (value, tag, notice, applies, _, status) = shown(&s);
            assert_eq!(value, name);
            let tag = tag.unwrap();
            assert_eq!((tag.text.as_str(), tag.warn), ("Restart required", true));
            assert_eq!(applies, "After a restart");
            let notice = notice.unwrap();
            assert!(notice.contains("Unlock frame generation") && notice.contains("pick FSR"), "{notice}");
            assert!(status.unwrap().problem);
        }
    }

    // FSR brings it back at once. Above its rate, the row says what runs.
    select(&mut s, Tab::Graphics, kind);
    assert!(act(&mut s, Action::Step(1), now));
    assert!(act(&mut s, Action::Release, now));
    select(&mut s, Tab::Graphics, rate);
    assert_eq!(shown(&s).1, None);
    assert!(act(&mut s, Action::Fraction(1.0), now));
    assert!(act(&mut s, Action::Release, now));
    s.menu.frame_gen.running = Some((larp_gpu::dlssfg::Backend::Fsr, 2));
    select(&mut s, Tab::Graphics, rate);
    let (value, tag, notice, applies, ..) = shown(&s);
    assert_eq!((value.as_str(), tag.unwrap().text.as_str(), applies.as_str()), ("4x", "2x maximum", "Now"));
    assert_eq!(notice.unwrap(), "Active at 2x. FSR supports up to 2x.");
    let saved = std::fs::read_to_string(&s.path).unwrap();
    assert!(saved.contains("frame_generation = 4x") && saved.contains("frame_generator = fsr"), "{saved}");

    // Back on Auto, with the unlocker loaded at launch, 4x just works.
    select(&mut s, Tab::Graphics, kind);
    assert!(act(&mut s, Action::Reset, now));
    s.menu.frame_gen.generators[0] = Ok(Cap { most: 4, known: true });
    s.menu.frame_gen.auto = Some(larp_gpu::dlssfg::Backend::Dlss);
    for (item, name) in [(kind, "Auto (DLSS)"), (rate, "4x")] {
        select(&mut s, Tab::Graphics, item);
        let (value, tag, notice, applies, ready, _) = shown(&s);
        assert_eq!((value.as_str(), tag, notice, applies.as_str(), ready.as_str()), (name, None, None, "Now", "DLSS, FSR"));
    }

    // With upscaling off neither row applies now, and nothing is ready.
    s.menu.frame_gen.upscaling = false;
    for item in [kind, rate] {
        select(&mut s, Tab::Graphics, item);
        let (_, tag, notice, applies, ready, _) = shown(&s);
        assert_eq!((tag.unwrap().text.as_str(), applies.as_str(), ready.as_str()), ("Not running", "With upscaling on", "None"));
        assert!(notice.unwrap().contains("upscaling"));
    }
    std::fs::remove_file(s.path).unwrap();
}

/// An environment pin hides "Applies", but not that nothing runs.
#[test]
fn a_pinned_generator_still_warns_when_it_is_not_loaded() {
    use larp_gpu::dlssfg::{Blocked, Live};
    if !isolated(&[("LARP_FRAME_GENERATOR", "dlss"), ("LARP_FRAME_GENERATION", "2x")]) { return }
    let mut s = open_menu();
    s.opts = crate::settings::options(&s.path, &s.file);
    s.menu.frame_gen = Live { upscaling: true, ..Live::default() };
    s.menu.frame_gen.generators[0] = Err(Blocked::NotInstalled);
    for (key, label) in [("frame_generator", "DLSS"), ("frame_generation", "2x")] {
        select(&mut s, Tab::Graphics, Item::Option(key));
        let v = s.menu.shown.as_ref().unwrap();
        let Row::Setting(row) = &v.rows[v.selected] else { panic!() };
        assert_eq!(row.control, Control::Fixed(label.into()));
        assert_eq!(row.tag.as_ref().unwrap().text, "Not installed");
        assert!(v.info.notice.as_ref().unwrap().contains("not installed"));
    }
}
