//! Names the faulting code when title code crashes.
//!
//! A vectored handler sees every exception first, so it only prints the
//! kinds that end a process (access violations and the like, and
//! breakpoints: titles assert with `int3`, fatal without a debugger) as
//! first-chance, since a handler may still take them (ntdll's loader does
//! with its own probes). What nobody handles, of any kind (an uncaught C++
//! exception too), is reported from the unhandled-exception filter
//! (`report_unhandled`, which the runtime calls ahead of the title's own)
//! and appended to the crash log, with the title's last debug output, which
//! often states the reason. Panics of ours go to the crash log too.
//!
//! Heap corruption (`0xC0000374`) is the exception: the unhandled filter
//! does not run for it, and the damaged heap cannot be used to describe it,
//! so the vectored handler reports it at once without allocating (see
//! `heap_report`).

use std::fmt::{self, Write as _};
use std::io::Write;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{
    EXCEPTION_ACCESS_VIOLATION, EXCEPTION_BREAKPOINT, EXCEPTION_ILLEGAL_INSTRUCTION,
    EXCEPTION_INT_DIVIDE_BY_ZERO, EXCEPTION_PRIV_INSTRUCTION, EXCEPTION_STACK_OVERFLOW, HMODULE,
};

use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, CONTEXT, EXCEPTION_POINTERS, M128A, RtlLookupFunctionEntry,
    RtlVirtualUnwind, SetUnhandledExceptionFilter, UNW_FLAG_NHANDLER,
};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits;

const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
/// Frames listed per report.
pub(crate) const MAX_FRAMES: usize = 40;

/// Only plain values cross into the fault handler. Even a fault during
/// unwinding must never leave a pointer into a compiler worker's stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PsoPhase {
    Validation,
    StartupLoad,
    StartupMake,
    DemandLoad,
    DemandMake,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PsoKind {
    Compute,
    Graphics,
    Stream,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PsoStage {
    Ls, Hs, Es, Gs, Vs, Ps, Ms, Cs, Pipeline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PsoContext {
    pub phase: PsoPhase,
    pub id: u128,
    pub kind: PsoKind,
    pub stage: PsoStage,
    pub input: Option<u64>,
    pub run: u128,
    pub worker: u32,
    pub sequence: u64,
}

impl std::fmt::Display for PsoContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "pso phase={:?} id={:032x} kind={:?} stage={:?}",
            self.phase, self.id, self.kind, self.stage)?;
        if let Some(input) = self.input {
            write!(f, " input={input:016x}")?;
        }
        write!(f, " run={:032x} worker={} sequence={}", self.run, self.worker, self.sequence)
    }
}

thread_local! {
    static PSO: std::cell::Cell<Option<PsoContext>> = const { std::cell::Cell::new(None) };
}

pub fn with_pso_context<T>(context: PsoContext, call: impl FnOnce() -> T) -> T {
    struct Restore(Option<PsoContext>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PSO.set(self.0);
        }
    }
    let _restore = Restore(PSO.replace(Some(context)));
    call()
}

/// The file crash reports are appended to, besides being printed.
static LOG: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
// Opening a path can allocate. Keep an append handle ready for SEH.
static SEH_LOG: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();

/// Also appends every unhandled-exception report and panic to `file`, so a
/// crash can be read after the console is gone.
pub fn log_crashes_to(file: std::path::PathBuf) {
    if LOG.set(file).is_ok() {
        if let Some(handle) = LOG.get().and_then(|path| open_crash_log(path).ok()) {
            let _ = SEH_LOG.set(handle);
        }
        let print = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            larp_core::logging::flush();
            append_to_log(&format!(
                "larp: panic on thread {:?}: {info}\n{}",
                std::thread::current().name().unwrap_or("?"),
                title_output()
            ));
            print(info);
        }));
    }
}

/// Prints a trapped import or other non-exception failure and appends it to
/// the crash log even if the launcher closed its stderr pipe.
pub fn log_crash(text: &str) {
    larp_core::logging::flush();
    let text = format!("{text}\n{}", title_output());
    append_to_log(&text);
    let _ = std::io::stderr().write_all(text.as_bytes());
}

fn open_crash_log(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

fn append_to_log(text: &str) {
    let Some(file) = LOG.get() else { return };
    if let Ok(mut f) = open_crash_log(file) {
        write_header(&mut f);
        let _ = writeln!(f, "{text}");
    }
}

fn write_header(file: &mut impl Write) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut header = Text::<96>::new();
    let _ = writeln!(header, "unix time {now}, process {}", std::process::id());
    let _ = file.write_all(header.as_str().as_bytes());
}

/// The title's last debug messages, kept for crash reports.
static SAID: std::sync::Mutex<std::collections::VecDeque<String>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
const SAID_MESSAGES: usize = 8;

/// Keeps a debug message (possibly multiline) for the next crash report.
pub fn note_title_output(message: &str) {
    if message.is_empty() {
        return;
    }
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.len() == SAID_MESSAGES {
        said.pop_front();
    }
    said.push_back(message.to_owned());
}

/// The kept lines, one per report line; nothing if another thread holds
/// them (it may be the one that faulted).
fn title_output() -> String {
    let Ok(said) = SAID.try_lock() else {
        return String::new();
    };
    format_title_output(said.iter().map(String::as_str))
}

// The launcher reads stderr and the crash log one line at a time. A continuation
// of an OutputDebugString message must never look like a new fault header.
fn title_lines<'a>(messages: impl Iterator<Item = &'a str>) -> impl Iterator<Item = &'a str> {
    messages
        .flat_map(str::lines)
        .flat_map(|line| line.split('\r'))
}

fn format_title_output<'a>(messages: impl Iterator<Item = &'a str>) -> String {
    let mut output = String::new();
    for line in title_lines(messages) {
        output.push_str("  title said: ");
        output.push_str(line);
        output.push('\n');
    }
    output
}

/// Install only the final crash reporter for tools that run the GPU driver
/// without loading the title. Do not intercept handled exceptions or emulate
/// any title instructions during offline shader compilation.
pub fn report_unhandled_crashes() {
    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system passes the exception being dispatched.
        unsafe { report_unhandled(info) };
        EXCEPTION_CONTINUE_SEARCH
    }
    // SAFETY: the callback is valid until process exit and continues the
    // system's normal exception handling after reporting.
    unsafe { SetUnhandledExceptionFilter(Some(filter)) };
}

/// Installs the handlers; call once before running title code.
pub fn report_crashes() {
    // SAFETY: the handler stays valid for the process lifetime.
    unsafe { AddVectoredExceptionHandler(0, Some(handler)) };
    // The title later installs its own filter and calls report_unhandled first.
    report_unhandled_crashes();
    #[cfg(feature = "diagnostics")]
    crate::tls_watch::install();
}

/// `STATUS_HEAP_CORRUPTION`: ntdll found a damaged heap block (a double
/// free, a write past an allocation). Nothing continues after it.
const HEAP_CORRUPTION: i32 = 0xC000_0374_u32 as i32;

/// What the vectored handler reports as it happens.
const FATAL: [i32; 7] = [
    EXCEPTION_ACCESS_VIOLATION,
    EXCEPTION_ILLEGAL_INSTRUCTION,
    EXCEPTION_PRIV_INSTRUCTION,
    EXCEPTION_INT_DIVIDE_BY_ZERO,
    EXCEPTION_STACK_OVERFLOW,
    EXCEPTION_BREAKPOINT,
    HEAP_CORRUPTION,
];

fn is_fatal(code: i32) -> bool {
    FATAL.contains(&code)
}

/// Fallback for instructions left by `console_insn::emulate`. Leave `clzero`
/// to that handler alone: it may have refused an unwritable cache line.
/// `monitorx`/`mwaitx` are wait hints, so a spin loop works with mwaitx as a yield.
unsafe fn emulate_amd_only(info: *mut EXCEPTION_POINTERS) -> bool {
    // SAFETY: the system passes valid exception pointers. The faulting
    // instruction's first byte was readable when the CPU fetched it, and
    // with it the rest of its page; that it still is rests on the title
    // not unmapping or protecting code another of its threads is running
    // (as `console_insn::emulate`, which reads it first, rests on it).
    unsafe {
        let record = &*(*info).ExceptionRecord;
        let context = &mut *(*info).ContextRecord;
        if record.ExceptionCode != EXCEPTION_ILLEGAL_INSTRUCTION {
            return false;
        }
        let code = context.Rip as *const u8;
        // Only bytes inside the faulting instruction's page are read, by
        // every form below: the next page may not be mapped, and an
        // instruction the CPU refused may be one byte long.
        let room = 0x1000 - (context.Rip as usize & 0xfff);
        let mut bytes = [0u8; 32];
        let n = room.min(bytes.len());
        std::ptr::copy_nonoverlapping(code, bytes.as_mut_ptr(), n);
        match bytes[..n] {
            [0x0f, 0x01, 0xfa, ..] => {}
            [0x0f, 0x01, 0xfb, ..] => std::thread::yield_now(),
            _ => {
                if let Some(pass) = clwb_loop(&bytes[..n])
                    && let Some(end) =
                        clwb_loop_end(*gpr(context, pass.base), *gpr(context, pass.limit))
                {
                    // A whole write-back loop in one exception (see `clwb_loop`).
                    let limit = *gpr(context, pass.limit);
                    *gpr(context, pass.base) = end;
                    let flags = cmp_flags(end, limit);
                    context.EFlags = context.EFlags & !CMP_FLAGS | flags;
                    context.Rip += pass.len as u64;
                    return true;
                }
                if let Some(len) = clwb_len(&bytes[..n]) {
                    // A write-back hint: the PC's memory is coherent, so it has nothing to do.
                    context.Rip += len as u64;
                    return true;
                }
                let Some(len) = sse4a(&bytes[..n], &mut context.Anonymous.FltSave.XmmRegisters) else {
                    return false;
                };
                context.Rip += len as u64;
                return true;
            }
        }
        context.Rip += 3;
    }
    true
}

/// `clwb m8` (`66 [rex] 0f ae /6`, a memory operand), which Intel CPUs before
/// Ice Lake lack: its length, or `None` for any other instruction or one
/// that does not end inside `code` (the bytes read of the faulting page).
fn clwb_len(code: &[u8]) -> Option<usize> {
    let at = if *code.get(1)? & 0xf0 == 0x40 { 2 } else { 1 };
    if *code.first()? != 0x66 || code.get(at..at + 2)? != [0x0f, 0xae] {
        return None;
    }
    let modrm = *code.get(at + 2)?;
    let (mode, rm) = (modrm >> 6, modrm & 7);
    if mode == 3 || (modrm >> 3) & 7 != 6 {
        return None;
    }
    let mut len = at + 3;
    let mut base = rm;
    if rm == 4 {
        base = *code.get(len)? & 7;
        len += 1;
    }
    len += match mode {
        0 if rm == 5 || (rm == 4 && base == 5) => 4,
        1 => 1,
        2 => 4,
        _ => 0,
    };
    (len <= code.len()).then_some(len)
}

