//! The settings menu's share of the window's mouse messages.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

use crate::modules::gameinput::mnk;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Pointer {
    pub at: [f32; 2],
    pub moved: bool,
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
    pub wheel: i32,
}

#[derive(Default)]
struct Input {
    next: Pointer,
    edges: VecDeque<Pointer>,
    wheel_rest: i32,
    // Respect each channel independently: a subclass may pass motion but eat buttons.
    position_message: bool,
    button_message: bool,
    wait_up: bool,
    // The game may pump an entire click after polling already handled it.
    sampled_release: Option<u32>,
}

impl Input {
    fn opened(at: [f32; 2], down: bool) -> Self {
        Self { next: Pointer { at, ..Pointer::default() }, wait_up: down, ..Self::default() }
    }

    fn message(&mut self, message: u32, at: [f32; 2], time: u32) {
        if let Some(release) = self.sampled_release {
            // Both clocks are milliseconds since boot and wrap together.
            if time.wrapping_sub(release) as i32 <= 0 {
                return;
            }
            self.sampled_release = None;
        }
        self.position_message = true;
        if message != wm::WM_MOUSEMOVE {
            self.button_message = true;
            if self.wait_up {
                self.wait_up = message != wm::WM_LBUTTONUP;
                return;
            }
        }
        self.event(message, at);
    }

    #[cfg(test)]
    fn sample(&mut self, cursor: Option<[f32; 2]>, down: bool) -> Pointer {
        self.sample_over(cursor, down, true)
    }

    fn sample_over(&mut self, cursor: Option<[f32; 2]>, down: bool, over_window: bool) -> Pointer {
        // SAFETY: plain query using the same clock as GetMessageTime.
        self.sample_at_over(cursor, down, over_window, unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount() })
    }

    #[cfg(test)]
    fn sample_at(&mut self, cursor: Option<[f32; 2]>, down: bool, time: u32) -> Pointer {
        self.sample_at_over(cursor, down, true, time)
    }

    fn sample_at_over(&mut self, cursor: Option<[f32; 2]>, down: bool, over_window: bool, time: u32) -> Pointer {
        let position_message = std::mem::take(&mut self.position_message);
        let button_message = std::mem::take(&mut self.button_message);
        let at = cursor.filter(|_| !position_message).unwrap_or(self.next.at);
        if !position_message && cursor.is_some() {
            self.event(wm::WM_MOUSEMOVE, at);
        }
        if !button_message {
            // Never turn a held button, a press outside the window, a click on
            // a covering window (toast/taskbar), or a focus click into a press.
            if !down {
                self.wait_up = false;
                if self.next.down {
                    self.sampled_release = Some(time);
                    self.event(wm::WM_LBUTTONUP, at);
                }
            } else if !self.next.down && !self.wait_up {
                if over_window && cursor.is_some_and(|xy| xy.iter().all(|v| (0.0..1.0).contains(v))) {
                    self.event(wm::WM_LBUTTONDOWN, at);
                } else {
                    self.wait_up = true;
                }
            }
        }
        self.take()
    }

    fn drain(&mut self) -> Pointer {
        let p = self.next;
        self.next = Pointer { at: p.at, down: p.down, ..Pointer::default() };
        p
    }

    fn take(&mut self) -> Pointer {
        self.edges.pop_front().unwrap_or_else(|| self.drain())
    }

    fn cancel(&mut self) {
        let released = self.next.down || self.next.released || !self.edges.is_empty();
        self.edges.clear();
        self.wait_up = true;
        self.sampled_release = None;
        self.position_message = false;
        self.button_message = false;
        self.wheel_rest = 0;
        self.next = Pointer { at: self.next.at, released, ..Pointer::default() };
    }

    fn queue(&mut self) {
        let edge = self.drain();
        self.edges.push_back(edge);
    }

    fn scroll(&mut self, delta: i16) {
        // The menu handles one action per poll. Keep a click and a turn
        // in order, even if they both arrived during the same frame.
        if self.next.pressed || self.next.released {
            self.queue();
        }
        self.wheel_rest -= i32::from(delta);
        self.next.wheel += self.wheel_rest / 120;
        self.wheel_rest %= 120;
    }

    fn event(&mut self, message: u32, at: [f32; 2]) {
        let at = at.map(|v| v.clamp(0.0, 1.0));
        let press = matches!(message, wm::WM_LBUTTONDOWN | wm::WM_LBUTTONDBLCLK);
        // Coalesce motion, but never move a press onto a different control
        // or merge the end of one drag with the start of the next.
        let moved = at != self.next.at;
        if (moved && (self.next.pressed || self.next.released))
            || (press && (self.next.released || self.next.wheel != 0))
        {
            self.queue();
        }
        self.next.at = at;
        self.next.moved |= moved;
        if press && !self.next.down {
            self.next.pressed = true;
            self.next.down = true;
        } else if message == wm::WM_LBUTTONUP && self.next.down {
            self.next.released = true;
            self.next.down = false;
        }
    }
}

