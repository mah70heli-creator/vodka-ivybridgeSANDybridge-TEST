//! Keep every sampled digital KB/M press for the title, however its reads
//! fall: the poll samples every 8 ms, the title reads a pad's current
//! reading once a frame, and a busy scene stalls it for hundreds of ms.
//! A press and release between two reads still reaches one read with the
//! button down; two presses reach three reads as down, up, down. A press
//! waits [`KEEP`] for a read. Never replay taps on a later device, after
//! a long stall, or when another device's hold of the button ends; analog
//! stick motion follows its own rules.
// Ported from larpcity/larp, commit a5be5808 (GPL-3.0-or-later).
use super::PadState;

/// How long an unread press waits for the title: longer than the hitches
/// of a busy scene (a frame of 150-800 ms), not a load's.
const KEEP: u64 = 1_000_000;
/// The most unread presses kept per button (a quick wheel spin, mashing).
const MOST: u8 = 8;

#[derive(Default)]
pub(super) struct Taps {
    /// Held at the last poll.
    previous: u16,
    /// Down in the reading the title read last.
    shown: u16,
    /// Lifted at the last poll, for an unread press.
    lifted: u16,
    /// Presses per button the title has not read yet.
    unread: [u8; 16],
    /// When they go stale: [`KEEP`] after the newest.
    expires: [u64; 16],
}

fn bits(p: PadState) -> u16 {
    (p.buttons & 0x3fff) as u16
        | (u16::from(p.left_trigger > 0.5) << 14)
        | (u16::from(p.right_trigger > 0.5) << 15)
}

impl Taps {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn poll(&mut self, mut keys: PadState, active: bool, now: u64) -> PadState {
        if !active {
            self.reset();
            return keys;
        }
        let down = bits(keys);
        let rising = down & !std::mem::replace(&mut self.previous, down);
        let (mut press, mut lift) = (0u16, 0u16);
        for (i, (unread, expires)) in self.unread.iter_mut().zip(&mut self.expires).enumerate() {
            let bit = 1u16 << i;
            if *unread != 0 && now >= *expires {
                *unread = 0;
            }
            if rising & bit != 0 {
                *unread = (*unread + 1).min(MOST);
                *expires = now.saturating_add(KEEP);
            }
            if *unread != 0 {
                // The title last saw it down: the next press needs an up first.
                if self.shown & bit != 0 {
                    lift |= bit
                } else {
                    press |= bit
                }
            }
        }
        self.lifted = lift;
        keys.buttons = (keys.buttons | u32::from(press & 0x3fff)) & !u32::from(lift & 0x3fff);
        if press & (1 << 14) != 0 {
            keys.left_trigger = 1.0;
        }
        if press & (1 << 15) != 0 {
            keys.right_trigger = 1.0;
        }
        if lift & (1 << 14) != 0 {
            keys.left_trigger = 0.0;
        }
        if lift & (1 << 15) != 0 {
            keys.right_trigger = 0.0;
        }
        keys
    }

