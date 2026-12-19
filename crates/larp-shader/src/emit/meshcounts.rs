//! A mesh program's own counts in place of the declared maxima
//! (`LARP_MESH_EXACT`, `super::super::meshexact`): the lowering's side.
//!
//! - [`Lower::mesh_counts_at`] runs at the exit of the plan's block D, which
//!   every lane runs once before any export: with `1` it makes the count
//!   call and the culls there; with `report` / `verify` thread 0 of the group
//!   adds the counts to the report buffer.
//! - The exports read the counts there ([`Lower::mesh_check_vertex`],
//!   [`Lower::mesh_check_primitive`] and the guards in `export` /
//!   `emit_indices`).
//! - [`settled`] tallies each program by class and, in verify, lowers the
//!   exact form as well and compares the two.

use super::super::bitcode::{Attr, Bin, Cast, Term, V, pred};
use super::super::meshexact::{self, MeshExact, Shape};
use super::super::shader::{MESH_REPORT_BUCKETS, MESH_REPORT_DWORDS, flags, mesh_report_cell as cell};
use super::{Lower, Lowered, Parts, Why};

impl Lower<'_> {
    /// Whether the count call and the culls wait for the plan's block
    /// (`LARP_MESH_EXACT=1` and a plan that holds). First drops a plan whose
    /// block lies behind a branch a stripped form left out, or not every
    /// lane runs.
    pub(super) fn mesh_exact_live(&mut self) -> bool {
        if let Some(plan) = self.mesh_plan {
            let why = if self.inner.get(plan.block).copied().flatten().is_some() {
                Some("gone region")
            } else if !self.all_lanes(plan.block) {
                Some("not every lane")
            } else {
                None
            };
            if let Some(why) = why {
                self.mesh_plan = None;
                self.mesh_class = Some(why);
            }
        }
        self.mesh_mode == MeshExact::Live && self.mesh_plan.is_some()
    }

    /// The count call was made in DXIL block `block`.
    pub(super) fn mesh_counted(&mut self, block: usize) {
        self.mesh_call = Some(block);
        self.mesh_shape.count_calls += 1;
    }

    /// An output write was made in the current block: 0 a vertex output, 1 a
    /// primitive output, 2 indices.
    pub(super) fn mesh_wrote(&mut self, kind: u8) {
        self.mesh_writes.push(self.cur);
        match kind {
            0 => self.mesh_shape.vertex_stores += 1,
            1 => self.mesh_shape.primitive_stores += 1,
            _ => self.mesh_shape.index_writes += 1,
        }
    }

    /// At the exit of the plan's block (the current block): the program's
    /// own counts, clamped to the declared maxima, and what the mode does
    /// with them.
    pub(super) fn mesh_counts_at(&mut self) -> Result<(), Why> {
        let Some(plan) = self.mesh_plan else { return Ok(()) };
        let mesh = self.s.mesh.ok_or("mesh counts outside a mesh program")?;
        let counts = match (self.i32_of(plan.vertices), self.i32_of(plan.primitives)) {
            (Ok(v), Ok(p)) => Some((v, p)),
            _ => None,
        };
        let Some((vr, pr)) = counts else {
            // No value to take: the maxima, as without the switch (the call here
            // with mode 1, where the entry block has none).
            self.mesh_plan = None;
            self.mesh_class = Some("count value missing");
            if self.mesh_mode == MeshExact::Live {
                let void = self.s.t.void;
                let (v, p) = (self.s.m.i32(mesh.max_vertices), self.s.m.i32(mesh.max_primitives));
                let c = self.cur;
                self.s.op(c, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[v, p]);
                self.mesh_counted(c);
                self.mesh_pre_cull(mesh, p, false);
            } else if self.mesh_mode.counts() {
                self.mesh_fallback_group();
            }
            return Ok(());
        };
        let c = self.cur;
        let (mv, mp) = (self.s.m.i32(mesh.max_vertices), self.s.m.i32(mesh.max_primitives));
        let v_in = self.s.m.cmp(c, pred::IULT, vr, mv);
        let v = self.s.m.select(c, v_in, vr, mv);
        let p_in = self.s.m.cmp(c, pred::IULT, pr, mp);
        let p = self.s.m.select(c, p_in, pr, mp);
        self.mesh_counts = Some((v, p));
        match self.mesh_mode {
            MeshExact::Live => {
                let void = self.s.t.void;
                self.s.op(c, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[v, p]);
                self.mesh_counted(c);
                // the culls of the primitives below the count, before any lane exports its own
                self.mesh_pre_cull(mesh, p, true);
            }
            MeshExact::Report | MeshExact::Verify => {
                let verify = self.mesh_mode == MeshExact::Verify;
                let flat = self.mesh_thread();
                let z = self.s.m.i32(0);
                let first = self.s.m.cmp(self.cur, pred::EQ, flat, z);
                let at = self.begin_guarded(Some(first));
                let one = self.s.m.i32(1);
                self.mesh_add(cell::GROUPS, one);
                self.mesh_add(cell::VERTICES, v);
                self.mesh_add(cell::VERTICES_DECLARED, mv);
                self.mesh_add(cell::PRIMITIVES, p);
                self.mesh_add(cell::PRIMITIVES_DECLARED, mp);
                if verify {
                    let c = self.cur;
                    let ov = self.s.m.cmp(c, pred::IUGT, vr, mv);
                    let opr = self.s.m.cmp(c, pred::IUGT, pr, mp);
                    let over = self.s.m.bin(c, Bin::Or, ov, opr);
                    let over = self.s.m.cast(c, Cast::ZExt, over, self.s.t.i32);
                    self.mesh_add(cell::OVER_MAX, over);
                }
                self.end_guarded(at, &[]);
                if verify {
                    // the counts the same in every lane of each host wave
                    let (c, i1t) = (self.cur, self.s.t.i1);
                    let ev = self.s.op(c, "waveActiveAllEqual.i32", Attr::NoUnwind, i1t, 115, &[vr]);
                    let ep = self.s.op(c, "waveActiveAllEqual.i32", Attr::NoUnwind, i1t, 115, &[pr]);
                    let fl = self.s.op(c, "waveIsFirstLane", Attr::NoUnwind, i1t, 110, &[]);
                    self.s.flags |= flags::WAVE_OPS;
                    let t = self.s.m.bool(true);
                    let eq = self.s.m.bin(c, Bin::And, ev, ep);
                    let ne = self.s.m.bin(c, Bin::Xor, eq, t);
                    let bad = self.s.m.bin(c, Bin::And, ne, fl);
                    self.mesh_add_if(bad, cell::UNEQUAL);
                }
            }
            MeshExact::Off => {}
        }
        Ok(())
    }

    /// Report / verify, a program without a plan: thread 0 counts its group.
    pub(super) fn mesh_fallback_group(&mut self) {
        let flat = self.mesh_thread();
        let z = self.s.m.i32(0);
        let first = self.s.m.cmp(self.cur, pred::EQ, flat, z);
        self.mesh_add_if(first, cell::FALLBACK_GROUPS);
    }

    /// Verify, at a lane's position export (inside its guard): counted if
    /// the lane is at or past the vertex count.
    pub(super) fn mesh_check_vertex(&mut self, flat: V) {
        let Some((v, _)) = self.mesh_counts else { return };
        if self.mesh_mode != MeshExact::Verify {
            return;
        }
        let past = self.s.m.cmp(self.cur, pred::IUGE, flat, v);
        self.mesh_add_if(past, cell::CUT_VERTICES);
    }

    /// At a lane's primitive export (inside its guard), `culled` today's cull
    /// and `indices` the corners: with `1` the cull also of a primitive
    /// naming a vertex at or past the vertex count; with verify, counted
    /// where such a primitive or one of a lane at or past the primitive
    /// count is not culled. The cull to use.
    pub(super) fn mesh_check_primitive(&mut self, flat: V, culled: V, indices: [V; 3]) -> V {
        let Some((v, p)) = self.mesh_counts else { return culled };
        if !matches!(self.mesh_mode, MeshExact::Live | MeshExact::Verify) {
            return culled;
        }
        let c = self.cur;
        let mut past = self.s.m.cmp(c, pred::IUGE, indices[0], v);
        for &i in &indices[1..] {
            let k = self.s.m.cmp(c, pred::IUGE, i, v);
            past = self.s.m.bin(c, Bin::Or, past, k);
        }
        if self.mesh_mode == MeshExact::Live {
            return self.s.m.bin(c, Bin::Or, culled, past);
        }
        let t = self.s.m.bool(true);
        let live = self.s.m.bin(c, Bin::Xor, culled, t);
        let cut_indices = self.s.m.bin(c, Bin::And, live, past);
        let beyond = self.s.m.cmp(c, pred::IUGE, flat, p);
        let cut_primitive = self.s.m.bin(c, Bin::And, live, beyond);
        self.mesh_add_if(cut_indices, cell::CUT_INDICES);
        self.mesh_add_if(cut_primitive, cell::CUT_PRIMITIVES);
        culled
    }

    /// The report buffer's handle and this group's bucket's first byte,
    /// made once in the entry block.
    fn mesh_report_at(&mut self) -> (V, V) {
        if let Some(r) = self.mesh_report {
            return r;
        }
        let e = self.s.entry;
        let h = self.s.mesh_report_handle(e);
        let super::Val::I32(group) = self.compute_id("groupId.i32", 94, 0) else {
            unreachable!("a group id is a value")
        };
        let mask = self.s.m.i32(MESH_REPORT_BUCKETS - 1);
        let bucket = self.s.m.bin(e, Bin::And, group, mask);
        let bytes = self.s.m.i32(MESH_REPORT_DWORDS * 4);
        let base = self.s.m.bin(e, Bin::Mul, bucket, bytes);
        self.mesh_report = Some((h, base));
        (h, base)
    }

    /// Adds `value` to cell `cell` of this group's bucket, in the current block.
    fn mesh_add(&mut self, cell: u32, value: V) {
        let (h, base) = self.mesh_report_at();
        let c = self.cur;
        let i32t = self.s.t.i32;
        let off = self.s.m.i32(cell * 4);
        let at = self.s.m.bin(c, Bin::Add, base, off);
        let (add, iu) = (self.s.m.i32(0), self.s.m.undef(i32t));
        self.s.op(c, "atomicBinOp.i32", Attr::NoUnwind, i32t, 78, &[h, add, at, iu, iu, value]);
    }

    /// Adds 1 to cell `cell` where `cond` holds.
    fn mesh_add_if(&mut self, cond: V, cell: u32) {
        let at = self.begin_guarded(Some(cond));
        let one = self.s.m.i32(1);
        self.mesh_add(cell, one);
        self.end_guarded(at, &[]);
    }

    /// Verify (the switch, whatever mode this lowering runs in): what
    /// [`settled`] compares. `None` for every other program or mode.
    pub(super) fn mesh_shape_now(&self) -> Option<Shape> {
        let mesh = self.s.mesh?;
        if self.mesh_class.is_none() || meshexact::mesh_exact_setting().0 != MeshExact::Verify {
            return None;
        }
        let mut shape = self.mesh_shape.clone();
        shape.outputs = self.s.outputs.clone();
        shape.prims = self.s.prims.clone();
        shape.max = (mesh.max_vertices, mesh.max_primitives);
        shape.wave = self.s.wave_size;
        shape.dominated = self.mesh_call.is_some_and(|call| {
            let succ: Vec<Vec<usize>> = (0..self.s.m.block_count())
                .map(|b| match self.s.m.term(b) {
                    Some(Term::Br(t)) => vec![t],
                    Some(Term::CondBr(_, t, f)) => vec![t, f],
                    _ => Vec::new(),
                })
                .collect();
            meshexact::dominates_all(&succ, self.s.entry, call, &self.mesh_writes)
        });
        Some(shape)
    }
}