fn input() -> MutexGuard<'static, Option<Input>> {
    static INPUT: Mutex<Option<Input>> = Mutex::new(None);
    INPUT.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn foreground() -> Option<HWND> {
    let mut pid = 0;
    // SAFETY: plain queries with stack storage for the process ID.
    unsafe {
        let hwnd = wm::GetForegroundWindow();
        (!hwnd.is_null() && wm::GetWindowThreadProcessId(hwnd, &mut pid) != 0 && pid == std::process::id())
            .then_some(hwnd)
    }
}

fn normalize(point: POINT, rect: RECT) -> [f32; 2] {
    [point.x as f32 / rect.right as f32, point.y as f32 / rect.bottom as f32]
}

fn client(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: plain query on our foreground window, with a writable RECT.
    (unsafe { wm::GetClientRect(hwnd, &mut rect) } != 0 && rect.right > 0 && rect.bottom > 0).then_some(rect)
}

fn cursor(hwnd: HWND) -> Option<([f32; 2], bool)> {
    let mut screen = POINT::default();
    let rect = client(hwnd)?;
    // SAFETY: plain queries on our live foreground window in the same DPI context.
    unsafe {
        if wm::GetCursorPos(&mut screen) == 0 {
            return None;
        }
        let hit = wm::WindowFromPoint(screen);
        let over = !hit.is_null() && (hit == hwnd || wm::IsChild(hwnd, hit) != 0);
        let mut local = screen;
        (ScreenToClient(hwnd, &mut local) != 0).then(|| (normalize(local, rect), over))
    }
}

pub(crate) fn cancel() {
    if let Some(state) = input().as_mut() {
        state.cancel();
    }
}

pub(crate) fn window_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) {
    if foreground() != Some(hwnd) {
        return;
    }
    // Move and button coordinates are already client-relative. The wheel
    // carries screen coordinates and scrolls the list regardless of hover.
    if message == wm::WM_MOUSEWHEEL {
        if let Some(state) = input().as_mut() {
            state.scroll((wparam >> 16) as i16);
        }
    } else if let Some(rect) = client(hwnd) && let Some(state) = input().as_mut() {
        let point = POINT { x: lparam as i16 as i32, y: (lparam >> 16) as i16 as i32 };
        // SAFETY: running in the window procedure for this message.
        state.message(message, normalize(point, rect), unsafe { wm::GetMessageTime() as u32 });
    }
}

pub(crate) fn take() -> Option<Pointer> {
    let Some(hwnd) = foreground() else {
        cancel();
        return None;
    };
    let mut guard = input();
    let state = guard.as_mut()?;
    // A later subclass need not forward mouse messages. Poll in the
    // same client coordinates without requiring bindings or desktop capture.
    let (at, over) = match cursor(hwnd) {
        Some((at, over)) => (Some(at), over),
        None => (None, false),
    };
    Some(state.sample_over(at, mnk::os_button_down(1), over))
}