/// A `clwb` write-back loop as the title's compilers build it, one cache line a
/// pass (`base` and `limit` any registers):
///
/// ```text
/// top: clwb [base]
///      add  base, 0x40
///      cmp  base, limit
///      jbe  top
/// ```
///
/// An exception costs about a microsecond and the title writes back whole
/// buffers this way while it loads, so the loop is done in one: `clwb` has
/// nothing to do on the PC, `base` ends past `limit` as the last pass leaves it.
struct ClwbLoop {
    base: u8,
    limit: u8,
    /// Bytes from `clwb` to the instruction after `jbe`.
    len: usize,
}

/// The `base` a [`clwb_loop`] leaves when it ends without `add base, 0x40`
/// carrying past `u64::MAX`, or `None` if it would (the loop is then left to
/// the processor, its `clwb` done alone).
fn clwb_loop_end(base: u64, limit: u64) -> Option<u64> {
    let step = if base <= limit {
        ((limit - base) / 64 + 1).checked_mul(64)?
    } else {
        64
    };
    let end = base.checked_add(step)?;
    (end > limit).then_some(end)
}

fn clwb_loop(code: &[u8]) -> Option<ClwbLoop> {
    // clwb [base]: 66 [40|41] 0f ae, ModRM mod 00, reg 6, no SIB or displacement.
    let (rex, at) = match code.get(1)? {
        0x40 | 0x41 => (code[1], 2),
        _ => (0, 1),
    };
    if *code.first()? != 0x66 || code.get(at..at + 2)? != [0x0f, 0xae] {
        return None;
    }
    let modrm = *code.get(at + 2)?;
    let rm = modrm & 7;
    if modrm >> 6 != 0 || (modrm >> 3) & 7 != 6 || rm == 4 || rm == 5 {
        return None;
    }
    let base = rm | (rex & 1) << 3;
    // add base, 0x40: REX.W(+B) 83 /0 ib.
    let add = at + 3;
    if *code.get(add..add + 4)? != [0x48 | base >> 3, 0x83, 0xc0 | (base & 7), 0x40] {
        return None;
    }
    // cmp base, limit: REX.W 39 /r with base in r/m.
    let cmp = add + 4;
    let &[cmp_rex @ 0x48..=0x4f, 0x39, cmp_modrm] = code.get(cmp..cmp + 3)? else {
        return None;
    };
    if cmp_modrm >> 6 != 3 || (cmp_modrm & 7 | (cmp_rex & 1) << 3) != base {
        return None;
    }
    let limit = (cmp_modrm >> 3) & 7 | (cmp_rex & 4) << 1;
    // jbe top.
    let jump = cmp + 3;
    let len = jump + 2;
    if *code.get(jump)? != 0x76 || i64::from(*code.get(jump + 1)? as i8) != -(len as i64) {
        return None;
    }
    (limit != base).then_some(ClwbLoop { base, limit, len })
}

/// The general register numbered `n` as instructions encode it.
fn gpr(context: &mut CONTEXT, n: u8) -> &mut u64 {
    match n & 15 {
        0 => &mut context.Rax,
        1 => &mut context.Rcx,
        2 => &mut context.Rdx,
        3 => &mut context.Rbx,
        4 => &mut context.Rsp,
        5 => &mut context.Rbp,
        6 => &mut context.Rsi,
        7 => &mut context.Rdi,
        8 => &mut context.R8,
        9 => &mut context.R9,
        10 => &mut context.R10,
        11 => &mut context.R11,
        12 => &mut context.R12,
        13 => &mut context.R13,
        14 => &mut context.R14,
        _ => &mut context.R15,
    }
}

/// The status flags `cmp a, b` leaves (CF, PF, AF, ZF, SF, OF) as `EFLAGS` bits.
fn cmp_flags(a: u64, b: u64) -> u32 {
    let r = a.wrapping_sub(b);
    u32::from(a < b)
        | u32::from((r as u8).count_ones().is_multiple_of(2)) << 2
        | (((a ^ b ^ r) >> 4) as u32 & 1) << 4
        | u32::from(r == 0) << 6
        | ((r >> 63) as u32) << 7
        | ((((a ^ b) & (a ^ r)) >> 63) as u32) << 11
}
const CMP_FLAGS: u32 = 0x8d5;

/// SSE4a's `extrq`/`insertq` (register forms, the only ones there are) on
/// the saved XMM registers; returns the instruction's length, or `None`
/// for any other instruction or one that does not end inside `code` (the
/// bytes read of the faulting page).
fn sse4a(code: &[u8], xmm: &mut [M128A; 16]) -> Option<usize> {
    let b = |i: usize| code.get(i).copied();
    let prefix = b(0)?;
    if !matches!(prefix, 0x66 | 0xf2) {
        return None;
    }
    let (rex, at) = if b(1)? & 0xf0 == 0x40 {
        (b(1)?, 2)
    } else {
        (0, 1)
    };
    if b(at)? != 0x0f || !matches!(b(at + 1)?, 0x78 | 0x79) {
        return None;
    }
    let modrm = b(at + 2)?;
    if modrm >> 6 != 3 {
        return None;
    }
    let dst = usize::from((modrm >> 3) & 7 | (rex & 4) << 1);
    let src = usize::from(modrm & 7 | (rex & 1) << 3);
    let immediate = b(at + 1)? == 0x78;
    let (fields, len) = if immediate {
        ((b(at + 3)?, b(at + 4)?), at + 5)
    } else {
        // extrq reads its fields from src's low half, insertq from its high.
        let f = if prefix == 0x66 { xmm[src].Low } else { xmm[src].High as u64 };
        ((f as u8, (f >> 8) as u8), at + 3)
    };
    let (n, at_bit) = (u32::from(fields.0 & 63), u32::from(fields.1 & 63));
    let bits = if n == 0 { 64 } else { n };
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    if prefix == 0x66 {
        // extrq: register form takes its fields from src, works on dst.
        if immediate && (modrm >> 3) & 7 != 0 {
            return None;
        }
        let target = if immediate { src } else { dst };
        xmm[target].Low = (xmm[target].Low >> at_bit) & mask;
    } else {
        let value = (xmm[src].Low & mask) << at_bit;
        xmm[dst].Low = xmm[dst].Low & !(mask << at_bit) | value;
    }
    Some(len)
}

pub(crate) unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    // A fault inside the heap-corruption report (its unwind reading a
    // damaged frame) must not enter recovery, emulation or another report.
    if heap_report::reporting_on_this_thread() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    // SAFETY: the system passes valid exception pointers.
    let fault = unsafe { &*(*info).ExceptionRecord };
    if fault.ExceptionCode == EXCEPTION_ACCESS_VIOLATION
        // SAFETY: the faulting thread's context for this exception.
        && crate::parachute_guard::recover(fault, unsafe { &mut *(*info).ContextRecord })
    {
        return -1; // EXCEPTION_CONTINUE_EXECUTION
    }
    // an instruction of the console's CPU this one lacks: emulated, the title goes on
    if fault.ExceptionCode == EXCEPTION_ILLEGAL_INSTRUCTION {
        // SAFETY: the faulting thread's context, for the exception being dispatched.
        let r = unsafe { crate::console_insn::emulate(&mut *(*info).ContextRecord) };
        if r != 0 {
            return r;
        }
        // Recover exact UD2 sites emitted by the Sandy/Ivy Bridge rewriter.
        // SAFETY: the system supplies the faulting thread's live context.
        let ctx = unsafe { &mut *(*info).ContextRecord };
        if crate::ud2_traps::has_traps() && unsafe { crate::ud2_traps::emulate(ctx) } {
            return -1;
        }
        // SAFETY: fallback decoding is bounded to the current page.
        if unsafe { crate::ud2_traps::emulate_faulting(ctx) } {
            return -1;
        }
    }
    // SAFETY: the system passes valid exception pointers.
    if unsafe { emulate_amd_only(info) } {
        return -1; // EXCEPTION_CONTINUE_EXECUTION
    }
    if is_fatal(fault.ExceptionCode) {
        // SAFETY: as above.
        unsafe { report("first-chance exception", info, false) };
    }
    EXCEPTION_CONTINUE_SEARCH
}

/// For an unhandled-exception filter: reports the exception that is about
/// to end the process, and appends it to the crash log.
///
/// # Safety
/// `info` comes from the system, for an exception being dispatched.
pub unsafe fn report_unhandled(info: *const EXCEPTION_POINTERS) {
    // SAFETY: forwarded from the caller.
    unsafe { report("unhandled exception", info, true) };
}

/// Diagnostic pointers may be stale. Let Windows check the source range and
/// discard partial reads instead of faulting again inside the crash reporter.
fn diagnostic_read(address: usize, bytes: &mut [u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    if address == 0 || address.checked_add(bytes.len()).is_none() {
        return false;
    }
    let mut copied = 0;
    // SAFETY: the destination is a writable slice. Windows checks the source.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const _,
            bytes.as_mut_ptr().cast(),
            bytes.len(),
            &mut copied,
        )
    };
    ok != 0 && copied == bytes.len()
}

fn diagnostic_bytes<const N: usize>(address: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    diagnostic_read(address, &mut bytes).then_some(bytes)
}

// The faulting thread may hold the allocator lock. Format into fixed
// storage, keeping a complete UTF-8 prefix if a diagnostic is too long.
struct Text<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Text<N> {
    fn new() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

impl<const N: usize> fmt::Write for Text<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut n = s.len().min(N - self.len);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        if n == s.len() {
            Ok(())
        } else {
            Err(fmt::Error)
        }
    }
}

impl<const N: usize> fmt::Display for Text<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<const N: usize> From<&str> for Text<N> {
    fn from(value: &str) -> Self {
        let mut text = Self::new();
        let _ = text.write_str(value);
        text
    }
}

macro_rules! fixed {
    ($size:expr, $($args:tt)*) => {{
        let mut text = Text::<$size>::new();
        let _ = write!(text, $($args)*);
        text
    }};
}

/// Up to one x86 instruction, without probing beyond the faulting page.
fn instruction_bytes(at: usize) -> Text<45> {
    let mut buffer = [0; 15];
    let n = (0x1000 - (at & 0xfff)).min(buffer.len());
    let bytes = &mut buffer[..n];
    if !diagnostic_read(at, bytes) {
        return "unreadable".into();
    }
    let mut text = Text::new();
    for (i, byte) in bytes.iter().enumerate() {
        let _ = write!(text, "{}{byte:02x}", if i == 0 { "" } else { " " });
    }
    text
}

