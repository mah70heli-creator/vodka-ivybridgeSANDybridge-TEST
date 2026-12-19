//! Descriptor tables as the title describes them: what a table bound by
//! address holds, told where the title makes it.
//!
//! The title's unit is the fill. A flush that needs a table allocates it in
//! the context's transient page, fills it whole in one call
//! (`descriptor_table_fill`, `cctx_descriptor_table_fill_impl`: the table's
//! address and its layout) and binds it in the same call, on the same
//! thread. Nothing writes the table after the fill, and a table bound again
//! with no fill is the same table: the title forgets its cached tables at
//! every list begin and kick.
//! The front end detours both fill functions; after the
//! title's own fill each leaves a note for its thread ([`filled`]), which
//! the bind call of that very address takes ([`noted`]).
//!
//! The persistent tables of the title's global blocks are bound by address
//! with no fill before the bind. Each is a table object made once at the
//! title's init with its address and its layout (the same layout type), and
//! the objects stand in one array of the title's, read here once the title
//! has made them ([`persistent`]). Their entries are written only through
//! the device's `CopyDescriptorsSimple` (`crate::descriptor::copy_simple`),
//! which tells each write here ([`written`]): a table's count of writes is
//! what a list built from it stands under.
//!
//! A bind call's address is so described in one of two ways or not at all
//! ([`Described`]); the lists made from a description are `crate::draw`'s
//! (`State::table_lists`), which drops a draw that reads a table nothing
//! described: there is no derivation from title memory to fall back on.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

#[cfg(feature = "replay")]
pub mod replay;

/// What describes a table bound by address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Described {
    /// Nothing: not the table of the thread's last fill, not a persistent
    /// table.
    #[default]
    None,
    /// The table of a fill, with the layout the fill was given (title data,
    /// `rage_desc_table_layout`).
    Transient(u64),
    /// Persistent table `i` of the title's array.
    Persistent(u32),
}

/// An entry's class in a layout: its run of words (shader resource views,
/// unordered access views, constant buffer views), in the order the title
/// lays them out. An entry of [`entries`] is its index in the table with
/// the class at [`CLASS_SHIFT`].
pub(crate) const SRV: u32 = 0;
pub(crate) const UAV: u32 = 1;
pub(crate) const CBV: u32 = 2;
pub(crate) const CLASS_SHIFT: u32 = 16;
/// The entry's index in the table.
pub(crate) const INDEX: u32 = 0xFFFF;

thread_local! {
    /// The thread's last fill no bind has taken: the table's address and
    /// its layout (0: none).
    static NOTE: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

/// The title has filled the table at `table` (its CPU address, which is the
/// address its bind passes: the layer's heaps have one address for the CPU
/// and the GPU) whole, as `layout` lays it out. Called by the front end's
/// detour of each fill function after the function returned, on the thread
/// that filled; a fill with no bind after it (a table of no slots on a
/// compute flush) leaves a note the next fill replaces.
///
/// The transient fill reads the shader resource views' words by the count
/// at +11 and the unordered access views' by +13; the persistent tables'
/// writer adds +10 and +12 to those runs. A transient layout with either
/// set would be read in the wrong words by the title's own fill: counted,
/// and the first said.
pub fn filled(table: u64, layout: u64) {
    add(N::Fills, 1);
    if layout != 0 {
        // SAFETY: the layout the title's fill has just read, title data.
        let [a, b] = unsafe { [((layout + 10) as *const u8).read(), ((layout + 12) as *const u8).read()] };
        if a | b != 0 {
            add(N::OddLayouts, 1);
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::warn!(
                    layout = format_args!("{layout:#x}"),
                    "descriptor tables: a transient table's layout has bytes +10 or +12 set, which its fill does not read \
                     (said once; counted)"
                )
            });
        }
    }
    NOTE.set((table, layout));
}

/// The layout of the calling thread's last fill, if it filled the table at
/// `table`, which the thread binds now: the note is taken. A table with a
/// note is a table just filled, whatever was bound at its address before.
pub(crate) fn noted(table: u64) -> Option<u64> {
    let (at, layout) = NOTE.get();
    (at == table && layout != 0).then(|| {
        NOTE.set((0, 0));
        layout
    })
}