    /// The title read `pad`: a button it now sees down, and did not before,
    /// was a press read. One seen down while the keys lifted it for a press
    /// is held by another device (a physical pad): the press went into that
    /// hold, and kept it would come after the hold ends, as a press of its own.
    pub(super) fn read(&mut self, pad: PadState) {
        let seen = bits(pad);
        let mut held = seen & self.lifted;
        while held != 0 {
            self.unread[held.trailing_zeros() as usize] = 0;
            held &= held - 1;
        }
        let mut read = seen & !self.shown;
        while read != 0 {
            let i = read.trailing_zeros() as usize;
            read &= read - 1;
            self.unread[i] = self.unread[i].saturating_sub(1);
        }
        self.shown = seen;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::gameinput::{A, B, LEFT};

    fn pad(buttons: u32) -> PadState {
        PadState {
            buttons,
            ..PadState::default()
        }
    }

    /// What the title sees reading `t` after a poll with `keys` at `now` ms.
    fn read(t: &mut Taps, keys: PadState, now: u64) -> PadState {
        let pad = t.poll(keys, true, now * 1000);
        t.read(pad);
        pad
    }

    #[test]
    fn a_16ms_press_reaches_a_30fps_reader_once_on_its_own_device() {
        let neutral = PadState::default();
        let held = PadState {
            buttons: A,
            right_trigger: 1.,
            ..neutral
        };
        let mut slots: [Taps; 2] = Default::default();
        for slot in &mut slots {
            slot.poll(held, true, 8_000);
            assert_eq!(slot.poll(neutral, true, 24_000), held);
        }
        slots[1].read(held);
        assert_eq!(slots[1].poll(neutral, true, 32_000), neutral);
        let read = slots[0].poll(neutral, true, 32_000);
        assert_eq!(read, held);
        slots[0].read(read);
        assert_eq!(slots[0].poll(neutral, true, 40_000), neutral);
    }

    #[test]
    fn a_tap_waits_out_a_hitch_and_a_long_stall_drops_it() {
        let rest = PadState::default();
        let jump = PadState { buttons: A, ..rest };
        let mut t = Taps::default();
        t.poll(jump, true, 8_000);
        // Released 8 ms later; the title's next read comes after an 800 ms frame.
        for now in (16..800).step_by(8) {
            t.poll(rest, true, now * 1000);
        }
        assert_eq!(read(&mut t, rest, 808), jump);
        assert_eq!(read(&mut t, rest, 841), rest);
        // One the title does not read for longer than KEEP is gone.
        t.poll(jump, true, 900_000);
        t.poll(rest, true, 960_000);
        assert_eq!(t.poll(rest, true, 1_890_000), jump);
        assert_eq!(read(&mut t, rest, 1_910), rest);
    }

    #[test]
    fn a_new_press_after_a_poll_stall_does_not_revive_expired_taps() {
        let mut taps = Taps::default();
        taps.poll(pad(A), true, 0);
        taps.poll(pad(0), true, 8_000);
        assert_eq!(read(&mut taps, pad(A), 1200), pad(A));
        assert_eq!(read(&mut taps, pad(0), 1216), pad(0));
        assert_eq!(read(&mut taps, pad(0), 1232), pad(0));
    }

    #[test]
    fn presses_between_two_reads_reach_the_title_one_by_one() {
        let rest = PadState::default();
        let tap = PadState {
            buttons: LEFT,
            ..rest
        };
        let mut t = Taps::default();
        // Three wheel notches, a press each, before the title reads once.
        for now in [8, 24, 40] {
            t.poll(tap, true, now * 1000);
            t.poll(rest, true, (now + 8) * 1000);
        }
        let seen: Vec<bool> = (0..6)
            .map(|n| read(&mut t, rest, 60 + 33 * n).buttons & LEFT != 0)
            .collect();
        assert_eq!(seen, [true, false, true, false, true, false]);
    }

    #[test]
    fn a_press_after_a_read_hold_shows_a_release_first() {
        let rest = PadState::default();
        let crouch = PadState {
            buttons: B,
            left_trigger: 1.,
            ..rest
        };
        let mut t = Taps::default();
        assert_eq!(read(&mut t, crouch, 8), crouch);
        // Let go and pressed again, held, before the next read.
        t.poll(rest, true, 16_000);
        assert_eq!(read(&mut t, crouch, 41), rest);
        assert_eq!(read(&mut t, crouch, 74), crouch);
        assert_eq!(read(&mut t, crouch, 107), crouch);
        assert_eq!(read(&mut t, rest, 140), rest);
    }

    #[test]
    fn unread_presses_are_capped_and_capture_changes_discard_them() {
        let rest = PadState::default();
        let tap = PadState { buttons: A, ..rest };
        let mut t = Taps::default();
        for n in 0..10 {
            t.poll(tap, true, (8 + 16 * n) * 1000);
            t.poll(rest, true, (16 + 16 * n) * 1000);
        }
        let presses = (0..30)
            .filter(|n| read(&mut t, rest, 200 + 33 * n).buttons & A != 0)
            .count();
        assert_eq!(presses, usize::from(MOST));
        t.poll(tap, true, 2_000_000);
        assert_eq!(t.poll(rest, false, 2_008_000), rest);
        assert_eq!(t.poll(rest, true, 2_016_000), rest);
    }

    // From larpcity/larp#3596 (mihalij).
    #[test]
    fn a_physical_pad_does_not_hide_a_queued_keyboard_release() {
        let neutral = PadState::default();
        let held = pad(A);
        let mut taps = Taps::default();
        taps.poll(held, true, 8_000);
        let press = taps.poll(held, true, 16_000);
        taps.read(press);

        taps.poll(neutral, true, 24_000);
        let release = taps.poll(neutral, true, 32_000);
        assert_eq!(release.buttons & A, 0);
        taps.read(held); // The physical pad still holds A, so the release was not observed.
        let release = taps.poll(neutral, true, 40_000);
        assert_eq!(release.buttons & A, 0);
        taps.read(release);
    }

    // From the review of larpcity/larp#3364 (byburak3525): a keyboard tap at
    // 200 ms while a pad holds the same button until `pad_release_ms`, the
    // title reading every 32 ms. No read may go up -> down once the pad let go.
    #[test]
    fn a_keyboard_tap_inside_a_pad_hold_does_not_press_after_it() {
        for pad_release_ms in [400, 700, 1100] {
            let physical = |ms: u64| if ms < pad_release_ms { A } else { 0 };
            let mut taps = Taps::default();
            let mut was = false;
            for ms in (8..=pad_release_ms + 400).step_by(8) {
                let key = if (200..216).contains(&ms) { A } else { 0 };
                let keys = taps.poll(pad(key), true, ms * 1000);
                if ms % 32 == 0 {
                    let merged = pad(keys.buttons | physical(ms));
                    taps.read(merged);
                    let down = merged.buttons & A != 0;
                    assert!(
                        !(down && !was && ms >= pad_release_ms),
                        "a late press at {ms} ms (the pad let go at {pad_release_ms} ms)"
                    );
                    was = down;
                }
            }
        }
    }
}