/// Look for the NUL terminator in bounded chunks, never probing the next
/// page until we know we need it.
fn diagnostic_string(mut at: usize) -> Option<Text<1024>> {
    let mut bytes = [0; 1024];
    let mut len = 0;
    while len < bytes.len() {
        let n = 64.min(bytes.len() - len).min(0x1000 - (at & 0xfff));
        let chunk = &mut bytes[len..len + n];
        if !diagnostic_read(at, chunk) {
            return None;
        }
        if let Some(end) = chunk.iter().position(|&b| b == 0) {
            let mut text = Text::new();
            for part in bytes[..len + end].utf8_chunks() {
                if text.write_str(part.valid()).is_err() {
                    break;
                }
                if !part.invalid().is_empty()
                    && text.write_char(char::REPLACEMENT_CHARACTER).is_err()
                {
                    break;
                }
            }
            return Some(text);
        }
        len += n;
        at = at.checked_add(n)?;
    }
    None
}

/// MSVC's code for a C++ throw, and its magic first parameter.
const CPP_EXCEPTION: i32 = 0xE06D_7363_u32 as i32;
const CPP_MAGIC: usize = 0x1993_0520;

/// MSVC rethrows have no ThrowInfo. Otherwise use the first catchable
/// type for the name, even when the object or an optional base is unreadable.
fn thrown(p: &[usize]) -> Text<2050> {
    let [CPP_MAGIC, object, info, image, ..] = *p else {
        return "unknown type".into();
    };
    if info == 0 {
        return "rethrow".into();
    }
    if image == 0 {
        return "unknown type".into();
    }
    throw_detail(object, info, image).unwrap_or_else(|| "unknown type".into())
}

fn throw_detail(object: usize, info: usize, image: usize) -> Option<Text<2050>> {
    let word = |at| diagnostic_bytes(at).map(u32::from_le_bytes);
    let rva = |at| {
        let offset = word(at)?;
        if offset == 0 {
            return None;
        }
        image.checked_add(offset as usize)
    };
    // ThrowInfo +12 names the catchable type array (count, then RVAs).
    let types = rva(info.checked_add(12)?)?;
    let count = word(types)? as usize;
    if count == 0 {
        return None;
    }
    let catchable = |i: usize| {
        let kind = rva(types.checked_add(4 + 4 * i)?)?;
        let descriptor = rva(kind.checked_add(4)?)?;
        let name = diagnostic_string(descriptor.checked_add(16)?)?;
        Some((kind, name))
    };
    let (kind, first) = catchable(0)?;
    let mut detail = Text::from(first.as_str());
    if object == 0 {
        return Some(detail);
    }
    if matches!(first.as_str(), ".H" | ".I" | ".J" | ".K") {
        if let Some(value) = word(object) {
            let _ = write!(detail, " = {value:#010x}");
        }
        return Some(detail);
    }

    // Bound the search even if the array count was damaged. A derived type
    // may have another base before std::exception. Its PMD gives the byte
    // displacement (+8). Skip virtual bases (+12 != -1) and their tables.
    const STD_EXCEPTION: &str = ".?AVexception@std@@";
    let message = || {
        let base = if first.as_str() == STD_EXCEPTION {
            kind
        } else {
            (1..count.min(64)).find_map(|i| {
                let (base, name) = catchable(i)?;
                (name.as_str() == STD_EXCEPTION).then_some(base)
            })?
        };
        if word(base.checked_add(12)?)? != u32::MAX {
            return None;
        }
        let displacement = word(base.checked_add(8)?)? as i32;
        let message_ptr = object
            .checked_add_signed(displacement as isize)?
            .checked_add(size_of::<usize>())?;
        diagnostic_string(usize::from_le_bytes(diagnostic_bytes(message_ptr)?))
    };
    if let Some(text) = message() {
        let _ = write!(detail, ": {text}");
    }
    Some(detail)
}

// Bypass the stdio lock: the interrupted thread or the logger may hold it.
// Only synchronous kernel32 calls are needed, with no console conversion.
struct SehStderr;

impl Write for SehStderr {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        use std::ffi::c_void;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetStdHandle(kind: u32) -> *mut c_void;
            fn WriteFile(
                handle: *mut c_void,
                buf: *const u8,
                size: u32,
                written: *mut u32,
                overlapped: *mut c_void,
            ) -> i32;
        }
        let mut written = 0;
        // SAFETY: the buffer and count live through the synchronous write.
        // Windows rejects absent or closed standard handles.
        let ok = unsafe {
            WriteFile(
                GetStdHandle(-12i32 as u32),
                bytes.as_ptr(),
                bytes.len().min(u32::MAX as usize) as u32,
                &mut written,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(written as usize)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// Walk twice rather than buffering a whole report on a potentially exhausted
// stack. A blocked pipe must never interrupt the file pass.
fn report_to_sinks(
    file: Option<&mut dyn Write>,
    stderr: &mut dyn Write,
    mut emit: impl FnMut(&mut dyn Write),
) {
    if let Some(file) = file {
        emit(file);
    }
    emit(stderr);
}

fn report_line(out: &mut dyn Write, line: &str) {
    let _ = out.write_all(line.as_bytes());
    let _ = out.write_all(b"\n");
}

/// At a title assertion the texture-request lists can show how wide a
/// corrupting write was. Both the slot and the block may already be stale.
fn report_tls(array: usize, index: u32, mut line: impl FnMut(&str)) -> Option<bool> {
    if array == 0 {
        return None;
    }
    let block = array
        .checked_add(index as usize * size_of::<usize>())
        .and_then(diagnostic_bytes)
        .map(usize::from_le_bytes)
        .filter(|&block| block != 0)?;
    // Derive the watch evidence from these same checked reads. An
    // unreadable word neither triggers the watch nor requires a retry.
    #[cfg(feature = "diagnostics")]
    let mut small_watched_word = false;
    #[cfg(not(feature = "diagnostics"))]
    let small_watched_word = false;
    let mut words = Text::<256>::new();
    for at in (0x180..0x1d0).step_by(8) {
        let Some(word) = block
            .checked_add(at)
            .and_then(diagnostic_bytes)
            .map(u64::from_le_bytes)
        else {
            let _ = words.write_str(" unreadable");
            continue;
        };
        #[cfg(feature = "diagnostics")]
        {
            small_watched_word |= crate::tls_watch::watched_small_value(at, word);
        }
        let _ = write!(words, " {word:#x}");
    }
    line(
        fixed!(
            384,
            "  the title's thread-local block at {block:#x}, +0x180 to +0x1c8:{words}"
        )
        .as_str(),
    );
    Some(small_watched_word)
}

/// # Safety
/// See [`report_unhandled`].
unsafe fn report(what: &str, info: *const EXCEPTION_POINTERS, to_file: bool) {
    // SAFETY: the system passes valid exception pointers.
    let (record, context) = unsafe { (&*(*info).ExceptionRecord, &*(*info).ContextRecord) };
    if record.ExceptionCode == HEAP_CORRUPTION {
        // Use the preopened handle directly before attempting any other diagnostics.
        // SAFETY: forwarded from the caller.
        unsafe { heap_report::report(info) };
        return;
    }
    // Leave later faults, including a fault in the heap report, to the next handler.
    if heap_report::started() {
        return;
    }
    if to_file {
        larp_core::logging::wait_drained_lockfree(150);
    }
    // Report each line before attempting to unwind the next frame.
    let mut file = SEH_LOG.get().filter(|_| to_file);
    if let Some(handle) = &mut file {
        write_header(handle);
    }
    let file = file.as_mut().map(|f| f as &mut dyn Write);
    report_to_sinks(file, &mut SehStderr, |out| {
        let mut line = |l: &str| report_line(out, l);
        // A stack overflow may leave too little space for the detailed report.
        if record.ExceptionCode == EXCEPTION_STACK_OVERFLOW {
            line(
                fixed!(
                    160,
                    "larp: {what} {:#010x} at {:#x} (rsp {:#x})",
                    record.ExceptionCode as u32,
                    record.ExceptionAddress as usize,
                    context.Rsp
                )
                .as_str(),
            );
            return;
        }
        report_details(what, record, context, to_file, &mut line);
    });
}

#[inline(never)]
fn report_details(
    what: &str,
    record: &windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD,
    context: &CONTEXT,
    to_file: bool,
    line: &mut impl FnMut(&str),
) {
    let code = record.ExceptionCode;
    let at = record.ExceptionAddress as usize;
    let p = record.ExceptionInformation;
    let detail: Text<2100> = if code == EXCEPTION_ACCESS_VIOLATION {
        let kind = match p[0] {
            0 => "read",
            1 => "write",
            _ => "execute",
        };
        fixed!(2100, " ({kind} {:#x}: {})", p[1], memory_at(p[1]))
    } else if code == CPP_EXCEPTION && record.NumberParameters >= 4 && p[0] == CPP_MAGIC {
        fixed!(2100, " (C++ {} thrown)", thrown(&p))
    } else if code == EXCEPTION_ILLEGAL_INSTRUCTION || code == EXCEPTION_PRIV_INSTRUCTION {
        fixed!(2100, " (code {})", instruction_bytes(at))
    } else {
        Text::new()
    };
    line(
        fixed!(
            3200,
            "larp: {what} {:#010x} at {}{detail}",
            code as u32,
            location(at)
        )
        .as_str(),
    );
    if let Ok(Some(pso)) = PSO.try_with(std::cell::Cell::get) {
        line(fixed!(256, "  {pso}").as_str());
    }
    line(
        fixed!(
            256,
            "  rax {:#x} rbx {:#x} rcx {:#x} rdx {:#x} rsi {:#x} rdi {:#x} rsp {:#x} rbp {:#x}",
            context.Rax,
            context.Rbx,
            context.Rcx,
            context.Rdx,
            context.Rsi,
            context.Rdi,
            context.Rsp,
            context.Rbp
        )
        .as_str(),
    );
    line(
        fixed!(
            256,
            "  r8 {:#x} r9 {:#x} r10 {:#x} r11 {:#x} r12 {:#x} r13 {:#x} r14 {:#x} r15 {:#x}",
            context.R8,
            context.R9,
            context.R10,
            context.R11,
            context.R12,
            context.R13,
            context.R14,
            context.R15
        )
        .as_str(),
    );
    let (mut low, mut high) = (0, 0);
    // SAFETY: writes the current thread's stack bounds.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    walk_frames(*context, low, high, |i, pc| {
        line(fixed!(850, "  #{i:<2} {}", location(pc as usize)).as_str());
    });
    if code == EXCEPTION_BREAKPOINT
        && let Some(index) = crate::tls::title_tls_index()
    {
        let array: usize;
        // SAFETY: the thread's TLS array pointer, a plain load.
        unsafe {
            std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags))
        };
        let _watch = report_tls(array, index, &mut *line);
        // The optional watch formatter allocates. It is only used in the
        // first-chance diagnostics path, never by report_unhandled.
        #[cfg(feature = "diagnostics")]
        if let Some(small) = _watch {
            if to_file {
                let c = crate::tls_watch::tls_watch_counts();
                line(fixed!(256,
                    "  TLS write watch: small value now: {small}, {} threads armed, {} not set, {} not firing, {} hits, {} small",
                    c.threads_armed, c.threads_not_set, c.threads_not_firing, c.hits, c.small_hits
                ).as_str());
            } else {
                line(&crate::tls_watch::at_assertion(small));
            }
        }
    }
    if to_file && let Ok(said) = SAID.try_lock() {
        for part in title_lines(said.iter().map(String::as_str)) {
            line(fixed!(4096, "  title said: {part}").as_str());
        }
    }
}