/// What describes `table`, bound with no fill of the calling thread's
/// before it: the persistent table at that address, else nothing.
pub(crate) fn unfilled(table: u64) -> Described {
    persistent().and_then(|p| p.at(table)).map_or(Described::None, Described::Persistent)
}

/// The size in slots of the table `described` describes, with its entries
/// put into `out` (each its index in the table, its class at
/// [`CLASS_SHIFT`]), read from its layout now. None for no description or
/// no layout. An entry at or past the table's size is left out (said once).
pub(crate) fn entries(described: Described, out: &mut Vec<u32>) -> Option<u32> {
    let (layout, persistent) = match described {
        Described::None => return None,
        Described::Transient(layout) => (layout, false),
        Described::Persistent(i) => (*persistent()?.layouts.get(i as usize)?, true),
    };
    if layout == 0 {
        return None;
    }
    let byte = |at: u64| -> u8 {
        // SAFETY: a layout the title's fill or table object names, title
        // data that lives as long as the program or the object using it.
        unsafe { ((layout + at) as *const u8).read() }
    };
    // SAFETY: as above, its slot count.
    let count = unsafe { ((layout + 8) as *const u16).read_unaligned() };
    let header = Layout {
        count,
        sizes: [if persistent { byte(10) } else { 0 }, byte(11),
                if persistent { byte(12) } else { 0 }, byte(13), byte(15)],
    };
    let words = if header.len() == 0 {
        &[][..]
    } else {
        // SAFETY: the immutable layout supplies these runs at +24. Byte
        // arrays require no alignment, including for transient layouts.
        unsafe { std::slice::from_raw_parts((layout + 24) as *const [u8; 4], header.len()) }
    };
    #[cfg(feature = "replay")]
    let start = out.len();
    let slots = decode(header, words, out);
    #[cfg(feature = "replay")]
    replay::record(header, persistent, words, slots, &out[start..]);
    Some(slots)
}

#[derive(Clone, Copy)]
struct Layout {
    count: u16,
    // Layout bytes +10,+11,+12,+13,+15. Transient fills skip +10 and +12.
    sizes: [u8; 5],
}

impl Layout {
    #[inline]
    fn runs(self) -> [usize; 3] {
        let [a, b, c, d, e] = self.sizes.map(usize::from);
        [a + b, c + d, e]
    }

    #[inline]
    fn len(self) -> usize {
        self.runs().iter().sum()
    }
}

#[inline]
fn decode(header: Layout, words: &[[u8; 4]], out: &mut Vec<u32>) -> u32 {
    let count = u32::from(header.count);
    let runs = header.runs();
    let len = header.len();
    if len == 0 {
        return count;
    }
    // Reserve once and validate the whole layout before publishing the
    // new entries. This keeps per-entry pushes and bounds branches out of
    // the regular table-build path.
    let start = out.len();
    out.reserve(len);
    let mut spare = &mut out.spare_capacity_mut()[..len];
    let mut remaining = words;
    let mut highest = 0;
    for (class, n) in [SRV, UAV, CBV].into_iter().zip(runs) {
        let (run, rest) = spare.split_at_mut(n);
        spare = rest;
        let (source, rest) = remaining.split_at(n);
        remaining = rest;
        for (entry, &bytes) in run.iter_mut().zip(source) {
            let word = u32::from_le_bytes(bytes);
            let index = word >> 16 & 0x3FF;
            highest = highest.max(index);
            entry.write(index | class << CLASS_SHIFT);
        }
    }
    if highest < count {
        // SAFETY: all `len` entries in the reserved prefix were written.
        unsafe { out.set_len(start + len) };
    } else {
        append_valid_entries(words, count, runs, out);
    }
    count
}

