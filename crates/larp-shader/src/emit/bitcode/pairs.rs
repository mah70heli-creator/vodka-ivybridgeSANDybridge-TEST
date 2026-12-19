//! Lane pairs: a module written for waves of 64 lanes, rewritten so that every thread carries
//! two of those lanes, for a host whose waves have 32.
//!
//! A console wave of 64 lanes then is one host wave: host lane `n` holds console lanes `n`
//! (the thread's first lane, "A") and `n + 32` (its second, "B"). Nothing has to cross from
//! one host wave to another, so the form needs no group barrier and no group memory for the
//! wave-wide values (a ballot is the first lanes' ballot with the second lanes' above it, a
//! reduction is the two reductions combined, a lane read picks the half). A thread group of
//! `g` console threads is declared with `g / 2` host threads.
//!
//! What the module must be: the program as the console runs it, every branch on a lane mask
//! taken by the whole wave ([`crate::structure::structure_wide`] with every such branch), so
//! that the only branches a single lane takes are the ones around a guarded instruction (a
//! store under EXEC). The rewrite then is mechanical:
//! - A value is *uniform* when every lane of the wave computes the same: constants, what is
//!   computed from uniform values alone, and the results of the wave's reductions. Everything
//!   else is *varying* and is computed twice, once per lane of the thread, as is every
//!   instruction with an effect (each lane stores for itself).
//! - A branch on a uniform condition stays: all 64 lanes go the same way. A branch on a
//!   varying condition must close a region with one way in and one join (the guarded
//!   instruction's `if`); the region is run twice in a row, once under each lane's condition,
//!   and the values joined after it are joined once per lane.
//! - The wave operations are the 64-lane wave's: see [`Pairing::wave_op`].
//!
//! Group memory is carried only for a group of one console wave (no `counter`): the wave's
//! host wave is the whole group. Each lane's accesses are done once per lane of the thread, at
//! the lane's own address, in the order the console's instructions come. Another lane sees a
//! write as on the console while the host wave runs its lanes together, as a host of 64-lane
//! waves runs a console wave. A barrier stays as it is: every thread of the group reaches it
//! together. Refused there: a write to memory other than the group's (one variable of the
//! thread would hold both its lanes'), a barrier that waits inside a per-lane region, and a
//! per-lane region that reads group memory and writes it in different instructions (the
//! region runs once for each lane, so the first lane's read would come before the second
//! lane's write). A group of several console waves shares its memory between host waves that
//! would meet at no barrier: refused.
//!
//! Anything else (a wave operation inside a per-lane region, a lane ending the program inside
//! one, group memory of several waves, a barrier there) is refused with its reason, and the
//! program keeps its other forms.

use std::collections::{HashMap, HashSet};

use super::{Attr, Bin, Inst, Module, Op, Rmw, Term, Ty, TypeDef, V, for_each_operand, map_operands, pred, successors};

type Why = &'static str;

// `dx.op` codes.
const BARRIER: i64 = 80;
/// The bit of a barrier's mode that waits for the group's threads.
const WAIT: i64 = 1;
/// The address space of thread-group shared memory.
const GROUP_SPACE: u32 = 3;
const THREAD_ID: i64 = 93;
const THREAD_ID_IN_GROUP: i64 = 95;
const FLAT_THREAD_ID: i64 = 96;
const WAVE_IS_FIRST_LANE: i64 = 110;
const WAVE_LANE_INDEX: i64 = 111;
const WAVE_LANE_COUNT: i64 = 112;
const WAVE_ANY: i64 = 113;
const WAVE_ALL: i64 = 114;
const WAVE_ALL_EQUAL: i64 = 115;
const WAVE_BALLOT: i64 = 116;
const WAVE_READ_AT: i64 = 117;
const WAVE_READ_FIRST: i64 = 118;
const WAVE_ACTIVE_OP: i64 = 119;
const WAVE_ACTIVE_BIT: i64 = 120;
const WAVE_PREFIX_OP: i64 = 121;
const QUAD_READ_AT: i64 = 122;
const QUAD_OP: i64 = 123;
const WAVE_ALL_BIT_COUNT: i64 = 135;
const WAVE_PREFIX_BIT_COUNT: i64 = 136;

const NOT_KNOWN: Why = "lane pairs: a wave or thread operation the pairing does not know";
const IN_REGION: Why = "lane pairs: a wave operation inside a per-lane branch";
const LEAVES: Why = "lane pairs: a lane leaving the program inside a per-lane branch";
const ENTERED: Why = "lane pairs: a per-lane branch entered from elsewhere";
const JOINED: Why = "lane pairs: a per-lane branch joining other paths";
const LOOPS: Why = "lane pairs: a per-lane loop";
const MEMORY: Why = "lane pairs: thread-group memory";
const OTHER_MEMORY: Why = "lane pairs: a write to memory other than the thread group's";
const WAIT_IN_REGION: Why = "lane pairs: a group barrier inside a per-lane branch";
const ORDER_IN_REGION: Why = "lane pairs: a per-lane branch that reads and writes group memory";
const BALLOT_USE: Why = "lane pairs: a ballot read other than by its dwords";
const REDUCTION: Why = "lane pairs: a wave reduction the pairing does not combine";
const MALFORMED: Why = "lane pairs: the paired module is not well formed";

/// Immediate dominators of the graph `succ` from `root` (Cooper, Harvey and Kennedy;
/// `usize::MAX` for nodes not reached).
fn idoms(succ: &[Vec<usize>], root: usize) -> Vec<usize> {
    let n = succ.len();
    let mut seen = vec![false; n];
    let mut post = Vec::new();
    let mut stack = vec![(root, 0usize)];
    seen[root] = true;
    while let Some(top) = stack.last_mut() {
        let (b, k) = *top;
        top.1 += 1;
        match succ[b].get(k) {
            Some(&s) if !seen[s] => {
                seen[s] = true;
                stack.push((s, 0));
            }
            Some(_) => {}
            None => {
                post.push(b);
                stack.pop();
            }
        }
    }
    post.reverse();
    let rpo = post;
    let mut order = vec![usize::MAX; n];
    for (i, &b) in rpo.iter().enumerate() {
        order[b] = i;
    }
    let mut preds = vec![Vec::new(); n];
    for &b in &rpo {
        for &s in &succ[b] {
            preds[s].push(b);
        }
    }
    let mut idom = vec![usize::MAX; n];
    idom[root] = root;
    let mut changed = true;
    while changed {
        changed = false;
        for &b in rpo.iter().skip(1) {
            let mut new = usize::MAX;
            for &p in &preds[b] {
                if idom[p] == usize::MAX {
                    continue;
                }
                new = if new == usize::MAX {
                    p
                } else {
                    let (mut x, mut y) = (p, new);
                    while x != y {
                        while order[x] > order[y] {
                            x = idom[x];
                        }
                        while order[y] > order[x] {
                            y = idom[y];
                        }
                    }
                    x
                };
            }
            if new != idom[b] {
                idom[b] = new;
                changed = true;
            }
        }
    }
    idom
}

