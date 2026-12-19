//! Radeon driver branch workarounds. Adapted from iceboerg00/larp-amd 5414ec2
//! and LeagueRaINi's larp-amd #1026, via VGLALALA/vodka-rdna 6b35050 and 1d86ea3.
//! Plain-condition rewriting runs across AMD shaders generally (silverspell03 #3969);
//! `Skinning` keeps its per-program scope and leaves NVIDIA and WARP on their usual
//! control flow.

use super::{Module, Op, Term, V, pred};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum AmdBranches {
    Off,
    Plain,
    Skinning,
}

impl AmdBranches {
    pub(super) fn for_shader(amd: bool, hash: u64) -> Self {
        match (amd, hash) {
            (true, 0xdd24ff46af3ae6ee) => Self::Skinning,
            // AMD RDNA (`amdxc64.dll`) can miscompile `br i1 (xor i1 c, true)`
            // across the shadow classifier and terrain tessellation chunk-eval compute
            // permutations; rewrite plain negated branch conditions for all AMD shaders
            // while keeping NVIDIA and WARP untouched.
            (true, _) => Self::Plain,
            (false, _) => Self::Off,
        }
    }
}

impl Module {
    /// The shadow classifier loses direct light on an RX 7800 XT when a
    /// branch consumes `xor i1 c, true`. Keep the edges and phi predecessors
    /// identical by exchanging the destinations once per negation.
    pub(super) fn branch_on_plain_conditions(&mut self) -> bool {
        let mut changed = false;
        for b in 0..self.blocks.len() {
            let Some(Term::CondBr(mut c, mut t, mut f)) = self.blocks[b].term else {
                continue;
            };
            if t == f {
                continue;
            }
            // Unreachable blocks can contain cyclic definitions.
            for _ in 0..64 {
                let Some(inner) = self.bool_not(c) else { break };
                c = inner;
                std::mem::swap(&mut t, &mut f);
                changed = true;
            }
            self.blocks[b].term = Some(Term::CondBr(c, t, f));
        }
        changed
    }