/// The malformed layout path compacts the valid entries in the same order.
#[cold]
fn append_valid_entries(mut words: &[[u8; 4]], count: u32, runs: [usize; 3], out: &mut Vec<u32>) {
    for (class, n) in [SRV, UAV, CBV].into_iter().zip(runs) {
        let (source, rest) = words.split_at(n);
        words = rest;
        for &bytes in source {
            let word = u32::from_le_bytes(bytes);
            let k = word >> 16 & 0x3FF;
            if k >= count {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| {
                    tracing::warn!(
                        k,
                        count,
                        "descriptor tables: a layout names an entry past the table's size; left out (said once)"
                    )
                });
                continue;
            }
            out.push(k | class << CLASS_SHIFT);
        }
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn bulk_decode_appends_entries_and_fallback_omits_invalid_slots() {
        let mut layout = [0u8; 32];
        layout[8] = 6;
        layout[11] = 1;
        layout[13] = 1;
        layout[26] = 1;
        layout[30] = 4;
        let decode = |layout: &[u8], out: &mut Vec<u32>| entries(Described::Transient(layout.as_ptr() as u64), out);
        let mut decoded = vec![99];
        assert_eq!(decode(&layout, &mut decoded), Some(6));
        assert_eq!(decode(&layout, &mut decoded), Some(6));
        let uav = UAV << CLASS_SHIFT;
        assert_eq!(decoded, [99, 1, uav | 4, 1, uav | 4]);

        decoded.clear();
        layout[26] = 3;
        assert_eq!(decode(&layout, &mut decoded), Some(6));
        assert_eq!(decoded, [3, uav | 4]);

        decoded.clear();
        layout[8] = 4;
        layout[11] = 0;
        layout[13] = 2;
        assert_eq!(decode(&layout, &mut decoded), Some(4));
        assert_eq!(decoded, [uav | 3]);
    }
}

/// The front end's place of the title's array of persistent table objects
/// ([`persistent_tables`]): the array's address, its count, the address of
/// the byte that says they are made, and in an object the offsets of the
/// layout pointer and of the table's address.
static OBJECTS: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];

/// Where the title keeps its persistent tables: `count` pointers from
/// `array` to table objects, each with its layout pointer at `layout_at`
/// (the low two bits the table's root index) and its table's address at
/// `table_at`; an object is null for a block that has no layout. The title
/// makes them all in one call at its init and then sets the byte at `made`:
/// the array is read once that byte is set. Called by the front end before
/// the title runs.
pub fn persistent_tables(array: usize, count: usize, made: usize, layout_at: usize, table_at: usize) {
    for (slot, value) in OBJECTS.iter().zip([array, count, made, layout_at, table_at]) {
        slot.store(value, Relaxed);
    }
}

/// One persistent table.
struct Table {
    start: u64,
    end: u64,
    index: u32,
}

/// The persistent tables, by address, and by its index in the title's
/// array each one's layout (0: no table there) and count of writes.
struct Persistent {
    tables: Vec<Table>,
    layouts: Box<[u64]>,
    writes: Box<[AtomicU64]>,
    /// The first table's start and the last one's end.
    low: u64,
    high: u64,
}

impl Persistent {
    /// The index of the table that begins at `table`.
    fn at(&self, table: u64) -> Option<u32> {
        let i = self.tables.partition_point(|t| t.start < table);
        self.tables.get(i).filter(|t| t.start == table).map(|t| t.index)
    }

    /// Whether `[dst, end)` can meet a table at all.
    #[inline]
    fn near(&self, dst: u64, end: u64) -> bool {
        end > self.low && dst < self.high
    }

    /// The tables `[dst, end)` meets. They are disjoint: from the last that
    /// begins at or before `dst`.
    fn met(&self, dst: u64, end: u64) -> impl Iterator<Item = &Table> {
        let from = self.tables.partition_point(|t| t.start <= dst).saturating_sub(1);
        self.tables[from..].iter().take_while(move |t| t.start < end).filter(move |t| t.end > dst)
    }

    /// Moves the count of writes of each table `[dst, end)` meets.
    #[inline(never)]
    fn moved(&self, dst: u64, end: u64) {
        for t in self.met(dst, end) {
            self.writes[t.index as usize].fetch_add(1, Relaxed);
        }
    }
}

static PERSISTENT: OnceLock<Persistent> = OnceLock::new();