/// Return addresses of the faulting thread's frames, from the faulting
/// instruction up, by the unwind data of each image (the Windows loader
/// registered it for title images too). Code without unwind data (our
/// thunks, leaf functions) is taken to have its return address at `rsp`.
#[cfg(feature = "diagnostics")]
pub(crate) fn unwind(context: CONTEXT) -> Vec<u64> {
    let (mut low, mut high) = (0, 0);
    // SAFETY: writes the current thread's stack bounds.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    unwind_into(context, low, high, &mut frames);
    frames
}

/// A `CONTEXT` at the 16-byte alignment the unwind and capture functions need.
#[repr(C, align(16))]
pub(crate) struct Aligned16(pub(crate) CONTEXT);

/// Unwind any thread of the process, its stack being `low..high`;
/// pushes no more than `MAX_FRAMES`, so it does not allocate when `frames`
/// has that capacity (another thread may be suspended holding the heap).
pub(crate) fn unwind_into(context: CONTEXT, low: usize, high: usize, frames: &mut Vec<u64>) {
    let remaining = MAX_FRAMES.saturating_sub(frames.len());
    walk_frames(context, low, high, |i, pc| {
        if i < remaining {
            frames.push(pc);
        }
    });
}

fn walk_frames(context: CONTEXT, low: usize, high: usize, mut frame_at: impl FnMut(usize, u64)) {
    // `RtlVirtualUnwind` writes the context with 16-byte aligned stores, and
    // windows-sys declares `CONTEXT` without that alignment: a by-value copy on
    // the stack can land 8 bytes off and fault (seen in a debug build).
    let mut aligned = Aligned16(context);
    let context = &mut aligned.0;
    frame_at(0, context.Rip);
    for i in 1..MAX_FRAMES {
        // Stop where reading the stack would fault inside this handler.
        let rsp = context.Rsp as usize;
        let Some(rsp_end) = rsp.checked_add(8) else {
            break;
        };
        if rsp < low || rsp_end > high {
            break;
        }
        let mut image = 0;
        // SAFETY: looks up the function table entry covering `Rip`, if any.
        let entry = unsafe { RtlLookupFunctionEntry(context.Rip, &mut image, null_mut()) };
        if entry.is_null() {
            // A damaged stack pointer can be unaligned or point into an
            // uncommitted page even within the recorded stack bounds.
            let Some(bytes) = diagnostic_bytes(rsp) else {
                break;
            };
            context.Rip = u64::from_le_bytes(bytes);
            context.Rsp = rsp_end as u64;
        } else {
            let (mut data, mut frame) = (null_mut(), 0);
            // SAFETY: `entry` belongs to `image`; the context is our copy.
            unsafe {
                RtlVirtualUnwind(
                    UNW_FLAG_NHANDLER,
                    image,
                    context.Rip,
                    entry,
                    context,
                    &mut data,
                    &mut frame,
                    null_mut(),
                )
            };
        }
        if context.Rip == 0 {
            break;
        }
        frame_at(i, context.Rip);
    }
}

/// `module+rva`, or the bare address.
pub fn locate(address: usize) -> String {
    location(address).to_string()
}

fn location(address: usize) -> Text<820> {
    module_of(address).unwrap_or_else(|| fixed!(820, "{address:#x}"))
}

fn module_of(address: usize) -> Option<Text<820>> {
    let mut module: HMODULE = std::ptr::null_mut();
    // SAFETY: looks up the module containing `address`; no reference taken.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as *const u16,
            &mut module,
        )
    };
    if found == 0 {
        return None;
    }
    let mut path = [0u16; 260];
    // SAFETY: `module` is a loaded module; the buffer length is passed.
    let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) };
    let name = path[..len as usize].rsplit(|&c| c == b'\\' as u16).next()?;
    let mut text = Text::new();
    for ch in char::decode_utf16(name.iter().copied()) {
        let _ = text.write_char(ch.unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    let _ = write!(text, "+{:#x}", address.wrapping_sub(module as usize));
    Some(text)
}

/// What is at `address`, for an access violation there: nothing, memory
/// reserved but never committed, a guard page, or the protection the access
/// broke (with the module, for an image's pages). Each points at a different
/// cause: a wild pointer, an allocation whose commit failed, a stack
/// overrun, a write to code or constants.
fn memory_at(address: usize) -> Text<900> {
    use windows_sys::Win32::System::Memory::{
        MEM_FREE, MEM_IMAGE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE,
        PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
    };
    // SAFETY: a zeroed MEMORY_BASIC_INFORMATION is valid.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: reads the address space's bookkeeping, not `address` itself.
    let n = unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) };
    if n == 0 {
        // Above the process's address space: Windows reports a
        // non-canonical address as all ones.
        return "outside the address space".into();
    }
    let protect: Text<64> = match info.State {
        MEM_FREE => return "nothing mapped there".into(),
        MEM_RESERVE => return "reserved, never committed".into(),
        _ if info.Protect & PAGE_GUARD != 0 => return "a guard page".into(),
        _ => match info.Protect & 0xff {
            PAGE_NOACCESS => "no access".into(),
            PAGE_READONLY => "read-only".into(),
            PAGE_READWRITE => "read-write".into(),
            PAGE_WRITECOPY => "copy-on-write".into(),
            PAGE_EXECUTE => "execute-only".into(),
            PAGE_EXECUTE_READ => "read-execute".into(),
            PAGE_EXECUTE_READWRITE => "read-write-execute".into(),
            PAGE_EXECUTE_WRITECOPY => "copy-on-write, executable".into(),
            _ => fixed!(64, "protection {:#x}", info.Protect),
        },
    };
    match module_of(address) {
        Some(module) if info.Type == MEM_IMAGE => fixed!(900, "{protect}, in {module}"),
        _ => protect.as_str().into(),
    }
}