struct Pairing<'m> {
    m: &'m mut Module,
    /// Per instruction of the module as it came: whether its value differs between lanes.
    var: Vec<bool>,
    /// Per block: the block whose per-lane branch opens the region holding it.
    head: Vec<Option<usize>>,
    /// Per such opening block: where its region joins.
    join: HashMap<usize, usize>,
    /// The joins.
    joins: HashSet<usize>,
    /// The two lanes' values of an instruction, where they are not the instruction itself.
    map: HashMap<u32, [V; 2]>,
    /// The ballots of the first and of the second lanes, by the 64-lane ballot.
    ballots: HashMap<u32, [V; 2]>,
    /// Phis whose operands are named when every block is done: (phi, lane).
    later: Vec<(u32, usize)>,
    /// The console lane and the console thread index of the thread's two lanes.
    lane: [V; 2],
    flat: [V; 2],
}

impl Module {
    /// The `dx.op` code of instruction `i`, if it is such a call.
    pub(super) fn dx_code(&self, i: u32) -> Option<i64> {
        match &self.insts[i as usize].op {
            Op::Call(f, args) if self.funcs[*f as usize].name.starts_with("dx.op.") => {
                args.first().and_then(|&a| self.int_value(a))
            }
            _ => None,
        }
    }

    /// Rewrites the module (one written for waves of 64 lanes, see the module notes) for
    /// host waves of 32 whose threads each run console lanes `n` and `n + 32`.
    ///
    /// `counter`: a dword of group memory (the array and the index) from which the host waves
    /// of a group take their console wave's number, with the mode of the group barrier that
    /// orders it; none for a group of one console wave. A GPU need not give a host wave
    /// consecutive thread indices, so the waves count themselves: every thread zeroes the
    /// dword, the group meets, each wave's first lane adds 64 and the wave takes what it
    /// found. In the entry block, which every thread runs.
    ///
    /// With a counter the module may hold no other group memory and no barrier. Without one
    /// the group is a single host wave, and its group memory and barriers are carried (see the
    /// module notes).
    pub fn pair_lanes(&mut self, counter: Option<(V, u32, u32)>) -> Result<(), Why> {
        // (no group memory but the counter's)
        let own = counter.map(|c| c.0);
        let one_wave = counter.is_none();
        if !one_wave && self.holds_group_memory_besides(own) {
            return Err(MEMORY);
        }
        let (rpo, preds, _) = self.analyze();
        let n = self.blocks.len();
        let count = self.insts.len();
        // post-dominators: the reversed graph from an exit node behind every return
        let mut back: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        for &b in &rpo {
            let s = successors(self.blocks[b].term);
            if s.is_empty() {
                back[n].push(b);
            }
            for &t in s.iter() {
                back[t].push(b);
            }
        }
        let ipdom = idoms(&back, n);

        // What varies between lanes, and the per-lane regions, to a fixpoint: a region's
        // values and the values joined behind it vary, which can make more branches per-lane.
        let mut var = vec![false; count];
        let mut head: Vec<Option<usize>> = vec![None; n];
        let mut join: HashMap<usize, usize> = HashMap::new();
        loop {
            let mut changed = false;
            // values
            loop {
                let mut more = false;
                let joins: HashSet<usize> = join.values().copied().collect();
                for &b in &rpo {
                    let regional = head[b].is_some();
                    let joined = joins.contains(&b);
                    for (k, &i) in self.blocks[b].phis.iter().chain(&self.blocks[b].body).enumerate() {
                        if var[i as usize] {
                            continue;
                        }
                        let is_var = |v: V| matches!(v, V::Inst(x) if var[x as usize]);
                        let inst = &self.insts[i as usize];
                        let v = regional
                            || joined && k < self.blocks[b].phis.len()
                            || match (self.dx_code(i), &inst.op) {
                                (Some(WAVE_LANE_INDEX | FLAT_THREAD_ID | WAVE_PREFIX_OP), _) => true,
                                (Some(WAVE_ANY | WAVE_ALL | WAVE_BALLOT | WAVE_READ_FIRST | WAVE_ACTIVE_OP | WAVE_ACTIVE_BIT), _) => {
                                    false
                                }
                                (Some(WAVE_READ_AT), Op::Call(_, args)) => args.get(2).is_some_and(|&l| is_var(l)),
                                _ => {
                                    let mut any = self.effect(i);
                                    for_each_operand(&inst.op, |v| any |= is_var(v));
                                    any
                                }
                            };
                        if v {
                            var[i as usize] = true;
                            more = true;
                        }
                    }
                }
                changed |= more;
                if !more {
                    break;
                }
            }
            // regions, anew: outermost first (a region holds the per-lane branches inside it)
            let was = join.clone();
            head.fill(None);
            join.clear();
            for &h in &rpo {
                if head[h].is_some() {
                    continue;
                }
                let Some(Term::CondBr(c, t, f)) = self.blocks[h].term else { continue };
                if t == f || !matches!(c, V::Inst(x) if var[x as usize]) {
                    continue;
                }
                let j = ipdom[h];
                if j >= n {
                    return Err(LEAVES);
                }
                let mut region = Vec::new();
                let mut stack = vec![t, f];
                while let Some(x) = stack.pop() {
                    if x == j || head[x] == Some(h) {
                        continue;
                    }
                    if x == h {
                        return Err(LOOPS);
                    }
                    if head[x].is_some() {
                        return Err(ENTERED);
                    }
                    head[x] = Some(h);
                    region.push(x);
                    stack.extend(successors(self.blocks[x].term).iter().copied());
                }
                let inside = |p: usize| p == h || head[p] == Some(h);
                if region.iter().any(|&x| !preds[x].iter().all(|&p| inside(p))) {
                    return Err(ENTERED);
                }
                if !preds[j].iter().all(|&p| inside(p)) {
                    return Err(JOINED);
                }
                join.insert(h, j);
            }
            if !changed && was == join {
                break;
            }
        }

        // what the rewrite cannot carry
        let mut ballots: HashSet<u32> = HashSet::new();
        // per region (by its head): the instructions in it that read group memory, and that
        // write it; an atomic whose old value nothing uses only writes (a byte or a half of a
        // dword is written by two atomics on the lane's own dword)
        let mut region_access: HashMap<usize, (Vec<u32>, Vec<u32>)> = HashMap::new();
        let mut used: HashSet<u32> = HashSet::new();
        for inst in &self.insts {
            for_each_operand(&inst.op, |v| {
                if let V::Inst(x) = v {
                    used.insert(x);
                }
            });
        }
        for &b in &rpo {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                let inst = &self.insts[i as usize];
                if let Some((ptr, reads, writes)) = access(&inst.op) {
                    let group = self.space_of(ptr) == Some(GROUP_SPACE);
                    match (one_wave, group) {
                        (false, _) if writes => return Err(MEMORY),
                        (true, false) if writes => return Err(OTHER_MEMORY),
                        _ => {}
                    }
                    if let Some(h) = head[b]
                        && group
                    {
                        let (r, w) = region_access.entry(h).or_default();
                        if reads && (matches!(inst.op, Op::Load(_)) || used.contains(&i)) {
                            r.push(i);
                        }
                        if writes {
                            w.push(i);
                        }
                    }
                }
                let Some(code) = self.dx_code(i) else { continue };
                // (whatever else asks which lanes run it)
                if let Op::Call(f, _) = &inst.op
                    && super::opt::effect(&self.funcs[*f as usize]) == super::opt::Effect::Lanes
                    && !matches!(code, WAVE_LANE_INDEX | WAVE_ANY | WAVE_ALL | WAVE_BALLOT..=WAVE_PREFIX_OP)
                {
                    return Err(NOT_KNOWN);
                }
                match code {
                    BARRIER if !one_wave => return Err(MEMORY),
                    BARRIER if head[b].is_some() && self.barrier_waits(i) => {
                        return Err(WAIT_IN_REGION);
                    }
                    THREAD_ID | THREAD_ID_IN_GROUP | WAVE_IS_FIRST_LANE | WAVE_LANE_COUNT | WAVE_ALL_EQUAL | QUAD_READ_AT
                    | QUAD_OP | WAVE_ALL_BIT_COUNT | WAVE_PREFIX_BIT_COUNT => return Err(NOT_KNOWN),
                    WAVE_ANY | WAVE_ALL | WAVE_BALLOT | WAVE_READ_AT | WAVE_READ_FIRST | WAVE_ACTIVE_OP | WAVE_ACTIVE_BIT
                    | WAVE_PREFIX_OP
                        if head[b].is_some() =>
                    {
                        return Err(IN_REGION);
                    }
                    WAVE_BALLOT => {
                        ballots.insert(i);
                    }
                    WAVE_ACTIVE_OP | WAVE_PREFIX_OP => {
                        let Op::Call(_, args) = &inst.op else { unreachable!() };
                        let op = args.get(2).and_then(|&a| self.int_value(a));
                        let plain = matches!(
                            self.types[inst.ty.0 as usize],
                            TypeDef::Int(32) | TypeDef::Float | TypeDef::Double
                        );
                        let double = self.types[inst.ty.0 as usize] == TypeDef::Double;
                        let ok = match (code, op) {
                            (_, Some(0)) => plain,
                            (WAVE_ACTIVE_OP, Some(2 | 3)) => plain && !double,
                            _ => false,
                        };
                        if !ok {
                            return Err(REDUCTION);
                        }
                    }
                    WAVE_ACTIVE_BIT => {
                        let Op::Call(_, args) = &inst.op else { unreachable!() };
                        if !matches!(args.get(2).and_then(|&a| self.int_value(a)), Some(0..=2)) {
                            return Err(REDUCTION);
                        }
                    }
                    _ => {}
                }
            }
        }
        // (writes alone are carried: the lowering guards each console instruction on its own,
        // so a region's writes are one instruction's, which a lane makes at its own addresses)
        if region_access
            .values()
            .any(|(r, w)| r.iter().any(|x| w.iter().any(|y| y != x)))
        {
            return Err(ORDER_IN_REGION);
        }
        for &b in &rpo {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                let inst = &self.insts[i as usize];
                let mut bad = false;
                for_each_operand(&inst.op, |v| {
                    bad |= matches!(v, V::Inst(x) if ballots.contains(&x)) && !matches!(inst.op, Op::Extract(_, 0 | 1));
                });
                if bad {
                    return Err(BALLOT_USE);
                }
            }
        }

        // The thread's two lanes and their console thread indices, at the top of the entry
        // block.
        let i32t = self.int(32);
        let mut pro: Vec<u32> = Vec::new();
        let lane_a = {
            let f = self.dx_func("waveGetLaneIndex", Attr::ReadOnly, i32t, &[]);
            let code = self.i32(WAVE_LANE_INDEX as u32);
            self.make(&mut pro, i32t, Op::Call(f, vec![code]))
        };
        let k32 = self.i32(32);
        let lane_b = self.make(&mut pro, i32t, Op::Bin(Bin::Add, lane_a, k32));
        let base = match counter {
            None => self.i32(0),
            Some((lds, slot, mode)) => {
                let TypeDef::Ptr(arr, space) = self.types[self.type_of(lds).0 as usize] else {
                    return Err(MEMORY);
                };
                let TypeDef::Array(_, elem) = self.types[arr.0 as usize] else {
                    return Err(MEMORY);
                };
                let pty = self.ptr_in(elem, space);
                let (zero, slot) = (self.i32(0), self.i32(slot));
                let void = self.void();
                let ptr = self.make(&mut pro, pty, Op::Gep(arr, lds, vec![zero, slot]));
                self.make(&mut pro, void, Op::Store(ptr, zero));
                let f = self.dx_func("barrier", Attr::NoDuplicate, void, &[i32t]);
                let (code, mode) = (self.i32(BARRIER as u32), self.i32(mode));
                self.make(&mut pro, void, Op::Call(f, vec![code, mode]));
                let first = {
                    let i1t = self.int(1);
                    self.make(&mut pro, i1t, Op::Cmp(pred::EQ, lane_a, zero))
                };
                let k64 = self.i32(64);
                let add = self.make(&mut pro, i32t, Op::Select(first, k64, zero));
                let ptr = self.make(&mut pro, pty, Op::Gep(arr, lds, vec![zero, slot]));
                let old = self.make(&mut pro, i32t, Op::AtomicRmw(Rmw::Add, ptr, add));
                let f = self.dx_func("waveReadLaneFirst.i32", Attr::NoUnwind, i32t, &[i32t]);
                let code = self.i32(WAVE_READ_FIRST as u32);
                self.make(&mut pro, i32t, Op::Call(f, vec![code, old]))
            }
        };
        let flat_a = self.make(&mut pro, i32t, Op::Bin(Bin::Add, base, lane_a));
        let flat_b = self.make(&mut pro, i32t, Op::Bin(Bin::Add, flat_a, k32));

        let joins = join.values().copied().collect();
        let mut p = Pairing {
            m: self,
            var,
            head,
            join,
            joins,
            map: HashMap::new(),
            ballots: HashMap::new(),
            later: Vec::new(),
            lane: [lane_a, lane_b],
            flat: [flat_a, flat_b],
        };
        // (every lane's own number and thread index, wherever they are asked for)
        for &b in &rpo {
            for &i in &p.m.blocks[b].body {
                match p.m.dx_code(i) {
                    Some(WAVE_LANE_INDEX) => {
                        p.map.insert(i, p.lane);
                    }
                    Some(FLAT_THREAD_ID) => {
                        p.map.insert(i, p.flat);
                    }
                    _ => {}
                }
            }
        }
        for &b in &rpo {
            if p.head[b].is_some() {
                continue; // with its region
            }
            p.block(b, if b == 0 { std::mem::take(&mut pro) } else { Vec::new() })?;
        }
        for (i, lane) in std::mem::take(&mut p.later) {
            let mut op = p.m.insts[i as usize].op.clone();
            map_operands(&mut op, |v| *v = p.at(*v, lane));
            p.m.insts[i as usize].op = op;
        }
        self.well_formed()
    }

    /// Whether the module declares group memory other than `own` (a global with no initial
    /// value).
    fn holds_group_memory_besides(&self, own: Option<V>) -> bool {
        (0..self.globals.len())
            .any(|g| self.globals[g].init.is_none() && own != Some(V::Global(g as u32)))
    }

    /// Whether barrier `i` waits for the group's threads (bit 0 of its mode), or may: a mode
    /// that is not a constant. A wait that some threads of the group never reach is undefined
    /// on the host.
    fn barrier_waits(&self, i: u32) -> bool {
        let Op::Call(_, args) = &self.insts[i as usize].op else {
            return true;
        };
        args.get(1)
            .and_then(|&m| self.int_value(m))
            .is_none_or(|mode| mode & WAIT != 0)
    }

    /// The address space of pointer `ptr`.
    fn space_of(&self, ptr: V) -> Option<u32> {
        match &self.types[self.type_of(ptr).0 as usize] {
            TypeDef::Ptr(_, space) => Some(*space),
            _ => None,
        }
    }

    /// The declaration of `dx.op.<name>` returning `ret` for `params` after the code.
    fn dx_func(&mut self, name: &str, attr: Attr, ret: Ty, params: &[Ty]) -> u32 {
        let i32t = self.int(32);
        let mut all = vec![i32t];
        all.extend_from_slice(params);
        let fty = self.func_ty(ret, all);
        self.ptr(fty);
        let V::Func(f) = self.function(&format!("dx.op.{name}"), fty, Some(attr), false) else {
            unreachable!()
        };
        f
    }

    /// A new instruction at the end of `out`.
    fn make(&mut self, out: &mut Vec<u32>, ty: Ty, op: Op) -> V {
        let i = self.insts.len() as u32;
        self.insts.push(Inst { ty, op });
        out.push(i);
        V::Inst(i)
    }

    /// Whether instruction `i` does something beyond giving its value (a store, an atomic, a
    /// call that writes): every lane then does it for itself.
    fn effect(&self, i: u32) -> bool {
        match &self.insts[i as usize].op {
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
            Op::Call(f, _) => super::opt::effect(&self.funcs[*f as usize]) == super::opt::Effect::Writes,
            _ => false,
        }
    }

    /// Whether every value read is defined where it is read (in a block dominating the
    /// reader, or its predecessor for a phi), every phi names each predecessor once, and every
    /// instruction stands in one block. The rewrite's own check: a module that fails it is
    /// not written.
    fn well_formed(&self) -> Result<(), Why> {
        let (rpo, preds, idom) = self.analyze();
        let mut place: Vec<Option<(usize, usize)>> = vec![None; self.insts.len()];
        for &b in &rpo {
            let blk = &self.blocks[b];
            for (k, &i) in blk.phis.iter().chain(&blk.body).enumerate() {
                if place[i as usize].replace((b, k)).is_some() {
                    return Err(MALFORMED);
                }
            }
        }
        let dominates = |a: usize, mut b: usize| loop {
            if a == b {
                return true;
            }
            if b == 0 || idom[b] == usize::MAX {
                return false;
            }
            b = idom[b];
        };
        // `v` is there at the end of block `b`
        let at_end = |v: V, b: usize| match v {
            V::Inst(x) => place[x as usize].is_some_and(|(d, _)| dominates(d, b)),
            _ => true,
        };
        for &b in &rpo {
            let blk = &self.blocks[b];
            for (k, &i) in blk.phis.iter().chain(&blk.body).enumerate() {
                let inst = &self.insts[i as usize];
                if let Op::Phi(inc) = &inst.op {
                    if k >= blk.phis.len() {
                        return Err(MALFORMED);
                    }
                    let mut from: Vec<usize> = inc.iter().map(|x| x.1).collect();
                    let mut want = preds[b].clone();
                    from.sort_unstable();
                    want.sort_unstable();
                    want.dedup();
                    if from != want || !inc.iter().all(|&(v, q)| at_end(v, q) && self.type_of(v) == inst.ty) {
                        return Err(MALFORMED);
                    }
                    continue;
                }
                let mut ok = k >= blk.phis.len();
                for_each_operand(&inst.op, |v| {
                    ok &= match v {
                        V::Inst(x) => match place[x as usize] {
                            Some((d, at)) if d == b => at < k,
                            Some((d, _)) => dominates(d, b),
                            None => false,
                        },
                        _ => true,
                    };
                });
                if !ok {
                    return Err(MALFORMED);
                }
            }
            match blk.term {
                Some(Term::CondBr(c, ..)) if !at_end(c, b) => return Err(MALFORMED),
                None => return Err(MALFORMED),
                _ => {}
            }
        }
        Ok(())
    }
}