/// The persistent tables, read from the title's array once the title has
/// made its objects; none before (or without the front end's place of it).
fn persistent() -> Option<&'static Persistent> {
    if let Some(p) = PERSISTENT.get() {
        return Some(p);
    }
    let [array, count, made, layout_at, table_at] = OBJECTS.each_ref().map(|a| a.load(Relaxed));
    // SAFETY: a byte of the title's image, which the front end placed.
    if array == 0 || count == 0 || made == 0 || unsafe { (made as *const u8).read_volatile() } == 0 {
        return None;
    }
    let mut tables = Vec::with_capacity(count);
    let mut layouts = vec![0u64; count].into_boxed_slice();
    for i in 0..count {
        // SAFETY: the title's array of `count` pointers, in its image.
        let object = unsafe { ((array + 8 * i) as *const usize).read_volatile() };
        if object == 0 {
            continue;
        }
        // SAFETY: a table object the title made, which lives until its
        // shutdown.
        let (layout, start) = unsafe {
            (((object + layout_at) as *const u64).read() & !3, ((object + table_at) as *const u64).read())
        };
        if layout == 0 || start == 0 {
            continue;
        }
        // SAFETY: the object's layout, title data.
        let slots = u64::from(unsafe { ((layout + 8) as *const u16).read_unaligned() });
        layouts[i] = layout;
        tables.push(Table { start, end: start + 32 * slots, index: i as u32 });
    }
    tables.sort_by_key(|t| t.start);
    let (low, high) = (tables.first().map_or(0, |t| t.start), tables.iter().map(|t| t.end).max().unwrap_or(0));
    let writes = (0..count).map(|_| AtomicU64::new(0)).collect();
    let p = PERSISTENT.get_or_init(|| Persistent { tables, layouts, writes, low, high });
    tracing::debug!(
        tables = p.tables.len(),
        "descriptor tables: the persistent ones read from the title's table objects, {:#x} to {:#x}",
        p.low,
        p.high
    );
    Some(p)
}

/// The count of writes into persistent table `i` so far.
pub(crate) fn writes(i: u32) -> u64 {
    PERSISTENT.get().and_then(|p| p.writes.get(i as usize)).map_or(0, |w| w.load(Relaxed))
}

/// The device is about to write the view descriptors `[dst, dst + len)`
/// (bytes): in a rewrite of a global table, each persistent table they meet is
/// kept from draws until the rewrite ends.
///
/// Asked for every view the title makes, nearly all of them outside a
/// rewrite: only the thread's flag is read in the caller, and the frame the
/// search needs is set up in a function of its own.
#[inline]
pub(crate) fn will_write(dst: u64, len: u64) {
    if crate::list::tables_rewriting() {
        rewrite_will_write(dst, len);
    }
}

/// [`will_write`] on a thread that rewrites a global table.
#[inline(never)]
fn rewrite_will_write(dst: u64, len: u64) {
    let Some(p) = persistent() else {
        return;
    };
    let end = dst + len;
    if p.near(dst, end) {
        p.met(dst, end).for_each(|t| crate::list::table_writing(t.index));
    }
}

/// The device wrote the view descriptors `[dst, dst + len)` (bytes): each
/// persistent table it meets has its count of writes moved.
#[inline]
pub(crate) fn written(dst: u64, len: u64) {
    let Some(p) = PERSISTENT.get() else {
        return;
    };
    let end = dst + len;
    if p.near(dst, end) {
        p.moved(dst, end);
    }
}

#[cfg(test)]
mod persistent_tests {
    use super::*;

    /// Tables 3 and 1 of the title's array, side by side, and 0 after a gap.
    fn tables() -> Persistent {
        let table = |start, end, index| Table { start, end, index };
        Persistent {
            tables: vec![table(0x1000, 0x1040, 3), table(0x1040, 0x1060, 1), table(0x2000, 0x2080, 0)],
            layouts: vec![0; 4].into_boxed_slice(),
            writes: (0..4).map(|_| AtomicU64::new(0)).collect(),
            low: 0x1000,
            high: 0x2080,
        }
    }

    #[test]
    fn a_write_meets_exactly_the_tables_it_overlaps() {
        let p = tables();
        // The definition, for every range of slots over and around them.
        for dst in (0xFC0..0x20C0u64).step_by(0x20) {
            for len in [1, 0x20, 0x40, 0x80, 0x1000] {
                let end = dst + len;
                let expected: Vec<u32> =
                    p.tables.iter().filter(|t| t.start < end && t.end > dst).map(|t| t.index).collect();
                let met: Vec<u32> = p.met(dst, end).map(|t| t.index).collect();
                assert_eq!(met, expected, "{dst:#x}+{len:#x}");
                assert!(p.near(dst, end) || expected.is_empty(), "{dst:#x}+{len:#x} passed over");
            }
        }
    }