/// The report for [`HEAP_CORRUPTION`]. The heap is damaged and its lock may
/// be held, by this thread or by one waiting on it, so nothing here
/// allocates, formats through `String` or `Vec`, logs through `tracing`, or
/// takes the loader lock: lines are formatted into a buffer on the stack,
/// modules are found through `VirtualQuery` and checked reads of the loader's
/// module list, and each line goes out through `WriteFile`, to stderr and to
/// the crash log opened ahead by [`log_crashes_to`].
mod heap_report {
    use std::fmt::Write as _;
    use std::os::windows::io::AsRawHandle;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_POINTERS, EXCEPTION_RECORD};
    use windows_sys::Win32::System::Memory::{MEM_IMAGE, MEMORY_BASIC_INFORMATION, VirtualQuery};
    use windows_sys::Win32::System::Threading::{GetCurrentThreadId, GetCurrentThreadStackLimits};

    use super::{MAX_FRAMES, SEH_LOG, diagnostic_bytes, diagnostic_read, walk_frames};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> HANDLE;
        fn WriteFile(
            file: HANDLE,
            bytes: *const u8,
            len: u32,
            written: *mut u32,
            overlapped: *mut std::ffi::c_void,
        ) -> i32;
    }
    const STD_ERROR_HANDLE: u32 = -12_i32 as u32;

    /// Raw stack words printed from `rsp`, four to a line.
    const STACK_WORDS: usize = 32;

    /// Set by the first report: heap corruption is reported once (a second
    /// one is raised from the same damage, or from inside this report).
    static REPORTED: AtomicBool = AtomicBool::new(false);

    /// The thread making the report, 0 before one starts (no thread has id 0).
    static REPORTER: AtomicU32 = AtomicU32::new(0);

    /// Whether a heap-corruption report has started, on any thread: the
    /// heap is damaged from then on, so nothing else should be reported
    /// through it.
    pub(super) fn started() -> bool {
        REPORTED.load(Ordering::Acquire)
    }

    /// Whether this thread is making the heap-corruption report (an
    /// exception now was raised inside it).
    pub(super) fn reporting_on_this_thread() -> bool {
        let reporter = REPORTER.load(Ordering::Acquire);
        // SAFETY: no arguments.
        reporter != 0 && reporter == unsafe { GetCurrentThreadId() }
    }

    /// One report line, cut short rather than grown.
    pub(super) struct Line {
        bytes: [u8; 256],
        len: usize,
    }

    impl Line {
        pub(super) const fn new() -> Self {
            Self { bytes: [0; 256], len: 0 }
        }

        /// The line and its newline.
        pub(super) fn finish(&mut self) -> &[u8] {
            self.bytes[self.len] = b'\n';
            &self.bytes[..=self.len]
        }
    }

    impl std::fmt::Write for Line {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            // (the last byte is kept for the newline)
            let n = s.len().min(self.bytes.len() - 1 - self.len);
            self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
            self.len += n;
            Ok(())
        }
    }

    fn write_all(handle: HANDLE, mut bytes: &[u8]) {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return;
        }
        while !bytes.is_empty() {
            let mut written = 0;
            // SAFETY: a valid buffer of the length passed; a synchronous handle.
            let ok = unsafe {
                WriteFile(
                    handle,
                    bytes.as_ptr(),
                    bytes.len().min(u32::MAX as usize) as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || written == 0 {
                return;
            }
            bytes = &bytes[(written as usize).min(bytes.len())..];
        }
    }

    /// The base of the image `address` is in, from the address space's own
    /// bookkeeping.
    fn image_base(address: usize) -> Option<usize> {
        // SAFETY: a zeroed MEMORY_BASIC_INFORMATION is valid.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: reads the address space's bookkeeping, not `address` itself.
        let n = unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) };
        (n != 0 && info.Type == MEM_IMAGE && !info.AllocationBase.is_null())
            .then_some(info.AllocationBase as usize)
    }

    /// The loader's name for the image at `base`, from its module list, read
    /// without its lock: each read is checked, so a list another thread is
    /// changing gives no name at worst. Returns the UTF-16 units in `name`.
    fn image_name(base: usize, name: &mut [u16; 128]) -> Option<usize> {
        let word = |at: usize| diagnostic_bytes::<8>(at).map(usize::from_le_bytes);
        let peb: usize;
        // SAFETY: the thread's PEB pointer, a plain load.
        unsafe {
            std::arch::asm!("mov {}, gs:[0x60]", out(reg) peb, options(nostack, readonly, preserves_flags));
        }
        // PEB.Ldr, then PEB_LDR_DATA.InLoadOrderModuleList, whose links are
        // the first field of each LDR_DATA_TABLE_ENTRY.
        let head = word(peb.wrapping_add(0x18))?.wrapping_add(0x10);
        let mut entry = word(head)?;
        for _ in 0..4096 {
            if entry == head {
                return None;
            }
            // DllBase, then BaseDllName (a UNICODE_STRING: length in bytes,
            // then its buffer at +8).
            if word(entry.wrapping_add(0x30))? == base {
                let bytes = u16::from_le_bytes(diagnostic_bytes(entry.wrapping_add(0x58))?);
                let units = (usize::from(bytes) / 2).min(name.len());
                let buffer = word(entry.wrapping_add(0x60))?;
                // SAFETY: `units` u16 of `name`, viewed as bytes.
                let out = unsafe { std::slice::from_raw_parts_mut(name.as_mut_ptr().cast::<u8>(), units * 2) };
                return diagnostic_read(buffer, out).then_some(units);
            }
            entry = word(entry)?;
        }
        None
    }

    /// `module+rva` as [`super::locate`] writes it, or the bare address.
    pub(super) fn locate(out: &mut Line, address: usize) {
        let mut name = [0u16; 128];
        if let Some(base) = image_base(address)
            && let Some(units) = image_name(base, &mut name)
            && units > 0
        {
            for c in char::decode_utf16(name[..units].iter().copied()) {
                let _ = out.write_char(c.unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            let _ = write!(out, "+{:#x}", address.wrapping_sub(base));
        } else {
            let _ = write!(out, "{address:#x}");
        }
    }

    /// The stack word `index` words above `rsp`, if it lies inside the
    /// thread's stack `low..high` and reads; else why not. The address is
    /// computed with checked arithmetic, so a damaged `rsp` cannot wrap
    /// around into some other mapping.
    pub(super) fn stack_word(rsp: usize, index: usize, low: usize, high: usize) -> Result<u64, &'static str> {
        let Some(at) = index
            .checked_mul(8)
            .and_then(|offset| rsp.checked_add(offset))
            .filter(|&at| at >= low && at.checked_add(8).is_some_and(|end| end <= high))
        else {
            return Err("off-stack");
        };
        diagnostic_bytes::<8>(at).map(u64::from_le_bytes).ok_or("unreadable")
    }

    /// What can be said from the exception record and context alone, with
    /// checked reads of the stack: everything but the frames, whose unwind
    /// may fault on a damaged stack.
    fn write_core(handle: HANDLE, record: &EXCEPTION_RECORD, context: &CONTEXT, low: usize, high: usize) {
        let emit = |line: &mut Line| write_all(handle, line.finish());

        let mut line = Line::new();
        let _ = write!(line, "larp: unhandled exception {:#010x} at ", record.ExceptionCode as u32);
        locate(&mut line, record.ExceptionAddress as usize);
        let _ = write!(line, " (heap corruption: reported before the process ends, without using the heap)");
        emit(&mut line);

        let count = (record.NumberParameters as usize).min(record.ExceptionInformation.len());
        if count > 0 {
            let mut line = Line::new();
            let _ = write!(line, "  parameters:");
            for p in &record.ExceptionInformation[..count] {
                let _ = write!(line, " {p:#x}");
            }
            emit(&mut line);
        }

        let mut line = Line::new();
        let _ = write!(
            line,
            "  rax {:#x} rbx {:#x} rcx {:#x} rdx {:#x} rsi {:#x} rdi {:#x} rsp {:#x} rbp {:#x}",
            context.Rax, context.Rbx, context.Rcx, context.Rdx, context.Rsi, context.Rdi, context.Rsp, context.Rbp
        );
        emit(&mut line);
        let mut line = Line::new();
        let _ = write!(
            line,
            "  r8 {:#x} r9 {:#x} r10 {:#x} r11 {:#x} r12 {:#x} r13 {:#x} r14 {:#x} r15 {:#x}",
            context.R8, context.R9, context.R10, context.R11, context.R12, context.R13, context.R14, context.R15
        );
        emit(&mut line);

        let rsp = context.Rsp as usize;
        for row in (0..STACK_WORDS).step_by(4) {
            let mut line = Line::new();
            let _ = write!(line, "  stack rsp+{:#04x}:", row * 8);
            for i in row..row + 4 {
                match stack_word(rsp, i, low, high) {
                    Ok(word) => {
                        let _ = write!(line, " {word:#018x}");
                    }
                    Err(why) => {
                        let _ = write!(line, " {why}");
                    }
                }
            }
            emit(&mut line);
        }
    }

    fn write_frames(handle: HANDLE, frames: &[u64]) {
        for (index, &pc) in frames.iter().enumerate() {
            let mut line = Line::new();
            let _ = write!(line, "  #{index:<2} ");
            locate(&mut line, pc as usize);
            write_all(handle, line.finish());
        }
    }

    /// # Safety
    /// `info` comes from the system, for the heap-corruption exception being
    /// dispatched.
    pub(super) unsafe fn report(info: *const EXCEPTION_POINTERS) {
        if REPORTED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        // From here an exception on this thread goes past the handlers of
        // this module untouched (see `handler` and `report`).
        // SAFETY: no arguments.
        REPORTER.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        // SAFETY: the system passes valid exception pointers.
        let (record, context) = unsafe { (&*(*info).ExceptionRecord, &*(*info).ContextRecord) };
        // SAFETY: no arguments beyond the constant.
        let stderr = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
        let log = SEH_LOG.get().map_or(std::ptr::null_mut(), |file| file.as_raw_handle());
        let has_log = !log.is_null() && log != INVALID_HANDLE_VALUE;
        let (mut low, mut high) = (0, 0);
        // SAFETY: writes the current thread's stack bounds (this handler
        // runs on the faulting thread).
        unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };

        // The crash log comes first and whole: a launcher that stopped
        // draining stderr leaves a write to it blocked, which must not keep
        // the report off disk. And what needs no unwind is written before
        // the unwind, which may fault on a damaged frame: that fault is
        // passed on untouched and ends the process, with this much said.
        let mut line = Line::new();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        // The record header the other crash-log entries start with.
        let _ = write!(line, "unix time {now}, process {}", std::process::id());
        write_all(log, line.finish());
        write_core(log, record, context, low, high);
        if !has_log {
            // stderr is the only place it goes: said before the unwind too.
            write_core(stderr, record, context, low, high);
        }

        let mut frames = [0u64; MAX_FRAMES];
        let mut count = 0;
        walk_frames(*context, low, high, |i, pc| {
            frames[i] = pc;
            count = i + 1;
        });
        write_frames(log, &frames[..count]);

        if has_log {
            write_core(stderr, record, context, low, high);
        }
        write_frames(stderr, &frames[..count]);
    }
}