    // Adapted from hodenbaer's #1489 (44b30536). Keep the existing AMD and shader gates.
    /// RDNA 3 can take the wrong side of a repeated count test after a
    /// record search (LeagueRaINi, larp-amd#1026, VGLALALA, vodka#1162).
    /// A record other than -1 proves the first search ran. Fold only the
    /// repeated branch. Keeping the skip edge into the join is important:
    /// otherwise REUSE can share a handle from inside the divergent search
    /// loop with code after it, losing lanes on some compilers.
    pub(super) fn fold_ped_search(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let compare = |test: V, k: u32| {
            let V::Inst(i) = test else { return None };
            let Op::Cmp(op, a, b) = self.insts[i as usize].op else {
                return None;
            };
            if !matches!(op, pred::EQ | pred::NE) {
                return None;
            }
            let constant = Some((32, u64::from(k)));
            if self.int_k(a) == constant {
                Some((b, op == pred::EQ))
            } else if self.int_k(b) == constant {
                Some((a, op == pred::EQ))
            } else {
                None
            }
        };
        for &join in &tree.order {
            let Some(Term::CondBr(test, yes, no)) = self.blocks[join].term else {
                continue;
            };
            let Some((V::Inst(phi), equal)) = compare(test, u32::MAX) else {
                continue;
            };
            let found = if equal { no } else { yes };
            if yes == no
                || found == 0
                || tree.preds[found][..] != [join]
                || !self.blocks[join].phis.contains(&phi)
            {
                continue;
            }
            let Op::Phi(incoming) = &self.insts[phi as usize].op else {
                continue;
            };
            let missing = |v| self.int_k(v) == Some((32, u64::from(u32::MAX)));
            if !incoming.iter().any(|&(v, _)| missing(v))
                || incoming.len() != tree.preds[join].len()
                || incoming
                    .iter()
                    .any(|&(_, from)| !tree.preds[join].contains(&from))
                || tree.preds[join]
                    .iter()
                    .any(|p| !incoming.iter().any(|(_, from)| from == p))
            {
                continue;
            }
            // Every incoming edge that could give a record must be on the
            // non-empty side of the same count test. Search its dominators.
            let Some(mut arm) = incoming
                .iter()
                .filter_map(|&(v, from)| (!missing(v)).then_some(from))
                .reduce(|a, b| tree.common(a, b))
            else {
                continue;
            };
            while arm != 0 {
                if let [first] = tree.preds[arm][..]
                    && Self::dominates(&tree.idom, first, join)
                    && !Self::dominates(&tree.idom, arm, join)
                    && let Some(Term::CondBr(c, t, f)) = self.blocks[first].term
                    && t != f
                    && let Some((V::Inst(_), empty)) = compare(c, 0)
                    && arm == (if empty { f } else { t })
                    && let Some((again, t, f)) =
                        tree.order.iter().find_map(|&b| match self.blocks[b].term {
                            Some(Term::CondBr(test, t, f))
                                if test == c && t != f && Self::dominates(&tree.idom, found, b) =>
                            {
                                Some((b, t, f))
                            }
                            _ => None,
                        })
                {
                    let known = self.bool(!empty);
                    self.blocks[again].term = Some(Term::CondBr(known, t, f));
                    return true;
                }
                arm = tree.idom[arm];
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DEAD, FACTS, FOLD};
    use super::*;
    use crate::emit::bitcode::{Attr, Bin};

    /// The shape of dd24ff46af3ae6ee's two record searches, cut down: `count == 0` skips
    /// the first search with "not found" (-1), the join of that with what it found is asked
    /// whether it is -1, and the "found" side tests `count == 0` again (or, without
    /// `second_on_same_test`, another value). Returns the module and the blocks (skip, body,
    /// work, exit).
    fn searches(second_on_same_test: bool) -> (Module, [usize; 4]) {
        let mut m = Module::default();
        let i32t = m.int(32);
        let tid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let tid_fn = m.function("dx.op.threadId.i32", tid_ty, Some(Attr::ReadNone), false);
        let void_ty = m.void();
        let barrier_ty = m.func_ty(void_ty, vec![i32t, i32t]);
        let barrier_fn = m.function("dx.op.barrier", barrier_ty, Some(Attr::NoUnwind), false);
        let [entry, skip, search, join, body, skip2, work, exit] = [(); 8].map(|_| m.new_block());
        let (op_tid, op_bar, zero, one, seven, none) = (
            m.i32(93),
            m.i32(80),
            m.i32(0),
            m.i32(1),
            m.i32(7),
            m.i32(u32::MAX),
        );
        let count = m.call(entry, tid_fn, vec![op_tid, zero]);
        let empty = m.cmp(entry, pred::EQ, count, zero);
        m.terminate(entry, Term::CondBr(empty, skip, search));
        m.terminate(skip, Term::Br(join));
        let found = m.bin(search, Bin::Add, count, one);
        m.terminate(search, Term::Br(join));
        let record = m.phi(join, i32t);
        m.set_phi(record, vec![(none, skip), (found, search)]);
        let some = m.cmp(join, pred::NE, none, record);
        m.terminate(join, Term::CondBr(some, body, exit));
        let again = if second_on_same_test {
            empty
        } else {
            m.cmp(body, pred::EQ, count, seven)
        };
        m.bin(body, Bin::Add, record, one);
        m.terminate(body, Term::CondBr(again, skip2, work));
        m.terminate(skip2, Term::Br(exit));
        m.call(work, barrier_fn, vec![op_bar, one]);
        m.terminate(work, Term::Br(exit));
        m.terminate(exit, Term::Ret);
        (m, [skip, body, work, exit])
    }

    /// `searches(second_on_same_test)` optimised as on an AMD host or another.
    fn optimised(second_on_same_test: bool, amd: bool) -> (Module, [usize; 4]) {
        let (mut m, blocks) = searches(second_on_same_test);
        m.optimise_with_branches(
            FOLD | FACTS,
            AmdBranches::for_shader(amd, 0xdd24ff46af3ae6ee),
        );
        (m, blocks)
    }

    #[test]
    fn a_test_made_again_behind_a_not_found_join_is_folded_on_amd() {
        let (m, [skip, body, _, exit]) = optimised(true, true);
        let (orig, _) = searches(true);
        let Some(Term::Br(join)) = orig.blocks[skip].term else {
            unreachable!()
        };
        assert!(
            matches!(m.blocks[skip].term, Some(Term::Br(to)) if to == join),
            "the skip still joins the record search"
        );
        // simplify_cfg merges single-predecessor work into the body. Check
        // that only the found path executes the barrier and then exits.
        let reached = m.reached();
        let barriers: Vec<_> = m
            .blocks
            .iter()
            .enumerate()
            .filter(|(b, _)| reached[*b])
            .flat_map(|(b, block)| block.body.iter().map(move |&i| (b, i)))
            .filter_map(|(b, i)| match m.insts[i as usize].op {
                Op::Call(f, _) if m.funcs[f as usize].name == "dx.op.barrier" => Some(b),
                _ => None,
            })
            .collect();
        assert_eq!(barriers, [body]);
        assert!(matches!(m.blocks[body].term, Some(Term::Br(to)) if to == exit));
    }

    #[test]
    fn other_hosts_keep_the_test_made_again() {
        let (m, [_, body, ..]) = optimised(true, false);
        assert!(matches!(m.blocks[body].term, Some(Term::CondBr(..))));
    }

    #[test]
    fn a_not_found_join_without_a_test_made_again_is_left_alone() {
        let (m, [skip, body, ..]) = optimised(false, true);
        let (unchanged, _) = searches(false);
        assert!(matches!(
            (m.blocks[skip].term, unchanged.blocks[skip].term),
            (Some(Term::Br(a)), Some(Term::Br(b))) if a == b
        ));
        assert!(matches!(m.blocks[body].term, Some(Term::CondBr(..))));
    }

    #[test]
    fn workarounds_are_scoped_to_the_vendor_and_program() {
        use AmdBranches::{Off, Plain, Skinning};
        for (hash, expected) in [
            (0xdd24ff46af3ae6ee, Skinning),
            (0x9991e29feaa26e3e, Plain),
            (0xd4138679ab986ea5, Plain),
            (0x4a61ecb2d9d2b19e, Plain),
            (0, Plain),
        ] {
            assert_eq!(AmdBranches::for_shader(true, hash), expected);
            assert_eq!(AmdBranches::for_shader(false, hash), Off);
        }
    }

    #[test]
    fn plain_branch_walk_stops_after_64_negations() {
        let (mut m, _) = searches(true);
        let Some(Term::CondBr(c, t, f)) = m.term(0) else {
            unreachable!()
        };
        let yes = m.bool(true);
        let first = m.bin(0, Bin::Xor, c, yes);
        let chain = (0..64).fold(first, |v, _| m.bin(0, Bin::Xor, v, yes));
        m.blocks[0].term = Some(Term::CondBr(chain, t, f));
        assert!(m.branch_on_plain_conditions());
        assert!(matches!(m.term(0), Some(Term::CondBr(v, a, b)) if (v, a, b) == (first, t, f)));
        assert!(m.branch_on_plain_conditions());
        assert!(matches!(m.term(0), Some(Term::CondBr(v, a, b)) if (v, a, b) == (c, f, t)));
    }

    #[test]
    fn final_cleanup_normalizes_late_negations_only_for_plain_branches() {
        for mode in [AmdBranches::Plain, AmdBranches::Off] {
            let (mut m, _) = searches(true);
            let Some(Term::CondBr(c, t, f)) = m.term(0) else {
                unreachable!()
            };
            // Model the condition left by a merge after the main loop.
            let yes = m.bool(true);
            let not = m.bin(0, Bin::Xor, c, yes);
            m.blocks[0].term = Some(Term::CondBr(not, t, f));
            m.finish_control_flow(FOLD | DEAD, mode);

            let expected = if mode == AmdBranches::Plain {
                (c, f, t)
            } else {
                (not, t, f)
            };
            assert!(matches!(m.term(0), Some(Term::CondBr(v, a, b)) if (v, a, b) == expected));
            let V::Inst(id) = not else { unreachable!() };
            assert_eq!(m.blocks[0].body.contains(&id), mode == AmdBranches::Off);
        }
    }

    #[test]
    fn classifier_exchanges_targets_and_preserves_the_loop_phi() {
        let mut m = Module::default();
        let [entry, head, end] = [(); 3].map(|_| m.new_block());
        let i1 = m.int(1);
        let cond = m.phi(head, i1);
        let yes = m.bool(true);
        m.terminate(entry, Term::Br(head));
        let not = m.bin(head, Bin::Xor, yes, cond);
        m.set_phi(cond, vec![(yes, entry), (not, head)]);
        m.terminate(head, Term::CondBr(not, head, end));
        m.terminate(end, Term::Ret);
        assert!(m.branch_on_plain_conditions());
        assert!(
            matches!(m.term(head), Some(Term::CondBr(c, t, f)) if (c, t, f) == (cond, end, head))
        );
        assert!(!m.branch_on_plain_conditions());
        let V::Inst(p) = cond else { unreachable!() };
        assert!(
            matches!(&m.insts[p as usize].op, Op::Phi(inc) if inc.as_slice() == [(yes, entry), (not, head)])
        );
    }

    #[test]
    fn an_empty_search_that_can_still_supply_a_record_keeps_the_count_test() {
        let (mut m, [skip, body, ..]) = searches(true);
        let Some(Term::Br(join)) = m.term(skip) else {
            unreachable!()
        };
        let extra = m.new_block();
        let zero = m.i32(0);
        let one = m.i32(1);
        let Op::Phi(ref mut incoming) = m.insts[m.blocks[join].phis[0] as usize].op else {
            unreachable!()
        };
        incoming.push((one, extra));
        let gate = m.cmp(skip, pred::EQ, zero, one);
        m.blocks[skip].term = Some(Term::CondBr(gate, join, extra));
        m.terminate(extra, Term::Br(join));

        let Some(Term::CondBr(before, ..)) = m.term(body) else {
            unreachable!()
        };
        assert!(!m.fold_ped_search());
        assert!(matches!(m.term(body), Some(Term::CondBr(after, ..)) if after == before));
    }

    #[test]
    fn the_fold_preserves_exit_phis_and_join_values_used_after_the_search() {
        let (mut m, [skip, _, _, exit]) = searches(true);
        let Some(Term::Br(join)) = m.term(skip) else {
            unreachable!()
        };
        let i32t = m.int(32);
        let z = m.i32(0);
        let p = m.phi(exit, i32t);
        let tree = m.dominator_tree();
        let expected: Vec<_> = tree.preds[exit].iter().map(|&from| (z, from)).collect();
        m.set_phi(p, expected.clone());
        let record = V::Inst(m.blocks[join].phis[0]);
        let one = m.i32(1);
        let sum = m.bin(exit, Bin::Add, record, one);
        assert!(m.fold_ped_search());
        assert!(matches!(m.term(skip), Some(Term::Br(b)) if b == join));
        let V::Inst(phi) = p else { unreachable!() };
        let Op::Phi(incoming) = &m.insts[phi as usize].op else {
            unreachable!()
        };
        assert_eq!(incoming, &expected);
        let V::Inst(add) = sum else { unreachable!() };
        assert!(matches!(m.insts[add as usize].op, Op::Bin(Bin::Add, v, _) if v == record));
    }
}