    #[test]
    fn each_table_met_has_its_own_count_moved_once() {
        let p = tables();
        p.moved(0x1020, 0x1060);
        p.moved(0x1040, 0x1041);
        p.moved(0x1800, 0x1820);
        let counts: Vec<u64> = p.writes.iter().map(|w| w.load(Relaxed)).collect();
        assert_eq!(counts, [0, 2, 0, 1]);
    }
}

/// What is counted of tables' lists, since the start.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum N {
    /// Fills noted ([`filled`]).
    Fills,
    /// Lists built, of transient and of persistent tables, and the entries
    /// in them.
    BuiltTransient,
    BuiltPersistent,
    Entries,
    /// Of those entries, the ones named by their bytes' place in the heap
    /// view (`crate::draw`'s `bytes_word`); and the views made of such
    /// bytes at a bind, for a stage whose program takes the entry's word as
    /// a slot alone, and those of them for a program that takes every entry
    /// of the table so (a replacement shader, a table reached at a place
    /// the code computes).
    Bytes,
    ByteViews,
    ByteViewsEvery,
    /// Binds that found their table's list standing with nothing owed by
    /// the entries their stage reads, and of them those with no entry of
    /// the list owed (no entry read).
    Found,
    Skipped,
    /// Binds that made entries their stage reads readable, and those
    /// entries.
    Worked,
    WorkedEntries,
    /// Standing lists whose entries were taken again (a record's staged
    /// slot may have moved), whose entries' work became owed again (the
    /// host list's bits of buffer views or of texture views emptied), and
    /// whose entries of buffer objects' copies' work did (a write lock on
    /// an object opened).
    Retaken,
    Emptied,
    Opened,
    /// Lists copied forward into the scratch chunk a bind reads.
    Copied,
    /// Transient lists built from the list of the fill before at their
    /// root slot (`crate::draw`'s `State::stand`): those lists, the entries
    /// they carried from it, and the lists that kept its place (no word
    /// changed).
    Carries,
    Carried,
    CarriesInPlace,
    /// Diagnostics builds' check: carried entries
    /// whose word was found again as a build finds it, and those found
    /// another.
    #[cfg(feature = "diagnostics")]
    CarryCompared,
    #[cfg(feature = "diagnostics")]
    CarryDifferent,
    /// Of the carried words a build finds another for, not counted
    /// different: a slot of a set of views of per-frame memory that ended
    /// (the list's word shows the same view until the list ends).
    #[cfg(feature = "diagnostics")]
    CarrySetEnded,
    /// Root arguments at a bind (`crate::draw`'s `Sent`): tables, views and
    /// blocks of constants sent to the host list, and those not sent as the
    /// list had them.
    RootTables,
    RootTablesSame,
    RootViews,
    RootViewsSame,
    RootConstants,
    RootConstantsSame,
    /// Draws and dispatches dropped for a table nothing described.
    Dropped,
    /// Fills whose layout has +10 or +12 set.
    OddLayouts,
}

const COUNTS: usize = N::OddLayouts as usize + 1;

static TOTAL: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// A thread's counts not yet in [`TOTAL`], and how many were added since
/// they last went there.
struct Local {
    counts: [Cell<u64>; COUNTS],
    adds: Cell<u32>,
}

thread_local! {
    static LOCAL: Local = const { Local { counts: [const { Cell::new(0) }; COUNTS], adds: Cell::new(0) } };
}

/// A thread's counts go to the total after this many additions.
const TOGETHER: u32 = 256;

/// Counts `by` of `n`. The recording threads count at every bind of every
/// table, so each counts for itself and adds to the total [`TOGETHER`] at a
/// time (a report is short of what its threads still hold: under that many
/// additions each); and only where a report is printed (a diagnostics
/// build, or with the card's time). What is rare and says a premise is
/// wrong is counted at once, always.
#[inline(always)]
pub(crate) fn add(n: N, by: u64) {
    if matches!(n, N::Dropped | N::OddLayouts) {
        TOTAL[n as usize].fetch_add(by, Relaxed);
        return;
    }
    if !(cfg!(feature = "diagnostics") || crate::cardzones::times()) {
        return;
    }
    add_slow(n, by);
}