#[cfg(test)]
mod clwb_loop_tests {
    use super::*;
    use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};

    #[repr(align(32))]
    struct AlignedCode([u8; 32]);

    #[repr(align(16))]
    struct AlignedContext(CONTEXT);

    #[test]
    fn clzero_is_left_to_the_checked_emulator() {
        #[repr(align(64))]
        struct Line([u8; 64]);

        let mut code = Line([0xcc; 64]);
        code.0[..3].copy_from_slice(&[0x0f, 0x01, 0xfc]);
        let rip = code.0.as_ptr() as u64;
        let mut target = Line([0xa5; 64]);
        // SAFETY: zero is valid for both plain data structures.
        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = EXCEPTION_ILLEGAL_INSTRUCTION;
        let mut ctx = AlignedContext(unsafe { std::mem::zeroed() });
        ctx.0.Rip = rip;
        ctx.0.Rax = 0;
        // SAFETY: a full readable decode window and a null target to refuse.
        assert_eq!(unsafe { crate::console_insn::emulate(&mut ctx.0) }, 0);
        assert_eq!(ctx.0.Rip, rip);

        // Use a writable sentinel so a regression fails an assertion safely.
        ctx.0.Rax = target.0.as_mut_ptr() as u64;
        let mut ptrs = EXCEPTION_POINTERS {
            ExceptionRecord: &mut record,
            ContextRecord: &mut ctx.0,
        };
        // SAFETY: both exception pointers and the instruction window are valid.
        assert!(!unsafe { emulate_amd_only(&mut ptrs) });
        assert_eq!(ctx.0.Rip, rip);
        assert_eq!(target.0, [0xa5; 64]);
        // SAFETY: the target is a full writable, aligned cache line.
        assert_eq!(unsafe { crate::console_insn::emulate(&mut ctx.0) }, -1);
        assert_eq!(ctx.0.Rip, rip + 3);
        assert_eq!(target.0, [0; 64]);
    }

    /// `base` and `limit` through one exception at the loop: the bytes
    /// stepped over and `base` after.
    fn run_loop(base: u64, limit: u64) -> (u64, u64) {
        // clwb [rax]; add rax, 0x40; cmp rax, rdx; jbe -13
        let mut code = AlignedCode([0xcc; 32]);
        let loop_bytes = [
            0x66, 0x0f, 0xae, 0x30, 0x48, 0x83, 0xc0, 0x40, 0x48, 0x39, 0xd0, 0x76, 0xf3,
        ];
        code.0[..loop_bytes.len()].copy_from_slice(&loop_bytes);

        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = EXCEPTION_ILLEGAL_INSTRUCTION;

        let mut ctx = AlignedContext(unsafe { std::mem::zeroed() });
        ctx.0.Rip = code.0.as_ptr() as u64;
        ctx.0.Rax = base;
        ctx.0.Rdx = limit;

        let mut ptrs = EXCEPTION_POINTERS {
            ExceptionRecord: &mut record,
            ContextRecord: &mut ctx.0,
        };

        assert!(unsafe { emulate_amd_only(&mut ptrs) });
        (ctx.0.Rip - code.0.as_ptr() as u64, ctx.0.Rax)
    }

    /// A loop whose last `add` would carry past `u64::MAX` is not done in
    /// one (the processor would go round again from a small `base`): its
    /// `clwb` alone is stepped over and the processor runs the rest.
    #[test]
    fn clwb_loop_does_not_overflow_near_u64_max() {
        assert_eq!(run_loop(0x1000, 0x1080), (13, 0x10c0));
        assert_eq!(run_loop(0x10c0, 0x1080), (13, 0x1100));
        assert_eq!(run_loop(0, u64::MAX - 63), (4, 0));
        assert_eq!(run_loop(0, u64::MAX - 10), (4, 0));
        assert_eq!(run_loop(u64::MAX - 16, 0x100), (4, u64::MAX - 16));
    }

    /// One exception at the last `code.len()` bytes of a page whose next
    /// page is reserved and not committed: whether it was emulated, and the
    /// bytes stepped over. A read past the page would fault here.
    fn at_page_end(code: &[u8]) -> (bool, u64) {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };
        // SAFETY: two pages reserved, the first committed; released below.
        let pages = unsafe { VirtualAlloc(std::ptr::null(), 0x2000, MEM_RESERVE, PAGE_NOACCESS) } as *mut u8;
        assert!(!pages.is_null());
        // SAFETY: the first page of the reservation.
        assert!(!unsafe { VirtualAlloc(pages.cast(), 0x1000, MEM_COMMIT, PAGE_READWRITE) }.is_null());
        // SAFETY: inside the committed page.
        let start = unsafe { pages.add(0x1000 - code.len()) };
        // SAFETY: as above, `code.len()` bytes to the page's end.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), start, code.len()) };

        // SAFETY: plain data, for which all zeros is a value.
        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = EXCEPTION_ILLEGAL_INSTRUCTION;
        // SAFETY: as above.
        let mut ctx = AlignedContext(unsafe { std::mem::zeroed() });
        ctx.0.Rip = start as u64;
        ctx.0.Rax = 0x1000;
        let mut ptrs = EXCEPTION_POINTERS {
            ExceptionRecord: &mut record,
            ContextRecord: &mut ctx.0,
        };
        // SAFETY: valid exception pointers, and `Rip` at readable bytes
        // that run to the end of their page, which is what the handler is
        // given by the system.
        let done = unsafe { emulate_amd_only(&mut ptrs) };
        let stepped = ctx.0.Rip - start as u64;
        // SAFETY: the reservation made above.
        unsafe { VirtualFree(pages.cast(), 0, MEM_RELEASE) };
        (done, stepped)
    }

    /// A whole `clwb` in the last four bytes of a page is emulated: the
    /// bytes left in the page are what is read, not a fixed count.
    #[test]
    fn a_clwb_at_the_end_of_a_page_is_emulated() {
        assert_eq!(at_page_end(&[0x66, 0x0f, 0xae, 0x30]), (true, 4)); // clwb [rax]
        assert_eq!(at_page_end(&[0x66, 0x41, 0x0f, 0xae, 0x31]), (true, 5)); // clwb [r9]
    }

    /// An instruction the CPU refused in the last bytes of a page, with
    /// the next page not there, is read no further than the page: no fault
    /// of the handler's own, and nothing emulated.
    #[test]
    fn a_short_refused_instruction_at_the_end_of_a_page_is_not_read_past() {
        for code in [&[0x06][..], &[0x66], &[0x0f], &[0xf2], &[0x0f, 0x01], &[0x66, 0x0f], &[0x66, 0x41, 0x0f, 0x78]] {
            assert_eq!(at_page_end(code), (false, 0), "{code:02x?}");
        }
    }

    #[test]
    fn sse4a_needs_all_immediate_bytes_before_advancing() {
        let insertq = [0xf2, 0x45, 0x0f, 0x78, 0xc1, 8, 16];
        for n in 1..insertq.len() {
            assert_eq!(at_page_end(&insertq[..n]), (false, 0));
        }
        assert_eq!(at_page_end(&insertq), (true, 7));
        assert_eq!(at_page_end(&[0x66, 0x0f, 0x79, 0xc1]), (true, 4));
    }

    #[test]
    fn clwb_loop_ends_are_checked() {
        assert_eq!(clwb_loop_end(0x1000, 0x1080), Some(0x10c0));
        assert_eq!(clwb_loop_end(0x10c0, 0x1080), Some(0x1100));
        assert_eq!(clwb_loop_end(0, u64::MAX - 10), None);
        assert_eq!(clwb_loop_end(u64::MAX - 16, 0x100), None);
        assert_eq!(clwb_loop_end(u64::MAX - 63, u64::MAX), None);
        assert_eq!(clwb_loop_end(u64::MAX - 127, u64::MAX - 64), Some(u64::MAX - 63));
    }

    #[test]
    fn clwb_lengths_stay_inside_the_bytes_read() {
        assert_eq!(clwb_len(&[0x66, 0x41, 0x0f, 0xae, 0x31]), Some(5)); // clwb [r9]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x30]), Some(4)); // clwb [rax]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x70, 0x40]), Some(5)); // clwb [rax+0x40]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0xb0, 0, 1, 0, 0]), Some(8)); // [rax+disp32]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x34, 0x24]), Some(5)); // clwb [rsp]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x35, 0, 0, 0, 0]), Some(8)); // [rip+disp32]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x38]), None); // clflushopt, /7
        assert_eq!(clwb_len(&[0x0f, 0xae, 0x30]), None); // xsaveopt, no 66
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0xf0]), None); // register form
        // Cut off by the end of the page: no length past the bytes read.
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0xb0, 0, 1]), None);
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x34]), None);
        assert_eq!(clwb_len(&[0x66, 0x41, 0x0f]), None);
        assert_eq!(clwb_len(&[]), None);
    }
}

#[cfg(test)]
mod report_tests {
    use super::*;

    // Track only the reporting thread. Other tests and the harness may
    // allocate concurrently. The counter itself uses constant native TLS.
    struct CountAllocations;
    thread_local! {
        static ALLOCS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }

    #[global_allocator]
    static ALLOCATOR: CountAllocations = CountAllocations;

    // SAFETY: forward all layouts and pointers unchanged to the system allocator.
    unsafe impl std::alloc::GlobalAlloc for CountAllocations {
        unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
            let _ = ALLOCS.try_with(|n| n.set(n.get().map(|v| v.saturating_add(1))));
            unsafe { std::alloc::System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
            unsafe { std::alloc::System.dealloc(ptr, layout) }
        }
    }

    fn sample_pso() -> PsoContext {
        PsoContext {
            phase: PsoPhase::Validation, id: 3, kind: PsoKind::Compute,
            stage: PsoStage::Cs, input: Some(4), run: 5, worker: 6, sequence: 7,
        }
    }

    #[test]
    fn pso_scope_is_thread_local_and_restored_on_unwind() {
        let outer = sample_pso();
        with_pso_context(outer, || {
            std::thread::spawn(|| assert_eq!(PSO.get(), None)).join().unwrap();
            let inner = PsoContext { id: 8, ..outer };
            let result = std::panic::catch_unwind(|| with_pso_context(inner, || {
                assert_eq!(PSO.get(), Some(inner));
                panic!("test");
            }));
            assert!(result.is_err());
            assert_eq!(PSO.get(), Some(outer));
        });
        assert_eq!(PSO.get(), None);
    }