/// A mesh program lowered with the switch set (not verify's second
/// lowering): counted by class; in verify, with a plan, its exact form
/// lowered too and compared (`shape_mismatch` when they differ: other
/// outputs, maxima, wave size, a count call other than one, other numbers
/// of output writes, or an exact call that does not dominate every write;
/// or the exact form not lowered at all).
pub(super) fn settled(parts: &Parts, l: &Lowered) {
    let Some(class) = l.mesh_class else { return };
    meshexact::tally(class);
    if meshexact::mesh_exact() != MeshExact::Verify || class != "exact" {
        return;
    }
    let Some(mine) = &l.mesh_shape else { return };
    let other = meshexact::with_mode(MeshExact::Live, || super::lower(parts));
    let same = match other {
        Ok(o) => o.mesh_class == Some("exact") && o.mesh_shape.as_ref().is_some_and(|s| alike(mine, s)),
        Err(_) => false,
    };
    meshexact::tally_shape(same, crate::emit::by_hash::current_hash());
}

/// The maxima form `a` and the exact form `b` of one program agree.
fn alike(a: &Shape, b: &Shape) -> bool {
    a.count_calls == 1
        && b.count_calls == 1
        && a.vertex_stores == b.vertex_stores
        && a.primitive_stores == b.primitive_stores
        && a.index_writes == b.index_writes
        && a.outputs == b.outputs
        && a.prims == b.prims
        && a.max == b.max
        && a.wave == b.wave
        && b.dominated
}

// Regression coverage for hodenbaer's #1505 at bbc4959765855a2c1938f800e5d4c37eae6aa3af.
#[cfg(all(test, panic = "unwind"))]
mod worker_unwind {
    use super::{MeshExact, meshexact};
    use std::panic::{catch_unwind, panic_any};

    #[test]
    fn failed_exact_lowering_restores_verify_then_releases_the_override() {
        assert!(!meshexact::forced());
        meshexact::with_mode(MeshExact::Verify, || {
            let failed = catch_unwind(|| {
                meshexact::with_mode(MeshExact::Live, || panic_any(meshexact::mesh_exact()))
            })
            .unwrap_err();
            assert_eq!(failed.downcast_ref(), Some(&MeshExact::Live));
            assert!(meshexact::forced());
            assert_eq!(meshexact::mesh_exact(), MeshExact::Verify);
        });
        assert!(!meshexact::forced());

        let failed = catch_unwind(|| {
            meshexact::with_mode(MeshExact::Verify, || panic_any(meshexact::forced()))
        })
        .unwrap_err();
        assert_eq!(failed.downcast_ref(), Some(&true));
        assert!(!meshexact::forced());
    }
}
