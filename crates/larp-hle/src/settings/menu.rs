//! F10 owns input until the closing press has been handed back to GameInput.
//! Keyboard, pad and pointer all operate on the same selected catalog item.

mod catalog;
mod change;
mod controls;
mod framegen;
mod input;
mod mouse;
pub(crate) mod pointer;
mod view;

#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use larp_gpu::overlay;
use larp_overlay::{SettingsView, Vram, settings::{Status, Target}};

use super::{Opt, State};
use catalog::{Item, Tab};
use controls::Id;
pub use input::{input, input_with_keys};
pub(crate) use input::{input_with_pad_ids, suspend};

/// The menu's actions, as bits of what is held.
pub const UP: u32 = 1;
pub const DOWN: u32 = 2;
pub const LEFT: u32 = 4;
pub const RIGHT: u32 = 8;
pub const CONFIRM: u32 = 0x10;
pub const BACK: u32 = 0x20;
pub const PREV_PAGE: u32 = 0x40;
pub const NEXT_PAGE: u32 = 0x80;
pub const TOGGLE: u32 = 0x100;
/// F7 switches the `first_person` option even when the menu is closed.
pub const FIRST_PERSON: u32 = 0x200;
/// Keep each host slot and the selected HID input distinct from Escape
/// until we compute navigation edges. Only the closing sources get a hold.
pub(crate) const PAD_BACK: u32 = 0x400;
pub(crate) const BACK_PADS: usize = 5;
pub(crate) const SCRIPT_BACK: u32 = PAD_BACK << BACK_PADS;
pub(crate) const RESET: u32 = SCRIPT_BACK << 1;
const BACK_SOURCES: u32 = BACK | SCRIPT_BACK | (((1 << BACK_PADS) - 1) * PAD_BACK);

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BackPads {
    pub held: u32,
    pub ids: [u64; BACK_PADS],
}

const DIRECTIONS: u32 = UP | DOWN | LEFT | RIGHT;
/// A direction held repeats after this, then this often.
const REPEAT_AFTER: Duration = Duration::from_millis(350);
const REPEAT_EVERY: Duration = Duration::from_millis(90);
/// Bound the wait for neutral input after closing (#1078, @oVolkra's #1118).
const SWALLOW_MAX: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
struct Rebind {
    control_idx: usize,
    /// Wait for the Enter/A press that started rebinding to be released first.
    wait_release: bool,
    /// A key already down when capture starts is not the player's next press.
    ignored: Vec<u8>,
    /// Bind a standalone Alt on release, once we know it wasn't Alt+Enter.
    pending_alt: Option<u8>,
}

struct CloseHold {
    /// Only closing buttons held continuously since close can outlast the deadline.
    sources: u32,
    deadline: Instant,
}

#[derive(Clone, Copy, Default)]
struct Position {
    // Row indices change when a dependent setting appears or disappears.
    item: Option<Item>,
    scroll: f32,
}

struct Pending {
    item: Item,
    // Always the underlying choice, even if its place in the list changes.
    index: usize,
    due: Instant,
}

#[derive(Default)]
pub(super) struct Menu {
    open: bool,
    page: usize,
    positions: [Position; Tab::ALL.len()],
    pending: Option<Pending>,
    rebind: Option<Rebind>,
    armed: bool,
    held: u32,
    back_ids: [u64; BACK_PADS],
    repeat: Option<(u32, Instant)>,
    swallow: Option<CloseHold>,
    status: Option<Status>,
    hover: Option<Target>,
    drag: Option<mouse::Drag>,
    // The same rows as the picture under the pointer. Headings have no item.
    items: Vec<Option<Item>>,
    shown: Option<SettingsView>,
    reveal: bool,
    limiter_seen: u64,
    sampled: Option<Instant>,
    stats: (Option<f32>, Option<Vram>),
    /// How each frame generator stands, sampled with `stats`.
    frame_gen: larp_gpu::dlssfg::Live,
}

impl Menu {
    fn selected(&self) -> Option<Item> {
        self.positions[self.page].item
    }

    fn shown_index(&self, item: Item) -> Option<usize> {
        self.pending.as_ref().filter(|p| p.item == item).map(|p| p.index)
    }

    fn report(&mut self, result: Result<(), String>, success: &str) {
        self.status = Some(match result {
            Ok(()) => Status { text: success.into(), problem: false },
            Err(text) => Status { text, problem: true },
        });
    }

    fn leave(&mut self) {
        self.status = None;
        self.armed = false;
        self.drag = None;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Select(Item),
    Tab(usize),
    Step(i32),
    Press,
    Fraction(f32),
    Reset,
    Scroll(f32),
    Release,
    Close(u32),
}

fn act(s: &mut State, action: Action, now: Instant) -> bool {
    match action {
        Action::Close(sources) => {
            change::flush(s);
            input::close(s, sources, now);
        }
        Action::Tab(page) => {
            if s.menu.page == page {
                return false;
            }
            s.menu.leave();
            if !change::flush(s) {
                return true;
            }
            s.menu.page = page;
            s.menu.hover = None;
        }
        Action::Select(item) => {
            if s.menu.selected() == Some(item) {
                return false;
            }
            s.menu.leave();
            // A setting that only shows with the new choice must not be
            // edited when that choice was not saved.
            if !change::flush(s) {
                return true;
            }
            s.menu.positions[s.menu.page].item = Some(item);
        }
        Action::Scroll(to) => {
            let Some(view) = &s.menu.shown else { return false };
            let scroll = to.clamp(0.0, view.scroll_most());
            if scroll == view.scroll {
                return false;
            }
            s.menu.positions[s.menu.page].scroll = scroll;
            s.menu.hover = None;
        }
        Action::Release => {
            s.menu.drag = None;
            let waiting = s.menu.pending.is_some();
            change::flush(s);
            return waiting;
        }
        _ => {
            let Some(item) = s.menu.selected() else { return false };
            return change::edit(s, item, action, now);
        }
    }
    true
}

fn output() -> (u32, u32) {
    super::RUN_OUTPUT.lock().unwrap_or_else(|e| e.into_inner()).size
}

fn option<'a>(s: &'a State, key: &str) -> Option<&'a Opt> {
    s.opts.iter().find(|o| o.def.key == key)
}

#[cfg(test)]
pub(crate) fn first_binding_row() -> usize {
    catalog::groups(Tab::KeyBindings).iter().flat_map(|g| g.items)
        .position(|&item| item == Item::Control(Id::Bind(0))).unwrap()
}