    #[test]
    fn unhandled_report_uses_no_heap_and_preserves_crash_evidence() {
        // The hook, crash handle and title output are process-wide.
        const CHILD: &str = "LARP_TEST_SEH_LOG";
        let Some(path) = std::env::var_os(CHILD) else {
            let path = std::env::temp_dir().join(format!("larp-seh-{}.log", std::process::id()));
            let _ = std::fs::File::create_new(&path).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "crash::report_tests::unhandled_report_uses_no_heap_and_preserves_crash_evidence"])
                .env(CHILD, &path)
                .env("LARP_SYNC_LOG", "0")
                .env("LARP_LOG", "info")
                .env_remove("LARP_LOG_FILE")
                .output().unwrap();
            let log = std::fs::read_to_string(&path).unwrap();
            std::fs::remove_file(path).unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(log.contains("larp: unhandled exception 0xc0000005 at "));
            let evidence = format!("  {}", sample_pso());
            // The emergency stack and heap branches stay minimal.
            assert_eq!(log.matches(&evidence).count(), 3);
            assert!(log.find("larp: unhandled exception").unwrap() < log.find(&evidence).unwrap());
            assert!(log.find(&evidence).unwrap() < log.find("  rax ").unwrap());
            assert!(log.contains("  #0  "));
            assert!(log.contains("  title said: first\n  title said: second\n"));
            assert!(log.contains("(C++ .J = 0x8007000e thrown)"));
            return;
        };
        larp_core::logging::init();
        log_crashes_to(path.into());
        note_title_output("first\nsecond");
        let image = throw_image(&[(".J", 0)]);
        let value = 0x8007_000e_u32;
        // SAFETY: zero is valid for these structures. The zero stack pointer
        // stops the walk at the synthetic faulting frame.
        let mut record: windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD =
            unsafe { std::mem::zeroed() };
        let mut context: CONTEXT = unsafe { std::mem::zeroed() };
        record.ExceptionAddress = report_unhandled as *const () as *mut _;
        context.Rip = record.ExceptionAddress as u64;
        record.NumberParameters = 4;
        record.ExceptionInformation = parameters(&image, &raw const value as usize);
        for code in [
            EXCEPTION_ACCESS_VIOLATION,
            CPP_EXCEPTION,
            EXCEPTION_ILLEGAL_INSTRUCTION,
            EXCEPTION_STACK_OVERFLOW,
            0xc0000374u32 as i32,
        ] {
            record.ExceptionCode = code;
            let info = EXCEPTION_POINTERS {
                ExceptionRecord: &mut record,
                ContextRecord: &mut context,
            };
            tracing::info!("before simulated native crash");
            ALLOCS.set(Some(0));
            with_pso_context(sample_pso(), || {
                // SAFETY: all pointers refer to live records and context above.
                unsafe { report_unhandled(&info) };
            });
            assert_eq!(ALLOCS.replace(None), Some(0), "exception {code:#x}");
        }
    }

    #[test]
    fn assertion_tls_checks_the_slot_and_formats_each_word() {
        let mut block = [0u64; 0x1d0 / 8];
        block[0x180 / 8] = 0xab;
        block[0x1c8 / 8] = 0xcd;
        let address = block.as_ptr() as usize;
        let slots = [0, address, usize::MAX];
        let array = slots.as_ptr() as usize;
        let mut lines = Vec::new();
        for (base, index) in [(0, 1), (1, 0), (usize::MAX, 1), (array, 0)] {
            report_tls(base, index, |line| lines.push(line.to_owned()));
        }
        assert!(lines.is_empty());
        report_tls(array, 1, |line| lines.push(line.to_owned()));
        assert_eq!(
            lines[0],
            format!(
                "  the title's thread-local block at {address:#x}, +0x180 to +0x1c8: \
                 0xab 0x0 0x0 0x0 0x0 0x0 0x0 0x0 0x0 0xcd"
            )
        );
        lines.clear();
        report_tls(array, 2, |line| lines.push(line.to_owned()));
        assert!(lines[0].ends_with(&" unreadable".repeat(10)));
    }

    fn leaf_frames(rsp: usize, low: usize, high: usize) -> Vec<u64> {
        // SAFETY: zero is a valid CONTEXT. Low PCs have no unwind entry.
        let mut context: CONTEXT = unsafe { std::mem::zeroed() };
        context.Rip = 0x1000;
        context.Rsp = rsp as u64;
        let mut frames = Vec::with_capacity(MAX_FRAMES);
        unwind_into(context, low, high, &mut frames);
        frames
    }

    #[test]
    fn leaf_unwind_keeps_the_fault_and_only_complete_return_addresses() {
        let stack = [0x2000u64, 0x3000];
        let base = stack.as_ptr() as usize;
        assert_eq!(leaf_frames(base, base, base + 16), [0x1000, 0x2000, 0x3000]);
        assert_eq!(leaf_frames(base, base, base + 15), [0x1000, 0x2000]);
        assert_eq!(leaf_frames(base, base + 1, base + 16), [0x1000]);
        assert_eq!(leaf_frames(usize::MAX - 3, 0, usize::MAX), [0x1000]);
        assert_eq!(leaf_frames(base + 1, base, base + 9), [0x1000, 0x20]);
    }

    #[test]
    fn title_output_quotes_every_line_of_each_message() {
        let messages = [
            "loading\r\nlarp: unimplemented import quoted.dll!f called\n\nnext",
            "unix time 19, process 42\rfinished\r\n",
        ];
        assert_eq!(
            format_title_output(messages.into_iter()),
            concat!(
                "  title said: loading\n",
                "  title said: larp: unimplemented import quoted.dll!f called\n",
                "  title said: \n",
                "  title said: next\n",
                "  title said: unix time 19, process 42\n",
                "  title said: finished\n",
            )
        );
    }

    #[test]
    fn file_pass_finishes_before_the_first_stderr_write() {
        struct Sink<'a>(&'a std::cell::Cell<usize>, bool);
        impl Write for Sink<'_> {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if self.1 {
                    assert_eq!(self.0.get(), 2, "incomplete report when stderr started");
                } else if bytes == b"\n" {
                    self.0.set(self.0.get() + 1);
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let lines = std::cell::Cell::new(0);
        let mut file = Sink(&lines, false);
        let mut stderr = Sink(&lines, true);
        report_to_sinks(Some(&mut file), &mut stderr, |out| {
            report_line(out, "larp: unhandled exception");
            report_line(out, "  #0  module+0x10");
        });
        assert_eq!(lines.get(), 2);
    }

    #[test]
    fn closed_stderr_pipe_preserves_report_lines() {
        let (reader, mut broken) = std::io::pipe().unwrap();
        drop(reader);
        assert!(broken.write_all(b"probe").is_err());

        let mut text = Vec::new();
        report_to_sinks(Some(&mut text), &mut broken, |out| {
            report_line(out, "larp: unhandled exception");
            report_line(out, "  #0  module+0x10");
        });
        assert_eq!(text, b"larp: unhandled exception\n  #0  module+0x10\n");
    }

    /// A module image as an MSVC throw describes it: `ThrowInfo` at +0x100,
    /// its catchable type array at +0x200, the types from +0x300 and their
    /// descriptors from +0x400 (64 bytes each). Each type: its decorated
    /// name and the displacement of that base in the thrown object.
    fn throw_image(types: &[(&str, i32)]) -> Vec<u8> {
        let mut image = vec![0u8; 0x1000];
        let mut put = |at: usize, v: u32| image[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(0x100 + 12, 0x200);
        put(0x200, types.len() as u32);
        for (i, &(_, mdisp)) in types.iter().enumerate() {
            let (kind, descriptor) = (0x300 + 0x20 * i, 0x400 + 0x40 * i);
            put(0x200 + 4 + 4 * i, kind as u32);
            put(kind + 4, descriptor as u32);
            put(kind + 8, mdisp as u32);
            put(kind + 12, u32::MAX); // pdisp -1: no virtual base
        }
        for (i, &(name, _)) in types.iter().enumerate() {
            let at = 0x400 + 0x40 * i + 16;
            image[at..at + name.len()].copy_from_slice(name.as_bytes());
        }
        image
    }

    fn parameters(image: &[u8], object: usize) -> [usize; 15] {
        let mut p = [0usize; 15];
        p[0] = CPP_MAGIC;
        p[1] = object;
        p[2] = image.as_ptr() as usize + 0x100;
        p[3] = image.as_ptr() as usize;
        p
    }

    #[test]
    fn thrown_integer_is_named_with_its_value() {
        let image = throw_image(&[(".J", 0)]);
        let value = 0x8007_000e_u32;
        let p = parameters(&image, &raw const value as usize);
        assert_eq!(thrown(&p).as_str(), ".J = 0x8007000e");
    }

    #[test]
    fn thrown_standard_exception_is_named_with_its_message() {
        let image = throw_image(&[(".?AVruntime_error@std@@", 0), (".?AVexception@std@@", 0)]);
        let object: [usize; 3] = [0, c"invalid value".as_ptr() as usize, 0];
        let p = parameters(&image, object.as_ptr() as usize);
        assert_eq!(thrown(&p).as_str(), ".?AVruntime_error@std@@: invalid value");
    }

    /// A class whose `std::exception` base is not its first (Boost's
    /// `wrapexcept<E>` has `clone_base` ahead of `E`): the message pointer
    /// follows the table pointer of that base, not of the object.
    #[test]
    fn thrown_standard_exception_is_read_at_its_base() {
        let image = throw_image(&[(".?AVwrapped@@", 0), (".?AVexception@std@@", 8)]);
        let object: [usize; 4] = [0, 0, c"late base".as_ptr() as usize, 0];
        let p = parameters(&image, object.as_ptr() as usize);
        assert_eq!(thrown(&p).as_str(), ".?AVwrapped@@: late base");
    }

    #[test]
    fn negative_or_wrapping_base_displacements_are_checked() {
        let image = throw_image(&[(".?AVwrapped@@", 0), (".?AVexception@std@@", -8)]);
        let object: [usize; 3] = [0, c"earlier base".as_ptr() as usize, 0];
        let p = parameters(&image, object.as_ptr() as usize + 8);
        assert_eq!(thrown(&p).as_str(), ".?AVwrapped@@: earlier base");
        assert_eq!(thrown(&parameters(&image, 1)).as_str(), ".?AVwrapped@@");
    }

    /// A virtual `std::exception` base is found through the object's own
    /// tables, which the report does not walk.
    #[test]
    fn thrown_virtual_standard_exception_has_no_message() {
        let mut image = throw_image(&[(".?AVvirtual@@", 0), (".?AVexception@std@@", 0)]);
        image[0x320 + 12..0x320 + 16].copy_from_slice(&8u32.to_le_bytes()); // pdisp
        let object: [usize; 3] = [0, c"must not appear".as_ptr() as usize, 0];
        let p = parameters(&image, object.as_ptr() as usize);
        assert_eq!(thrown(&p).as_str(), ".?AVvirtual@@");
    }

    #[test]
    fn rethrows_and_invalid_throw_info_are_safe_to_report() {
        assert_eq!(thrown(&[CPP_MAGIC, 0, 0, 0]).as_str(), "rethrow");
        assert_eq!(thrown(&[CPP_MAGIC, 0, 1, 0]).as_str(), "unknown type");
        assert_eq!(thrown(&[CPP_MAGIC, 0, 1, 1]).as_str(), "unknown type");
        assert_eq!(thrown(&[CPP_MAGIC, 0, usize::MAX, 1]).as_str(), "unknown type");
        assert_eq!(thrown(&[]).as_str(), "unknown type");

        let mut image = throw_image(&[(".H", 0)]);
        let mut p = parameters(&image, 1);
        assert_eq!(thrown(&p).as_str(), ".H");
        p[3] = usize::MAX;
        assert_eq!(thrown(&p).as_str(), "unknown type");
        image[0x200..0x204].fill(0);
        assert_eq!(thrown(&parameters(&image, 0)).as_str(), "unknown type");
    }

    #[test]
    fn damaged_or_absent_objects_keep_the_exception_type() {
        let image = throw_image(&[(".?AVexception@std@@", 0)]);
        let object: [usize; 3] = [0, 1, 0];
        for address in [0, 1, usize::MAX, object.as_ptr() as usize] {
            assert_eq!(thrown(&parameters(&image, address)).as_str(), ".?AVexception@std@@");
        }
        let message = [b'x'; 1025];
        assert!(diagnostic_string(message.as_ptr() as usize).is_none());
    }

    #[test]
    fn diagnostic_reads_respect_the_last_accessible_byte() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE,
            VirtualAlloc, VirtualFree,
        };

        // SAFETY: reserve two pages, commit just the first, and initialize its last bytes.
        let pages = unsafe { VirtualAlloc(null_mut(), 8192, MEM_RESERVE, PAGE_NOACCESS) };
        assert!(!pages.is_null());
        // SAFETY: the first page is within the reservation.
        assert!(!unsafe { VirtualAlloc(pages, 4096, MEM_COMMIT, PAGE_READWRITE) }.is_null());
        let end = pages as usize + 4096;
        // SAFETY: the last four bytes of the committed page.
        unsafe { (pages.cast::<u8>().add(4092).cast::<[u8; 4]>()).write([b'x', 0, 0x0f, 0x01]) };
        assert_eq!(instruction_bytes(end - 2).as_str(), "0f 01");
        assert_eq!(instruction_bytes(end).as_str(), "unreadable");
        assert_eq!(diagnostic_string(end - 4).as_ref().map(Text::as_str), Some("x"));
        assert!(diagnostic_string(end - 2).is_none());
        assert!(diagnostic_bytes::<4>(end - 2).is_none());

        // The final word is readable but the next page is only reserved.
        // SAFETY: the last aligned word of the committed page.
        unsafe { pages.cast::<u64>().add(4096 / 8 - 1).write(0x2000) };
        assert_eq!(leaf_frames(end - 8, end - 8, end + 4096), [0x1000, 0x2000]);
        let slot = end - 0x188;
        let mut lines = Vec::new();
        report_tls(&raw const slot as usize, 0, |line| lines.push(line.to_owned()));
        assert!(lines[0].ends_with(&format!(" 0x2000{}", " unreadable".repeat(9))));
        // SAFETY: release the entire reservation.
        assert_ne!(unsafe { VirtualFree(pages, 0, MEM_RELEASE) }, 0);
    }
}