pub(crate) fn set_open(open: bool) {
    let state = open.then(|| {
        let at = foreground().and_then(cursor).map(|(at, _)| at).unwrap_or_default().map(|v| v.clamp(0.0, 1.0));
        Input::opened(at, mnk::os_button_down(1))
    });
    *input() = state;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polling_alone_tracks_hover_press_drag_and_release() {
        let mut input = Input::default();
        let here = [0.25, 0.5];
        let hover = input.sample(Some(here), false);
        assert_eq!(hover, Pointer { at: here, moved: true, ..Pointer::default() });
        let press = input.sample(Some(here), true);
        assert!(press.pressed && press.down && !press.moved);
        let drag = input.sample(Some([0.75, 0.5]), true);
        assert!(drag.down && drag.moved && !drag.pressed && !drag.released);
        let release = input.sample(Some([1.5, 0.7]), false);
        assert_eq!(release.at, [1.0, 0.7]);
        assert!(release.released && !release.down);
        assert!(!input.sample(None, false).released);
    }

    #[test]
    fn messages_win_per_channel_and_following_samples_do_not_replay_them() {
        let mut input = Input::default();
        let here = [0.25, 0.5];
        let there = [0.75, 0.5];
        input.message(wm::WM_MOUSEMOVE, here, 1);
        // The button message was swallowed, but the move was delivered.
        let press = input.sample(Some(there), true);
        assert_eq!(press.at, here);
        assert!(press.pressed);
        input.message(wm::WM_LBUTTONDOWN, here, 1);
        assert!(!input.sample(Some(there), true).pressed);
        input.message(wm::WM_LBUTTONUP, here, 1);
        let release = input.sample(Some(there), true);
        assert!(release.released && !release.down && release.at == here);
        input.message(wm::WM_LBUTTONDOWN, here, 1);
        input.message(wm::WM_LBUTTONUP, here, 1);
        input.message(wm::WM_MOUSEMOVE, there, 1);
        let click = input.sample(Some([0.0; 2]), false);
        assert!(click.pressed && click.released && click.at == here);
        assert_eq!(input.sample(Some(there), false).at, there);
        assert!(!input.sample(Some(there), false).pressed);
    }

    #[test]
    fn a_delayed_pump_does_not_click_again_after_a_polled_release() {
        let mut input = Input::default();
        let here = [0.5; 2];
        assert!(input.sample_at(Some(here), true, u32::MAX - 8).pressed);
        assert!(input.sample_at(Some(here), false, 2).released);
        input.message(wm::WM_LBUTTONDOWN, here, u32::MAX - 9);
        input.message(wm::WM_LBUTTONUP, here, 1);
        assert!(!input.sample_at(Some(here), false, 3).pressed);
        input.message(wm::WM_LBUTTONDOWN, here, 4);
        assert!(input.sample_at(Some(here), true, 5).pressed);
    }

    #[test]
    fn inherited_or_outside_holds_require_a_fresh_press() {
        let here = [0.5; 2];
        let mut input = Input::opened(here, true);
        input.message(wm::WM_LBUTTONDOWN, here, 1);
        assert!(!input.sample(Some(here), true).down);
        assert!(!input.sample(Some(here), true).pressed);
        assert!(!input.sample(Some(here), false).released);
        assert!(!input.sample(Some([-0.1, 0.5]), true).pressed);
        assert!(!input.sample(Some(here), true).down);
        input.sample(Some(here), false);
        assert!(input.sample(Some(here), true).pressed);
        input.cancel();
        assert!(input.sample(Some(here), true).released);
        assert!(!input.sample(Some(here), true).pressed);
        input.sample(Some(here), false);
        assert!(input.sample(Some(here), true).pressed);
    }

    #[test]
    fn polled_press_through_covering_window_is_ignored_until_release() {
        let here = [0.5; 2];
        let mut input = Input::default();
        assert!(!input.sample_over(Some(here), true, false).pressed);
        assert!(!input.sample_over(Some(here), true, true).pressed);
        input.sample_over(Some(here), false, true);
        assert!(input.sample_over(Some(here), true, true).pressed);
    }

    #[test]
    fn position_is_relative_to_the_client_in_its_own_units() {
        for (right, bottom) in [(1280, 720), (1920, 1080), (2560, 1080), (800, 800)] {
            let rect = RECT { right, bottom, ..RECT::default() };
            let at = POINT { x: right / 4, y: bottom / 2 };
            assert_eq!(normalize(at, rect), [0.25, 0.5]);
        }
    }

    #[test]
    fn click_between_polls_keeps_its_position_and_both_edges() {
        let mut input = Input::default();
        let here = [0.25, 0.5];
        input.event(wm::WM_LBUTTONDOWN, here);
        input.event(wm::WM_LBUTTONUP, here);
        input.event(wm::WM_MOUSEMOVE, [0.75, 0.5]);
        let p = input.take();
        assert_eq!(p.at, here);
        assert!(p.pressed && p.released && !p.down);
        let p = input.take();
        assert!(p.moved && !p.pressed && !p.released);
        input.event(wm::WM_MOUSEMOVE, p.at);
        assert!(!input.take().moved);
    }

    #[test]
    fn drag_starts_at_press_and_ends_at_release_even_across_a_hitch() {
        let mut input = Input::default();
        input.event(wm::WM_LBUTTONDOWN, [0.25, 0.5]);
        input.event(wm::WM_MOUSEMOVE, [0.5; 2]);
        let p = input.take();
        assert!(p.pressed && p.down && !p.released);
        assert_eq!(p.at, [0.25, 0.5]);
        let p = input.take();
        assert_eq!(p.at, [0.5; 2]);
        assert!(p.down && p.moved && !p.pressed);
        assert!(input.take().down);
        input.event(wm::WM_LBUTTONUP, [0.9, 0.5]);
        let p = input.take();
        assert_eq!(p.at, [0.9, 0.5]);
        assert!(p.released && !p.down);
    }

    #[test]
    fn wheel_keeps_partial_notches_across_polls_and_clicks() {
        let mut input = Input::default();
        input.scroll(-30);
        assert_eq!(input.take().wheel, 0);
        input.scroll(-90);
        input.scroll(-240);
        input.event(wm::WM_LBUTTONDOWN, [0.5; 2]);
        input.event(wm::WM_LBUTTONUP, [0.5; 2]);
        input.scroll(120);
        assert_eq!(input.take().wheel, 3);
        assert!(input.take().pressed);
        assert_eq!(input.take().wheel, -1);
        assert_eq!(input.take().wheel, 0);
    }

    #[test]
    fn holds_from_before_open_or_focus_loss_do_not_start_a_gesture() {
        let mut input = Input::default();
        let here = [0.3, 0.4];
        input.event(wm::WM_MOUSEMOVE, here);
        input.event(wm::WM_LBUTTONUP, here);
        let p = input.take();
        assert!(!p.down && !p.pressed && !p.released);
        input.event(wm::WM_LBUTTONDOWN, here);
        assert!(input.take().down);
        input.scroll(180);
        input.cancel();
        let p = input.take();
        assert!(p.released && !p.pressed && !p.down && p.wheel == 0);
        input.event(wm::WM_LBUTTONUP, here);
        input.scroll(60);
        assert_eq!(input.take(), Pointer { at: here, ..Pointer::default() });
    }
}