#[cold]
#[inline(never)]
fn add_slow(n: N, by: u64) {
    LOCAL.with(|l| {
        let c = &l.counts[n as usize];
        c.set(c.get() + by);
        l.adds.set(l.adds.get() + 1);
        if l.adds.get() == TOGETHER {
            l.adds.set(0);
            for (total, mine) in TOTAL.iter().zip(&l.counts) {
                match mine.replace(0) {
                    0 => {}
                    v => {
                        total.fetch_add(v, Relaxed);
                    }
                }
            }
        }
    });
}

/// The counts since the last call with `seen`, per frame.
fn since(seen: &Mutex<[u64; COUNTS]>, frames: f64) -> [f64; COUNTS] {
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    std::array::from_fn(|i| {
        let now = TOTAL[i].load(Relaxed);
        let n = now.wrapping_sub(seen[i]);
        seen[i] = now;
        n as f64 / frames
    })
}

/// The counts as a report's text.
fn text(v: &[f64; COUNTS]) -> String {
    let at = |n: N| v[n as usize];
    format!(
        "{:.0} fills noted; lists built {:.0} of transient tables, {:.0} of persistent ones ({:.0} entries, {:.0} of \
         them views named by their bytes' place in the heap view; {:.1} views made of such bytes for a stage whose program \
         takes the entry as a slot alone, {:.1} of them for a program that takes every entry of the table so); binds of a standing list: {:.0} with nothing owed by the entries their stage reads ({:.0} of them with no entry of the \
         list owed: none read), {:.0} that made {:.0} entries readable; {:.0} standing lists taken again (a staged slot \
         may have moved), {:.0} with their entries' work owed again (bits emptied), {:.0} with their buffer objects' \
         entries' work owed again (a write lock on an object opened); {:.1} lists copied forward into a bind's scratch \
         chunk; {:.1} draws or dispatches dropped for a table nothing described; {:.1} fills whose layout has +10 or +12 \
         set; {:.0} transient lists built from the list of the fill before at their root slot, {:.0} entries carried \
         from it, {:.0} of those lists in its place (no word changed); root arguments at a bind, sent and not sent as \
         the host list had them: tables {:.0} and {:.0}, views {:.0} and {:.0}, blocks of constants {:.0} and {:.0}{}",
        at(N::Fills),
        at(N::BuiltTransient),
        at(N::BuiltPersistent),
        at(N::Entries),
        at(N::Bytes),
        at(N::ByteViews),
        at(N::ByteViewsEvery),
        at(N::Found),
        at(N::Skipped),
        at(N::Worked),
        at(N::WorkedEntries),
        at(N::Retaken),
        at(N::Emptied),
        at(N::Opened),
        at(N::Copied),
        at(N::Dropped),
        at(N::OddLayouts),
        at(N::Carries),
        at(N::Carried),
        at(N::CarriesInPlace),
        at(N::RootTables),
        at(N::RootTablesSame),
        at(N::RootViews),
        at(N::RootViewsSame),
        at(N::RootConstants),
        at(N::RootConstantsSame),
        carry_check_text(v),
    )
}

/// The check's counts, for [`text`].
fn carry_check_text(_v: &[f64; COUNTS]) -> String {
    #[cfg(feature = "diagnostics")]
    return format!(
        "; check: {:.0} carried words compared with the word a build finds, {:.3} different, {:.3} more a slot of \
         an ended set of views of per-frame memory",
        _v[N::CarryCompared as usize],
        _v[N::CarryDifferent as usize],
        _v[N::CarrySetEnded as usize],
    );
    #[cfg(not(feature = "diagnostics"))]
    String::new()
}

/// The diagnostics report's line (`crate::descriptor::host::drawstat`).
#[cfg(feature = "diagnostics")]
pub(crate) fn line(frames: f64) {
    static SEEN: Mutex<[u64; COUNTS]> = Mutex::new([0; COUNTS]);
    tracing::debug!("  descriptor tables from the title's fills per frame: {}", text(&since(&SEEN, frames)));
}

/// Behind the report of the card's time (`LARP_CARD_TIMES`): the counts
/// since the last report, `frames` being the frames of that time.
pub(crate) fn report(frames: f64) {
    static SEEN: Mutex<[u64; COUNTS]> = Mutex::new([0; COUNTS]);
    tracing::info!(
        "descriptor tables from the title's fills (LARP_CARD_TIMES), per frame over {frames:.0} frames: {}",
        text(&since(&SEEN, frames))
    );
}