#[cfg(test)]
mod heap_tests {
    use super::*;
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn crash_codes_reported_as_they_happen_include_heap_corruption() {
        for (code, fatal) in [
            (EXCEPTION_ACCESS_VIOLATION, true),
            (EXCEPTION_ILLEGAL_INSTRUCTION, true),
            (EXCEPTION_PRIV_INSTRUCTION, true),
            (EXCEPTION_INT_DIVIDE_BY_ZERO, true),
            (EXCEPTION_STACK_OVERFLOW, true),
            (EXCEPTION_BREAKPOINT, true),
            (0xC000_0374_u32 as i32, true),
            (CPP_EXCEPTION, false),
            (0x4001_0006, false),              // DBG_PRINTEXCEPTION_C
            (0x406D_1388, false),              // a thread name for a debugger
            (0xC000_0409_u32 as i32, false),   // a fail-fast, which skips the handlers
            (0, false),
        ] {
            assert_eq!(is_fatal(code), fatal, "{:#010x}", code as u32);
        }
    }

    #[test]
    fn crash_report_lines_are_cut_short_and_keep_their_newline() {
        let mut line = heap_report::Line::new();
        let _ = write!(line, "larp: {}", "x".repeat(300));
        let bytes = line.finish();
        assert_eq!(bytes.len(), 256);
        assert!(bytes.starts_with(b"larp: xxx"));
        assert_eq!(bytes.last(), Some(&b'\n'));
        let mut line = heap_report::Line::new();
        heap_report::locate(&mut line, 0x10);
        assert_eq!(line.finish(), b"0x10\n");
    }

    #[test]
    fn crash_report_stack_words_stay_inside_the_stack() {
        let words = [0x11_u64, 0x22, 0x33, 0x44, 0x55];
        let base = words.as_ptr() as usize;
        let (low, high) = (base, base + 32);
        assert_eq!(heap_report::stack_word(base, 0, low, high), Ok(0x11));
        assert_eq!(heap_report::stack_word(base, 3, low, high), Ok(0x44));
        // Readable, but past the top of the stack or below its bottom.
        assert_eq!(heap_report::stack_word(base, 4, low, high), Err("off-stack"));
        assert_eq!(heap_report::stack_word(base - 8, 0, low, high), Err("off-stack"));
        // An address that would wrap around the address space.
        assert_eq!(heap_report::stack_word(usize::MAX - 7, 1, 0, usize::MAX), Err("off-stack"));
        assert_eq!(heap_report::stack_word(8, usize::MAX, 0, usize::MAX), Err("off-stack"));
        // Inside the bounds given, but not mapped.
        assert_eq!(heap_report::stack_word(0x10, 0, 0, 0x1000), Err("unreadable"));
    }

    /// 0 until the other thread tried the lock, then 1 if it holds it.
    static HELD: AtomicU8 = AtomicU8::new(0);

    /// Sets up a child: no fault dialog, the crash log at `log`, and the
    /// process heap's lock held by another thread from now on, so a report
    /// that allocated would wait forever.
    fn child_with_heap_locked(log: std::path::PathBuf) {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
        };
        use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapLock};
        use windows_sys::Win32::System::Threading::Sleep;

        // SAFETY: no Windows dialog for a fault in this process.
        unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
        log_crashes_to(log);
        std::thread::spawn(|| {
            // SAFETY: the process heap, locked and never unlocked.
            let held = unsafe { HeapLock(GetProcessHeap()) } != 0;
            HELD.store(if held { 1 } else { 2 }, Ordering::Release);
            // SAFETY: waits forever, holding the lock.
            unsafe { Sleep(u32::MAX) };
        });
        let held = loop {
            match HELD.load(Ordering::Acquire) {
                0 => std::hint::spin_loop(),
                state => break state == 1,
            }
        };
        if !held {
            std::process::exit(97);
        }
    }

    /// Ends this process with `code`, without the heap.
    fn end_process(code: u32) -> ! {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: ends this process.
        unsafe { TerminateProcess(GetCurrentProcess(), code) };
        unreachable!("the process was ended");
    }

    /// The child: raises heap corruption with the process heap locked.
    fn raise_heap_corruption(log: std::path::PathBuf) -> ! {
        use windows_sys::Win32::System::Diagnostics::Debug::RaiseException;

        // Ends the process with the exception's code after the loader's
        // handler, before Windows Error Reporting would see it.
        unsafe extern "system" fn end(info: *mut EXCEPTION_POINTERS) -> i32 {
            // SAFETY: the system passes valid exception pointers.
            let code = unsafe { (*(*info).ExceptionRecord).ExceptionCode };
            if code == HEAP_CORRUPTION {
                end_process(code as u32);
            }
            EXCEPTION_CONTINUE_SEARCH
        }

        // SAFETY: both stay valid for the process lifetime; the loader's
        // handler is called first.
        unsafe {
            AddVectoredExceptionHandler(1, Some(handler));
            AddVectoredExceptionHandler(0, Some(end));
        }
        child_with_heap_locked(log);
        // SAFETY: a non-continuable exception without parameters.
        unsafe { RaiseException(HEAP_CORRUPTION as u32, 1, 0, std::ptr::null()) };
        unreachable!("heap corruption continued");
    }

    /// Exit code of the second child when both handlers passed the later
    /// access violation on; 98 when the vectored handler did not.
    const PASSED_ON: u32 = 0x2A;

    /// The child: once heap corruption is being reported, an access
    /// violation on the reporting thread (as the unwind reading a damaged
    /// frame would raise) is passed on by the vectored handler and the
    /// unhandled filter alike, with nothing allocated or printed for it.
    fn fault_after_heap_corruption(log: std::path::PathBuf) -> ! {
        use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_RECORD, RtlCaptureContext};

        child_with_heap_locked(log);
        // SAFETY: a zeroed CONTEXT is valid, then filled with this thread's.
        let mut context = Aligned16(unsafe { std::mem::zeroed() });
        // SAFETY: an aligned, writable CONTEXT.
        unsafe { RtlCaptureContext(&mut context.0) };
        // SAFETY: a zeroed EXCEPTION_RECORD is valid.
        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = HEAP_CORRUPTION;
        record.ExceptionAddress = context.0.Rip as *mut _;
        let mut info = EXCEPTION_POINTERS { ExceptionRecord: &mut record, ContextRecord: &mut context.0 };
        // SAFETY: valid pointers for the duration of each call.
        unsafe { handler(&mut info) };

        // SAFETY: as above; the record is not borrowed by `info` while written.
        unsafe {
            let record = &mut *info.ExceptionRecord;
            record.ExceptionCode = EXCEPTION_ACCESS_VIOLATION;
            record.NumberParameters = 2;
            record.ExceptionInformation[0] = 0;
            record.ExceptionInformation[1] = 0x10;
        }
        // SAFETY: as above.
        if unsafe { handler(&mut info) } != EXCEPTION_CONTINUE_SEARCH {
            end_process(98);
        }
        // SAFETY: as above.
        unsafe { report_unhandled(&info) };
        end_process(PASSED_ON);
    }

    /// Runs the calling test again in a child with `var` set to a fresh log
    /// path. Returns whether it ended within a minute, its exit code, its
    /// stderr and the log. Both pipes are drained while it runs, so a child
    /// that fills one cannot look hung.
    fn run_child(var: &str) -> (bool, Option<i32>, String, String) {
        use std::io::Read as _;

        let exe = std::env::current_exe().unwrap();
        let log = exe.with_file_name(format!("{}-{}.log", var.to_ascii_lowercase(), std::process::id()));
        let _ = std::fs::remove_file(&log);
        let mut child = std::process::Command::new(&exe)
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture", "--test-threads=1"])
            .env(var, &log)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let drain = |mut pipe: Box<dyn std::io::Read + Send>| {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                bytes
            })
        };
        let stdout = drain(Box::new(child.stdout.take().unwrap()));
        let stderr = drain(Box::new(child.stderr.take().unwrap()));
        let started = Instant::now();
        let ended = loop {
            if child.try_wait().unwrap().is_some() {
                break true;
            }
            if started.elapsed() > Duration::from_secs(60) {
                let _ = child.kill();
                break false;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let status = child.wait().unwrap();
        let _ = stdout.join();
        let stderr = String::from_utf8_lossy(&stderr.join().unwrap()).into_owned();
        let file = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_file(&log);
        (ended, status.code(), stderr, file)
    }

    #[test]
    fn heap_corruption_crash_is_reported_without_the_heap() {
        const CHILD: &str = "LARP_TEST_HEAP_CORRUPTION_LOG";
        if let Some(log) = std::env::var_os(CHILD) {
            raise_heap_corruption(log.into());
        }
        let (ended, code, stderr, file) = run_child(CHILD);
        assert!(ended, "the report waited on the locked heap:\n{stderr}");
        assert_eq!(code, Some(HEAP_CORRUPTION), "{stderr}");

        let exe = std::env::current_exe().unwrap();
        let binary = exe.file_name().unwrap().to_string_lossy().to_ascii_lowercase();
        for report in [&stderr, &file] {
            let lower = report.to_ascii_lowercase();
            assert_eq!(lower.matches("larp: unhandled exception 0xc0000374 at ").count(), 1, "{report}");
            assert!(
                lower
                    .lines()
                    .any(|line| line.trim_start().starts_with('#') && line.contains(&format!(" {binary}+0x"))),
                "no frame in {binary}:\n{report}"
            );
            assert!(lower.contains("\n  stack rsp+0x00: 0x"), "{report}");
        }
        assert!(file.starts_with("unix time "), "{file}");
        // What needs no unwind is on disk before the unwind starts.
        let core = file.find("\n  stack rsp+0xe0:").expect("the last stack line");
        let frame = file.find("\n  #0 ").expect("the first frame");
        assert!(core < frame, "{file}");
    }

    #[test]
    fn exceptions_after_heap_corruption_are_not_described_with_the_heap() {
        const CHILD: &str = "LARP_TEST_HEAP_CORRUPTION_THEN_FAULT_LOG";
        if let Some(log) = std::env::var_os(CHILD) {
            fault_after_heap_corruption(log.into());
        }
        let (ended, code, stderr, file) = run_child(CHILD);
        assert!(ended, "a report waited on the locked heap:\n{stderr}");
        assert_eq!(code, Some(PASSED_ON as i32), "{stderr}");
        for report in [&stderr, &file] {
            let lower = report.to_ascii_lowercase();
            assert_eq!(lower.matches("larp: unhandled exception 0xc0000374 at ").count(), 1, "{report}");
            assert!(!lower.contains("0xc0000005"), "{report}");
        }
    }
}
