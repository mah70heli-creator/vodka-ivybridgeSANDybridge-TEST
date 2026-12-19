//! Translate window samples using the very view that was drawn. Capture a
//! drag by item, so a new layout cannot give it to a neighbouring setting.

use super::*;
use larp_overlay::Point;
use pointer::Pointer;

#[derive(Clone, Copy)]
pub(super) enum Drag {
    Slider(Item, Option<overlay::SettingsTransform>),
    Scrollbar,
}

pub(super) fn poll(s: &mut State, pointer: Option<Pointer>, now: Instant) -> bool {
    let Some(p) = pointer else { return lost(s, now) };
    if !p.pressed && !p.moved && !p.released && p.wheel == 0 && (p.down || s.menu.drag.is_none()) {
        return false;
    }
    // A slider that resizes its own track must keep the press transform.
    // Otherwise an unmoved cursor can change the value again on release.
    let transform = match s.menu.drag {
        Some(Drag::Slider(_, Some(transform))) => transform,
        _ => match overlay::settings_transform() {
            Some(transform) => transform,
            None => return lost(s, now),
        },
    };
    let at = transform.point(p.at);
    // The wheel and a drag keep their target while the list is redrawn.
    if s.menu.drag.is_none() && p.wheel == 0 && !overlay::settings_point_is_current(at) {
        return lost(s, now);
    }
    handle_at(s, p, at, now, Some(transform))
}

fn lost(s: &mut State, now: Instant) -> bool {
    let dirty = s.menu.hover.take().is_some();
    if s.menu.drag.is_some() {
        return act(s, Action::Release, now) || dirty;
    }
    dirty
}

#[cfg(test)]
pub(super) fn handle(s: &mut State, p: Pointer, at: Point, now: Instant) -> bool {
    handle_at(s, p, at, now, None)
}

fn handle_at(s: &mut State, p: Pointer, at: Point, now: Instant, transform: Option<overlay::SettingsTransform>) -> bool {
    let Some(view) = &s.menu.shown else { return false };
    if let Some(drag) = s.menu.drag {
        let action = match drag {
            Drag::Slider(item, _) => {
                if s.menu.selected() != Some(item) {
                    return lost(s, now);
                }
                Action::Fraction(view.slider_fraction(view.selected, at))
            }
            Drag::Scrollbar => Action::Scroll(view.scroll_at(at)),
        };
        let mut dirty = act(s, action, now);
        if p.released || !p.down {
            dirty |= act(s, Action::Release, now);
            dirty |= s.menu.hover.take().is_some();
        }
        return dirty;
    }
    if p.wheel != 0 {
        return act(s, Action::Scroll(view.scroll + p.wheel as f32 * 100.0), now);
    }
    if !p.pressed && (!p.moved || p.down) {
        return false;
    }
    let target = view.target(at);
    // Hover lights a whole control. Only a press or drag needs its value.
    let hover = match target {
        Some(Target::Slider(i, _)) => Some(Target::Slider(i, 0.0)),
        Some(Target::Scrollbar(_)) => Some(Target::Scrollbar(0.0)),
        other => other,
    };
    let mut dirty = s.menu.hover != hover;
    s.menu.hover = hover;
    let Some(target) = target else { return dirty };
    let row = match target {
        Target::Row(i) | Target::Previous(i) | Target::Next(i) | Target::Switch(i)
        | Target::Press(i) | Target::Slider(i, _) => Some(i),
        _ => None,
    };
    if let Some(i) = row && let Some(item) = s.menu.items[i] {
        dirty |= act(s, Action::Select(item), now);
        if s.menu.selected() != Some(item) {
            return dirty; // The last change was not saved. Its message stays up.
        }
    }
    if !p.pressed {
        return dirty;
    }
    let action = match target {
        Target::Tab(page) => Action::Tab(page),
        Target::Close => Action::Close(0),
        Target::Previous(_) => Action::Step(-1),
        Target::Next(_) => Action::Step(1),
        Target::Press(_) | Target::Switch(_) => Action::Press,
        Target::Reset => Action::Reset,
        Target::Slider(_, fraction) => {
            s.menu.drag = s.menu.selected().map(|item| Drag::Slider(item, transform));
            Action::Fraction(fraction)
        }
        Target::Scrollbar(scroll) => {
            s.menu.drag = Some(Drag::Scrollbar);
            Action::Scroll(scroll)
        }
        Target::Row(_) => return dirty,
    };
    dirty |= act(s, action, now);
    if s.menu.drag.is_some() && (p.released || !p.down) {
        dirty |= act(s, Action::Release, now);
    }
    dirty
}