/// The pointer an instruction reads or writes memory through, whether it reads, and whether it
/// writes.
fn access(op: &Op) -> Option<(V, bool, bool)> {
    match *op {
        Op::Load(ptr) => Some((ptr, true, false)),
        Op::Store(ptr, _) => Some((ptr, false, true)),
        Op::AtomicRmw(_, ptr, _) | Op::CmpXchg(ptr, _, _) => Some((ptr, true, true)),
        _ => None,
    }
}

impl Pairing<'_> {
    /// `v` in the thread's lane `lane` (0: the first, 1: the second).
    fn at(&self, v: V, lane: usize) -> V {
        match v {
            V::Inst(i) => self.map.get(&i).map_or(v, |x| x[lane]),
            _ => v,
        }
    }

    /// One block all 64 lanes run together, starting with `out`; and, when its branch is one
    /// each lane takes for itself, the region behind it.
    fn block(&mut self, b: usize, mut out: Vec<u32>) -> Result<(), Why> {
        if !self.joins.contains(&b) {
            // (a join's phis were made per lane with its region)
            let mut phis = Vec::new();
            for i in std::mem::take(&mut self.m.blocks[b].phis) {
                phis.push(i);
                self.later.push((i, 0));
                if self.var[i as usize] {
                    let inst = self.m.insts[i as usize].clone();
                    let V::Inst(second) = self.m.make(&mut phis, inst.ty, inst.op) else { unreachable!() };
                    self.later.push((second, 1));
                    self.map.insert(i, [V::Inst(i), V::Inst(second)]);
                }
            }
            self.m.blocks[b].phis = phis;
        }
        for i in std::mem::take(&mut self.m.blocks[b].body) {
            self.inst(i, &mut out)?;
        }
        self.m.blocks[b].body = out;
        if let Some(Term::CondBr(c, t, f)) = self.m.blocks[b].term {
            match self.join.get(&b).copied() {
                Some(j) => self.region(b, j, c, t, f),
                None => self.m.blocks[b].term = Some(Term::CondBr(self.at(c, 0), t, f)),
            }
        }
        Ok(())
    }

    /// The region between the per-lane branch closing `h` and its join `j`, twice: the
    /// blocks as they are for the first lane, joined in a new block that branches for the
    /// second lane into a copy of them, which joins in `j`.
    fn region(&mut self, h: usize, j: usize, c: V, t: usize, f: usize) {
        let region: Vec<usize> = (0..self.head.len()).filter(|&x| self.head[x] == Some(h)).collect();
        let own = |m: &Module, i: u32| matches!(m.dx_code(i), Some(WAVE_LANE_INDEX | FLAT_THREAD_ID));
        let first_join = self.m.new_block();
        // the second lane's copy, from the instructions as they came
        let copy: HashMap<usize, usize> = region.iter().map(|&x| (x, self.m.new_block())).collect();
        let mut local: HashMap<u32, V> = HashMap::new();
        for &x in &region {
            let cx = copy[&x];
            for i in self.m.blocks[x].phis.clone() {
                let inst = self.m.insts[i as usize].clone();
                let mut phis = std::mem::take(&mut self.m.blocks[cx].phis);
                local.insert(i, self.m.make(&mut phis, inst.ty, inst.op));
                self.m.blocks[cx].phis = phis;
            }
            for i in self.m.blocks[x].body.clone() {
                if own(self.m, i) {
                    continue;
                }
                let inst = self.m.insts[i as usize].clone();
                let mut body = std::mem::take(&mut self.m.blocks[cx].body);
                local.insert(i, self.m.make(&mut body, inst.ty, inst.op));
                self.m.blocks[cx].body = body;
            }
        }
        let second = |p: &Self, v: V| match v {
            V::Inst(i) => local.get(&i).copied().unwrap_or_else(|| p.at(v, 1)),
            _ => v,
        };
        let to_copy = |x: usize| copy.get(&x).copied().unwrap_or(x);
        for &x in &region {
            let cx = copy[&x];
            for i in self.m.blocks[cx].phis.iter().chain(&self.m.blocks[cx].body).copied().collect::<Vec<_>>() {
                let mut op = self.m.insts[i as usize].op.clone();
                map_operands(&mut op, |v| *v = second(self, *v));
                if let Op::Phi(inc) = &mut op {
                    for e in inc.iter_mut() {
                        e.1 = if e.1 == h { first_join } else { to_copy(e.1) };
                    }
                }
                self.m.insts[i as usize].op = op;
            }
            self.m.blocks[cx].term = match self.m.blocks[x].term {
                Some(Term::Br(a)) => Some(Term::Br(to_copy(a))),
                Some(Term::CondBr(k, a, e)) => Some(Term::CondBr(second(self, k), to_copy(a), to_copy(e))),
                other => other,
            };
        }
        // the first lane's: the region itself, joining in the new block
        let to_first = |x: usize| if x == j { first_join } else { x };
        for &x in &region {
            let body: Vec<u32> = self.m.blocks[x].body.iter().copied().filter(|&i| !own(self.m, i)).collect();
            for &i in self.m.blocks[x].phis.iter().chain(&body) {
                let mut op = self.m.insts[i as usize].op.clone();
                map_operands(&mut op, |v| *v = self.at(*v, 0));
                self.m.insts[i as usize].op = op;
            }
            self.m.blocks[x].body = body;
            self.m.blocks[x].term = match self.m.blocks[x].term {
                Some(Term::Br(a)) => Some(Term::Br(to_first(a))),
                Some(Term::CondBr(k, a, e)) => Some(Term::CondBr(self.at(k, 0), to_first(a), to_first(e))),
                other => other,
            };
        }
        self.m.blocks[h].term = Some(Term::CondBr(self.at(c, 0), to_first(t), to_first(f)));
        self.m.blocks[first_join].term = Some(Term::CondBr(self.at(c, 1), to_copy(t), to_copy(f)));
        // what the region joins, once per lane
        for i in self.m.blocks[j].phis.clone() {
            let inst = self.m.insts[i as usize].clone();
            let Op::Phi(inc) = inst.op else { unreachable!() };
            let a: Vec<(V, usize)> = inc.iter().map(|&(v, q)| (self.at(v, 0), q)).collect();
            let b: Vec<(V, usize)> =
                inc.iter().map(|&(v, q)| (second(self, v), if q == h { first_join } else { to_copy(q) })).collect();
            let mut phis = std::mem::take(&mut self.m.blocks[first_join].phis);
            let first = self.m.make(&mut phis, inst.ty, Op::Phi(a));
            self.m.blocks[first_join].phis = phis;
            self.m.insts[i as usize].op = Op::Phi(b);
            self.map.insert(i, [first, V::Inst(i)]);
        }
    }

    /// One instruction where all 64 lanes are: once if it is uniform and has no effect, else
    /// once per lane of the thread; a wave operation as the 64-lane wave's.
    fn inst(&mut self, i: u32, out: &mut Vec<u32>) -> Result<(), Why> {
        let inst = self.m.insts[i as usize].clone();
        let code = self.m.dx_code(i);
        if let (Some(WAVE_LANE_INDEX | FLAT_THREAD_ID), _) = (code, &inst.op) {
            return Ok(()); // named before (`map`)
        }
        if code == Some(BARRIER) {
            // (once: the thread is at it with both its lanes)
            out.push(i);
            return Ok(());
        }
        if let Op::Extract(V::Inst(agg), k) = inst.op
            && let Some(&halves) = self.ballots.get(&agg)
        {
            // dword 0 is the first lanes' ballot, dword 1 the second lanes'
            self.m.insts[i as usize].op = Op::Extract(halves[k as usize], 0);
            out.push(i);
            return Ok(());
        }
        if let (Some(code @ WAVE_IS_FIRST_LANE..=WAVE_PREFIX_OP), Op::Call(f, args)) = (code, &inst.op) {
            return self.wave_op(i, code, *f, args, inst.ty, out);
        }
        let (mut a, mut b) = (inst.op.clone(), inst.op);
        map_operands(&mut a, |v| *v = self.at(*v, 0));
        map_operands(&mut b, |v| *v = self.at(*v, 1));
        let twice = self.m.effect(i) || {
            let mut differ = false;
            let mut second = Vec::new();
            for_each_operand(&b, |v| second.push(v));
            let mut k = 0;
            for_each_operand(&a, |v| {
                differ |= second[k] != v;
                k += 1;
            });
            differ
        };
        self.m.insts[i as usize].op = a;
        out.push(i);
        if twice {
            let second = self.m.make(out, inst.ty, b);
            self.map.insert(i, [V::Inst(i), second]);
        }
        Ok(())
    }

    /// A wave operation of the 64-lane wave, where all its lanes are (so all 32 host lanes
    /// are, each with both its lanes):
    /// - a ballot: the first lanes' ballot (dword 0) and the second lanes' (dword 1);
    /// - "some lane" / "every lane": of the thread's two lanes joined;
    /// - the first lane's value: host lane 0's first lane's;
    /// - the value at a lane: read in the half that holds the lane;
    /// - a reduction: the first lanes' and the second lanes' combined by its operation;
    /// - a prefix sum: the first lanes' prefix; for a second lane, all the first lanes'
    ///   total and the second lanes' prefix.
    fn wave_op(&mut self, i: u32, code: i64, f: u32, args: &[V], ty: Ty, out: &mut Vec<u32>) -> Result<(), Why> {
        let x = args.get(1).copied().ok_or(NOT_KNOWN)?;
        let (xa, xb) = (self.at(x, 0), self.at(x, 1));
        // the operation with another operand in place of `x`
        let with = |x: V| {
            let mut all = args.to_vec();
            all[1] = x;
            Op::Call(f, all)
        };
        match code {
            WAVE_BALLOT => {
                self.m.insts[i as usize].op = with(xa);
                out.push(i);
                let second = if xa == xb { V::Inst(i) } else { self.m.make(out, ty, with(xb)) };
                self.ballots.insert(i, [V::Inst(i), second]);
            }
            WAVE_ANY | WAVE_ALL => {
                let both = if xa == xb {
                    xa
                } else {
                    let i1t = self.m.int(1);
                    let join = if code == WAVE_ANY { Bin::Or } else { Bin::And };
                    self.m.make(out, i1t, Op::Bin(join, xa, xb))
                };
                self.m.insts[i as usize].op = with(both);
                out.push(i);
            }
            WAVE_READ_FIRST => {
                self.m.insts[i as usize].op = with(xa);
                out.push(i);
            }
            WAVE_READ_AT => {
                let lane = args.get(2).copied().ok_or(NOT_KNOWN)?;
                if xa == xb {
                    // every lane holds it
                    self.map.insert(i, [xa, xa]);
                    return Ok(());
                }
                let (i1t, i32t) = (self.m.int(1), self.m.int(32));
                let (k31, k32) = (self.m.i32(31), self.m.i32(32));
                let mut read = |p: &mut Self, lane: V| {
                    let within = p.m.make(out, i32t, Op::Bin(Bin::And, lane, k31));
                    let a = p.m.make(out, ty, Op::Call(f, vec![args[0], xa, within]));
                    let b = p.m.make(out, ty, Op::Call(f, vec![args[0], xb, within]));
                    let low = p.m.make(out, i1t, Op::Cmp(pred::IULT, lane, k32));
                    p.m.make(out, ty, Op::Select(low, a, b))
                };
                let (la, lb) = (self.at(lane, 0), self.at(lane, 1));
                let a = read(self, la);
                let b = if la == lb { a } else { read(self, lb) };
                self.map.insert(i, [a, b]);
            }
            WAVE_ACTIVE_OP | WAVE_ACTIVE_BIT => {
                self.m.insts[i as usize].op = with(xa);
                out.push(i);
                let a = V::Inst(i);
                let b = if xa == xb { a } else { self.m.make(out, ty, with(xb)) };
                let op = args.get(2).and_then(|&k| self.m.int_value(k)).ok_or(REDUCTION)?;
                let both = match (code, op) {
                    (WAVE_ACTIVE_OP, 0) => self.m.make(out, ty, Op::Bin(Bin::Add, a, b)),
                    (WAVE_ACTIVE_OP, 2 | 3) => {
                        let float = self.m.types[ty.0 as usize] == TypeDef::Float;
                        let unsigned = args.get(3).and_then(|&k| self.m.int_value(k)) == Some(1);
                        // FMax 35, FMin 36, IMax 37, IMin 38, UMax 39, UMin 40
                        let binary = match (float, unsigned, op == 3) {
                            (true, _, true) => 35,
                            (true, _, false) => 36,
                            (false, false, true) => 37,
                            (false, false, false) => 38,
                            (false, true, true) => 39,
                            (false, true, false) => 40,
                        };
                        let g = self.m.dx_func(if float { "binary.f32" } else { "binary.i32" }, Attr::ReadNone, ty, &[ty, ty]);
                        let k = self.m.i32(binary);
                        self.m.make(out, ty, Op::Call(g, vec![k, a, b]))
                    }
                    (WAVE_ACTIVE_BIT, 0) => self.m.make(out, ty, Op::Bin(Bin::And, a, b)),
                    (WAVE_ACTIVE_BIT, 1) => self.m.make(out, ty, Op::Bin(Bin::Or, a, b)),
                    (WAVE_ACTIVE_BIT, 2) => self.m.make(out, ty, Op::Bin(Bin::Xor, a, b)),
                    _ => return Err(REDUCTION),
                };
                self.map.insert(i, [both, both]);
            }
            WAVE_PREFIX_OP => {
                self.m.insts[i as usize].op = with(xa);
                out.push(i);
                let sfx = match self.m.types[ty.0 as usize] {
                    TypeDef::Int(32) => "i32",
                    TypeDef::Float => "f32",
                    TypeDef::Double => "f64",
                    _ => return Err(REDUCTION),
                };
                let i8t = self.m.int(8);
                let g = self.m.dx_func(&format!("waveActiveOp.{sfx}"), Attr::NoUnwind, ty, &[ty, i8t, i8t]);
                let (k, sum) = (self.m.i32(WAVE_ACTIVE_OP as u32), self.m.i8(0));
                let sign = args.get(3).copied().ok_or(NOT_KNOWN)?;
                let total = self.m.make(out, ty, Op::Call(g, vec![k, xa, sum, sign]));
                let below = self.m.make(out, ty, with(xb));
                let second = self.m.make(out, ty, Op::Bin(Bin::Add, total, below));
                self.map.insert(i, [V::Inst(i), second]);
            }
            _ => return Err(NOT_KNOWN),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::shader::Shader;

    const BOTH: u32 = 1 | 8;

    /// A compute shader of `group` console threads whose entry block writes its lane's number
    /// to its own dword of group memory, meets the group with a barrier of `mode` and reads
    /// the dword of the lane after it.
    fn through_group_memory(group: u32, mode: u32) -> Shader {
        let mut s = Shader::new(false);
        s.threads = Some([group, 1, 1]);
        s.wave_size = Some(64);
        s.lds_dwords = 128;
        let (b, i32t, void) = (s.entry, s.t.i32, s.t.void);
        let lane = s.op(b, "waveGetLaneIndex", Attr::ReadOnly, i32t, 111, &[]);
        let lds = s.lds();
        let mine = s.m.element(b, lds, lane);
        s.m.store(b, mine, lane);
        let mode = s.m.i32(mode);
        s.op(b, "barrier", Attr::NoDuplicate, void, 80, &[mode]);
        let one = s.m.i32(1);
        let next = s.m.bin(b, Bin::Add, lane, one);
        let theirs = s.m.element(b, lds, next);
        s.m.load(b, theirs);
        s.m.terminate(b, Term::Ret);
        s
    }

    fn entry_ops(s: &Shader) -> Vec<&Op> {
        s.m.blocks[s.entry]
            .body
            .iter()
            .map(|&i| &s.m.insts[i as usize].op)
            .collect()
    }

    fn barrier_modes(s: &Shader) -> Vec<Option<i64>> {
        let barriers = s.m.blocks[s.entry]
            .body
            .iter()
            .filter(|&&i| s.m.dx_code(i) == Some(BARRIER));
        barriers
            .map(|&i| match &s.m.insts[i as usize].op {
                Op::Call(_, args) => s.m.int_value(args[1]),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_group_of_one_console_wave_keeps_its_group_memory_for_each_lane_of_the_pair() {
        let mut s = through_group_memory(64, BOTH);
        s.pair_lanes(BOTH)
            .expect("one console wave with group memory pairs");
        assert_eq!(s.threads, Some([32, 1, 1]));
        assert_eq!(s.wave_size, Some(32));
        let stores: Vec<&Op> = entry_ops(&s)
            .into_iter()
            .filter(|op| matches!(op, Op::Store(..)))
            .collect();
        assert_eq!(stores.len(), 2, "one store for each lane of the pair");
        let [Op::Store(a, _), Op::Store(b, _)] = stores[..] else {
            unreachable!()
        };
        assert_ne!(a, b, "each lane at its own address");
        let loads = entry_ops(&s)
            .into_iter()
            .filter(|op| matches!(op, Op::Load(..)))
            .count();
        assert_eq!(loads, 2, "each lane reads its own address");
    }

    /// The group is one host wave, all of whose threads reach a barrier outside a per-lane
    /// branch together: the barrier keeps its wait, which orders one thread's group memory
    /// writes before another thread's reads, and its fences.
    #[test]
    fn the_barriers_of_a_group_of_one_console_wave_are_kept_as_they_are() {
        for mode in [BOTH, 1, 1 | 2 | 8, 8] {
            let mut s = through_group_memory(64, mode);
            s.pair_lanes(BOTH).expect("pairs");
            assert_eq!(
                barrier_modes(&s),
                vec![Some(i64::from(mode))],
                "mode {mode}"
            );
        }
    }

    /// A module of one console wave whose lanes below 16 run `region` in a per-lane branch
    /// (the block it is given), with 128 dwords of group memory (`lds`) and the lane's number.
    fn per_lane_branch(region: impl FnOnce(&mut Module, usize, V, V)) -> Module {
        let mut m = Module::default();
        let i32t = m.int(32);
        let f_lane = m.dx_func("waveGetLaneIndex", Attr::ReadNone, i32t, &[]);
        let arr = m.array(128, i32t);
        let lds = m.global("lds", arr, GROUP_SPACE);
        let (entry, then_b, join_b) = (m.new_block(), m.new_block(), m.new_block());
        let k_lane = m.i32(WAVE_LANE_INDEX as u32);
        let lane = m.call(entry, V::Func(f_lane), vec![k_lane]);
        let k16 = m.i32(16);
        let cond = m.cmp(entry, pred::IULT, lane, k16);
        m.terminate(entry, Term::CondBr(cond, then_b, join_b));
        region(&mut m, then_b, lds, lane);
        m.terminate(then_b, Term::Br(join_b));
        m.terminate(join_b, Term::Ret);
        m
    }

    /// A group barrier of `mode` in `block`.
    fn barrier(m: &mut Module, block: usize, mode: u32) {
        let (i32t, void) = (m.int(32), m.void());
        let f = m.dx_func("barrier", Attr::NoDuplicate, void, &[i32t]);
        let (code, mode) = (m.i32(BARRIER as u32), m.i32(mode));
        m.call(block, V::Func(f), vec![code, mode]);
    }

    /// A per-lane region runs once for each lane of the thread, so a wait there would be
    /// reached by only the threads whose lanes take the branch. A fence alone waits for
    /// nobody and is carried.
    #[test]
    fn a_barrier_that_waits_inside_a_per_lane_branch_is_refused() {
        for mode in [BOTH, 1] {
            let mut m = per_lane_branch(|m, b, _, _| barrier(m, b, mode));
            assert_eq!(m.pair_lanes(None), Err(WAIT_IN_REGION), "mode {mode}");
        }
        // a mode that is not a constant may wait
        let mut m = per_lane_branch(|m, b, _, lane| {
            let (i32t, void) = (m.int(32), m.void());
            let f = m.dx_func("barrier", Attr::NoDuplicate, void, &[i32t]);
            let code = m.i32(BARRIER as u32);
            m.call(b, V::Func(f), vec![code, lane]);
        });
        assert_eq!(
            m.pair_lanes(None),
            Err(WAIT_IN_REGION),
            "a mode not a constant"
        );
        let mut m = per_lane_branch(|m, b, _, _| barrier(m, b, 8));
        m.pair_lanes(None)
            .expect("a fence in a per-lane branch pairs");
    }

    /// The region runs for the first lane, then for the second: a read after a write in it
    /// would see the second lane's dword before the second lane wrote it, where the console
    /// has every lane write before any reads. Writes alone (the two dwords of one
    /// `ds_write2`), or one atomic, keep the console's order.
    #[test]
    fn a_per_lane_branch_that_reads_and_writes_group_memory_is_refused() {
        let mut m = per_lane_branch(|m, b, lds, lane| {
            let mine = m.element(b, lds, lane);
            m.store(b, mine, lane);
            let one = m.i32(1);
            let next = m.bin(b, Bin::Add, lane, one);
            let theirs = m.element(b, lds, next);
            m.load(b, theirs);
        });
        assert_eq!(m.pair_lanes(None), Err(ORDER_IN_REGION));
        let mut m = per_lane_branch(|m, b, lds, lane| {
            let k64 = m.i32(64);
            let high = m.bin(b, Bin::Add, lane, k64);
            for at in [lane, high] {
                let p = m.element(b, lds, at);
                m.store(b, p, lane);
            }
        });
        m.pair_lanes(None).expect("two writes pair");
        let mut m = per_lane_branch(|m, b, lds, lane| {
            let p = m.element(b, lds, lane);
            m.atomic(b, Rmw::Add, p, lane);
        });
        m.pair_lanes(None).expect("one atomic pairs");
        // a byte of the lane's dword: two atomics whose old values nothing reads
        let mut m = per_lane_branch(|m, b, lds, lane| {
            let p = m.element(b, lds, lane);
            let keep = m.i32(0xFFFF_FF00);
            m.atomic(b, Rmw::And, p, keep);
            m.atomic(b, Rmw::Or, p, lane);
        });
        m.pair_lanes(None)
            .expect("a byte written by two atomics pairs");
        // an atomic's old value written elsewhere reads and writes
        let mut m = per_lane_branch(|m, b, lds, lane| {
            let p = m.element(b, lds, lane);
            let old = m.atomic(b, Rmw::Add, p, lane);
            let k64 = m.i32(64);
            let high = m.bin(b, Bin::Add, lane, k64);
            let q = m.element(b, lds, high);
            m.store(b, q, old);
        });
        assert_eq!(m.pair_lanes(None), Err(ORDER_IN_REGION));
    }

    /// Both lanes of a thread would write one variable of memory other than the group's (a
    /// thread's own). Group memory is the positive control
    /// ([`a_group_of_one_console_wave_keeps_its_group_memory_for_each_lane_of_the_pair`]).
    #[test]
    fn a_write_to_memory_other_than_the_groups_is_refused() {
        let mut m = Module::default();
        let i32t = m.int(32);
        let f_lane = m.dx_func("waveGetLaneIndex", Attr::ReadNone, i32t, &[]);
        let own = m.global("own", i32t, 0);
        let entry = m.new_block();
        let k_lane = m.i32(WAVE_LANE_INDEX as u32);
        let lane = m.call(entry, V::Func(f_lane), vec![k_lane]);
        m.store(entry, own, lane);
        m.terminate(entry, Term::Ret);
        assert_eq!(m.pair_lanes(None), Err(OTHER_MEMORY));
    }

    #[test]
    fn group_memory_in_a_group_of_several_console_waves_is_refused() {
        let mut s = through_group_memory(128, BOTH);
        assert_eq!(
            s.pair_lanes(BOTH),
            Err(
                "lane pairs: not a compute program of whole 64-lane waves, with group memory only in one wave"
            )
        );
        assert_eq!(s.threads, Some([128, 1, 1]), "the shader is left as it was");
    }

    /// A module of a group of several console waves, as [`Module::pair_lanes`] gets it with
    /// the dword its host waves count themselves with (`counter`), and `body` in its entry
    /// block, given that dword's array.
    fn several_waves(body: impl FnOnce(&mut Module, usize, V)) -> Result<(), Why> {
        let mut m = Module::default();
        let i32t = m.int(32);
        let arr = m.array(1, i32t);
        let counter = m.global("lds", arr, GROUP_SPACE);
        let entry = m.new_block();
        body(&mut m, entry, counter);
        m.terminate(entry, Term::Ret);
        m.pair_lanes(Some((counter, 0, BOTH)))
    }

    /// A group of several console waves keeps nothing in group memory but its counter and
    /// waits at no barrier of its own: each refused on its own, with the bare module as the
    /// positive control.
    #[test]
    fn a_group_of_several_console_waves_refuses_each_use_of_group_memory() {
        several_waves(|_, _, _| {}).expect("the bare module pairs");
        let barrier_only = several_waves(|m, b, _| barrier(m, b, BOTH));
        assert_eq!(barrier_only, Err(MEMORY), "a barrier");
        let store_only = several_waves(|m, b, counter| {
            let zero = m.i32(0);
            let p = m.element(b, counter, zero);
            m.store(b, p, zero);
        });
        assert_eq!(store_only, Err(MEMORY), "a store to the counter's dword");
        let other_only = several_waves(|m, _, _| {
            let i32t = m.int(32);
            let arr = m.array(4, i32t);
            m.global("more", arr, GROUP_SPACE);
        });
        assert_eq!(other_only, Err(MEMORY), "other group memory");
    }
}
