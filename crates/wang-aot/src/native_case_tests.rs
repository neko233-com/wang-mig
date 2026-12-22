//! Test-mode edges, asserted independently of process output.
use super::*;
use cranelift_codegen::ir::{ExternalName, Function, Inst, InstructionData, Opcode, ValueDef};

fn lower(source: &str) -> (Function, HashMap<String, FuncId>) {
    let build = crate::tests::in_memory_build(source);
    let entries = select_tests(&build.program, None).unwrap();
    let key = entries[0].0.clone();
    let mut compiler = AotCompiler::new(&build, false, None, entries, false).unwrap();
    let f = compiler.program.functions[&key].clone();
    let (id, sig) = compiler.funcs[&key].clone();
    let mut body = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
    let mut context = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut body, &mut context);
    compiler
        .compile_function_body(&mut builder, &mut FnState::new(), &f, None)
        .unwrap();
    builder.seal_all_blocks();
    builder.finalize(compiler.module.target_config());
    let imports = compiler
        .runtime
        .imports
        .into_iter()
        .filter_map(|entry| entry.bound.map(|id| (entry.name, id)))
        .chain(compiler.funcs.into_iter().map(|(key, (id, _))| (key, id)))
        .collect();
    (body, imports)
}

fn calls(body: &Function, inst: Inst, id: FuncId) -> bool {
    let InstructionData::Call { func_ref, .. } = &body.dfg.insts[inst] else {
        return false;
    };
    let ExternalName::User(name) = &body.dfg.ext_funcs[*func_ref].name else {
        return false;
    };
    body.params.user_named_funcs()[*name].index == id.as_u32()
}

fn destinations(body: &Function, block: Block) -> Vec<Block> {
    let term = body.layout.last_inst(block).unwrap();
    body.dfg.insts[term]
        .branch_destination(&body.dfg.jump_tables, &body.dfg.exception_tables)
        .iter()
        .map(|target| target.block(&body.dfg.value_lists))
        .collect()
}

#[test]
fn native_source_label_clears_helper_location_on_numeric_failure() {
    let (body, imports) = lower(r#"
        @Test fn divide() {
            let values:List<int64> = List.New();
            values.Push(0);
            let x = values.Get(0);
            Io.Println(ToString(10 / x));
        }
    "#);
    let mut traps = 0;
    for block in body.layout.blocks() {
        let mut cleared = false;
        for inst in body.layout.block_insts(block) {
            if calls(&body, inst, imports["wang_set_loc"]) {
                let args = body.dfg.inst_args(inst);
                cleared = args.len() == 2 && args.iter().all(|&value| {
                    let ValueDef::Result(origin, _) = body.dfg.value_def(value) else {
                        return false;
                    };
                    matches!(body.dfg.insts[origin], InstructionData::UnaryImm { imm, .. }
                        if imm.bits() == 0)
                });
            }
            if calls(&body, inst, imports["wang_fail"]) {
                assert!(cleared, "numeric trap retained a helper location: {body}");
                traps += 1;
            }
        }
    }
    assert!(traps > 0, "numeric trap not lowered: {body}");
}

#[test]
fn rejected_float_window_has_no_control_flow_to_the_simd_store() {
    let (body, imports) = lower(
        r#"
        @Test fn bad() {
            let data = Bytes.New(17);
            Simd.StoreFloat32(data, 2, Simd.Float32x4(1.0, 2.0, 3.0, 4.0));
        }
    "#,
    );
    let blocks: Vec<_> = body.layout.blocks().collect();
    let writes = |b| {
        body.layout
            .block_insts(b)
            .any(|i| body.dfg.insts[i].opcode() == Opcode::Store)
    };
    assert_eq!(
        blocks.iter().filter(|&&b| writes(b)).count(),
        1,
        "expected a real store on the valid path"
    );
    let failure = blocks
        .iter()
        .copied()
        .find(|&b| {
            body.layout
                .block_insts(b)
                .any(|i| calls(&body, i, imports["wang_fail"]))
        })
        .unwrap();
    let mut reachable = HashSet::new();
    let mut queue = vec![failure];
    while let Some(block) = queue.pop() {
        if reachable.insert(block) {
            assert!(!writes(block), "rejected SIMD window reaches a store");
            queue.extend(destinations(&body, block));
        }
    }
    assert!(reachable
        .iter()
        .any(|&b| body.layout.block_insts(b).any(|i| calls(
            &body,
            i,
            imports["wang_test_failure_pending"]
        ))));
}

fn ownership_op(body: &Function, own: FuncId, inst: Inst) -> Option<i64> {
    if !calls(body, inst, own) {
        return None;
    }
    let ValueDef::Result(value, _) = body.dfg.value_def(body.dfg.inst_args(inst)[0]) else {
        return None;
    };
    match body.dfg.insts[value] {
        InstructionData::UnaryImm {
            opcode: Opcode::Iconst,
            imm,
        } => Some(imm.bits()),
        _ => None,
    }
}

#[test]
fn direct_strong_observers_use_the_same_owners_on_success_and_checked_exit() {
    for invocation in [
        "observe(saved.Clone(), saved, tick(), Rc.New(3))",
        "saved.Clone().observe(saved, tick(), Rc.New(3))",
    ] {
        // Healthy calls only: inspect both edges of each generated recovery
        // check without making the Wang program fail.
        let (body, ids) = lower(&format!(
            r#"
            var visits: int32 = 0;
            fn tick() -> int32 {{ visits += 1; return visits; }}
            fn observe(a: Arc<int32>, b: Arc<int32>, n: int32, c: Rc<int32>) -> int32 {{
                return a.Get() + b.Get() + n + c.Get();
            }}
            @Test fn caller() {{
                let saved: Arc<int32> = Arc.New(7);
                let total = {invocation};
            }}
            "#
        ));
        let op = |i| ownership_op(&body, ids["wang_ownership"], i);
        let arg = |i: Inst, n: usize| body.dfg.resolve_aliases(body.dfg.inst_args(i)[n]);
        let mut block = body.layout.blocks().next().unwrap();
        let mut visited = HashSet::new();
        let mut live = Vec::new();
        let mut events = Vec::new();
        let mut tick = None;
        let mut observed = false;
        loop {
            assert!(visited.insert(block));
            let mut staged = None;
            let mut poll = false;
            for i in body.layout.block_insts(block) {
                if let Some(code) = op(i) {
                    events.push(code);
                    match code {
                        220 | 221 => {
                            if code == 221 {
                                assert_eq!(arg(i, 1), live[0]);
                            }
                            live.push(body.dfg.inst_results(i)[0]);
                        }
                        222 => assert_eq!(Some(arg(i, 1)), live.pop()),
                        _ => panic!("unexpected ownership operation {code}"),
                    }
                } else if calls(&body, i, ids["m0::tick"]) {
                    assert!(tick.replace(body.dfg.inst_results(i)[0]).is_none());
                    staged = Some(2); // lexical owner and completed first clone
                } else if calls(&body, i, ids["m0::observe"]) {
                    assert!(!observed);
                    observed = true;
                    assert_eq!(live.len(), 3);
                    assert_eq!(
                        [arg(i, 0), arg(i, 1), arg(i, 2), arg(i, 3)],
                        [live[1], live[0], tick.unwrap(), live[2]]
                    );
                    staged = Some(1); // normal call cleanup leaves only saved
                } else if calls(&body, i, ids["wang_test_failure_pending"]) {
                    assert!(!poll);
                    if let Some(count) = staged {
                        assert_eq!(live.len(), count);
                    }
                    poll = true;
                }
            }
            let next = destinations(&body, block);
            if next.is_empty() {
                assert!(staged.is_none() && !poll);
                let last = body.layout.last_inst(block).unwrap();
                assert_eq!(body.dfg.insts[last].opcode(), Opcode::Return);
                break;
            }
            assert!(poll && next.len() == 2);
            if let Some(count) = staged {
                assert_eq!(live.len(), count);
                let failure = next[0];
                let mut expected = live.iter().rev();
                for i in body.layout.block_insts(failure) {
                    if body.dfg.insts[i].opcode() == Opcode::Call {
                        assert_eq!(op(i), Some(222));
                        assert_eq!(Some(arg(i, 1)), expected.next().copied());
                    }
                }
                assert!(expected.next().is_none());
                let exit = destinations(&body, failure);
                assert_eq!(exit.len(), 1);
                assert!(body
                    .layout
                    .block_insts(exit[0])
                    .all(|i| body.dfg.insts[i].opcode() != Opcode::Call));
                let last = body.layout.last_inst(exit[0]).unwrap();
                assert_eq!(body.dfg.insts[last].opcode(), Opcode::Return);
            }
            block = next[1];
        }
        assert!(observed && live.is_empty());
        assert_eq!(events, [220, 221, 220, 222, 222, 222]);
    }
}

#[test]
fn failed_case_releases_only_the_initialized_owner() {
    let (body, imports) = lower(
        r#"
        @Test fn bad() {
            let value: int64 = 11;
            let before: Arc<int64> = Arc.New(value);
            Assert(false);
            let after: Arc<int64> = Arc.New(value);
        }
    "#,
    );
    let own_op = |inst| ownership_op(&body, imports["wang_ownership"], inst);
    let allocated: Vec<_> = body
        .layout
        .blocks()
        .flat_map(|b| body.layout.block_insts(b))
        .filter(|&i| own_op(i) == Some(220))
        .collect();
    assert_eq!(allocated.len(), 2);
    let fail = body
        .layout
        .blocks()
        .find(|&b| {
            body.layout
                .block_insts(b)
                .any(|i| calls(&body, i, imports["wang_fail"]))
        })
        .unwrap();
    let check = destinations(&body, fail)[0];
    assert!(body.layout.block_insts(check).any(|i| calls(
        &body,
        i,
        imports["wang_test_failure_pending"]
    )));
    let release = destinations(&body, check)[0];
    let drops: Vec<_> = body
        .layout
        .block_insts(release)
        .filter(|&i| own_op(i) == Some(222))
        .collect();
    assert_eq!(drops.len(), 1);
    let released = body.dfg.resolve_aliases(body.dfg.inst_args(drops[0])[1]);
    assert_eq!(released, body.dfg.inst_results(allocated[0])[0]);
    let exit = destinations(&body, release)[0];
    assert_eq!(
        body.dfg.insts[body.layout.last_inst(exit).unwrap()].opcode(),
        Opcode::Return
    );
}

#[test]
fn owned_record_failure_releases_current_locals_only() {
    // Inspect a real test-function CFG, never run the failing image.
    let (body, imports) = lower(
        r#"
        struct pair { n: uint32; link: Arc<int64>; }
        @Test fn bad() {
            var x = new pair { n: 1, link: Arc.New(4000000000) };
            let saved = x;
            x = new pair { n: 2, link: Arc.New(5000000000) };
            Assert(false);
        }
        "#,
    );
    let op = |i| ownership_op(&body, imports["wang_ownership"], i);
    let instructions: Vec<_> = body
        .layout
        .blocks()
        .flat_map(|b| body.layout.block_insts(b))
        .collect();
    let allocated: Vec<_> = instructions
        .iter()
        .copied()
        .filter(|&i| op(i) == Some(220))
        .map(|i| body.dfg.inst_results(i)[0])
        .collect();
    assert_eq!(allocated.len(), 2);
    // Trace through extractlane, extends and shifts back to the allocation.
    // Distinguish the two strong owners even when both paths drop two locals.
    let root = |i| {
        let mut todo = vec![body.dfg.inst_args(i)[1]];
        let mut seen = HashSet::new();
        let mut owners = HashSet::new();
        while let Some(value) = todo.pop() {
            let value = body.dfg.resolve_aliases(value);
            if !seen.insert(value) {
                continue;
            }
            if allocated.contains(&value) {
                owners.insert(value);
                continue;
            }
            if let ValueDef::Result(inst, _) = body.dfg.value_def(value) {
                todo.extend_from_slice(body.dfg.inst_args(inst));
            }
        }
        assert_eq!(owners.len(), 1);
        *owners.iter().next().unwrap()
    };
    let drops = |b| {
        body.layout
            .block_insts(b)
            .filter(|&i| op(i) == Some(222))
            .map(root)
            .collect::<Vec<_>>()
    };
    let retained: Vec<_> = instructions
        .iter()
        .copied()
        .filter(|&i| op(i) == Some(221))
        .map(root)
        .collect();
    assert_eq!(retained, [allocated[0]]);
    let creation_edges = |value| {
        let block = body
            .layout
            .blocks()
            .find(|&b| {
                body.layout
                    .block_insts(b)
                    .any(|i| op(i) == Some(220) && body.dfg.inst_results(i)[0] == value)
            })
            .unwrap();
        assert!(body.layout.block_insts(block).any(|i| calls(
            &body,
            i,
            imports["wang_test_failure_pending"]
        )));
        let edges = destinations(&body, block);
        assert_eq!(edges.len(), 2);
        edges
    };
    let first = creation_edges(allocated[0]);
    let second = creation_edges(allocated[1]);
    // No binding before creation. Until the second allocation succeeds
    // both x and saved own the first allocation; neither owns the second.
    assert!(drops(first[0]).is_empty());
    assert_eq!(drops(second[0]), [allocated[0], allocated[0]]);
    assert_eq!(destinations(&body, second[0]), [first[0]]);
    let failure = body
        .layout
        .blocks()
        .find(|&b| {
            body.layout
                .block_insts(b)
                .any(|i| calls(&body, i, imports["wang_fail"]))
        })
        .unwrap();
    let poll = destinations(&body, failure)[0];
    assert!(body.layout.block_insts(poll).any(|i| calls(
        &body,
        i,
        imports["wang_test_failure_pending"]
    )));
    let edges = destinations(&body, poll);
    assert_eq!(edges.len(), 2);
    // The earlier release must have consumed old x while saved still kept it
    // alive. On both final edges reverse order is saved, then current x.
    let overwrite = second[1];
    assert!(destinations(&body, overwrite).contains(&failure));
    assert_eq!(drops(overwrite), [allocated[0]]);
    assert_eq!(destinations(&body, edges[0]), [first[0]]);
    for terminal in [first[0], edges[1]] {
        let end = body.layout.last_inst(terminal).unwrap();
        assert_eq!(body.dfg.insts[end].opcode(), Opcode::Return);
    }
    for edge in edges {
        assert_eq!(drops(edge), [allocated[0], allocated[1]]);
    }
}

#[test]
fn standalone_image_never_imports_test_polling_or_setup() {
    let build = crate::tests::in_memory_build("fn fail() { Assert(false); } fn main() { fail(); }");
    let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
    let (bytes, _, _) = compiler.compile().unwrap();
    let prefix = b"wang_test_";
    assert!(!bytes.windows(prefix.len()).any(|s| s == prefix));
}

#[test]
fn paired_owners_roll_back_only_acquired_members_before_the_old_destination() {
    // Examine actual test-mode CFG edges. Never run a failing native image.
    let (body, imports) = lower(
        r#"
        struct pair { left: Arc<int64>; right: Arc<int64>; }
        fn stopHere() -> int64 { Assert(false); return 7000000000; }
        @Test fn interrupted() {
            var x = new pair { right: Arc.New(5000000000), left: Arc.New(4000000000) };
            let saved = x;
            x = new pair { right: Arc.New(stopHere()), left: Arc.New(6000000000) };
        }
        "#,
    );
    let op = |i| ownership_op(&body, imports["wang_ownership"], i);
    let instructions: Vec<_> = body.layout.blocks()
        .flat_map(|b| body.layout.block_insts(b))
        .collect();
    let allocations: Vec<_> = instructions.iter().copied()
        .filter(|&i| op(i) == Some(220)).collect();
    assert_eq!(allocations.len(), 4);
    let values: Vec<_> = allocations.iter().map(|&i| body.dfg.inst_results(i)[0]).collect();

    // Both allocations occur in the same vector. Walking every insertlane
    // operand would confuse them: follow *only* the lane that was extracted.
    let origin = |inst: Inst| {
        let mut todo = vec![body.dfg.inst_args(inst)[1]];
        let mut seen = HashSet::new();
        let mut roots = HashSet::new();
        while let Some(v) = todo.pop() {
            let v = body.dfg.resolve_aliases(v);
            if !seen.insert(v) {
                continue;
            }
            if let Some(index) = values.iter().position(|&x| x == v) {
                roots.insert(index);
                continue;
            }
            let ValueDef::Result(i, _) = body.dfg.value_def(v) else { continue };
            if let InstructionData::BinaryImm8 { opcode: Opcode::Extractlane, arg, imm } =
                body.dfg.insts[i]
            {
                let mut vector = arg;
                loop {
                    let ValueDef::Result(write, _) =
                        body.dfg.value_def(body.dfg.resolve_aliases(vector))
                    else { panic!("missing initialized owner lane") };
                    let InstructionData::TernaryImm8 {
                        opcode: Opcode::Insertlane, args, imm: lane,
                    } = body.dfg.insts[write] else { panic!("unproved owner lane") };
                    if lane == imm {
                        todo.push(args[1]);
                        break;
                    }
                    vector = args[0];
                }
            } else {
                todo.extend_from_slice(body.dfg.inst_args(i));
            }
        }
        assert_eq!(roots.len(), 1, "released the wrong pair of words");
        *roots.iter().next().unwrap()
    };
    let drops = |b| body.layout.block_insts(b)
        .filter(|&i| op(i) == Some(222)).map(&origin).collect::<Vec<_>>();
    let edges = |inst: Inst| {
        let block = body.layout.blocks()
            .find(|&b| body.layout.block_insts(b).any(|i| i == inst)).unwrap();
        assert!(body.layout.block_insts(block)
            .any(|i| calls(&body, i, imports["wang_test_failure_pending"])));
        let next = destinations(&body, block);
        assert_eq!(next.len(), 2);
        next
    };
    let retains: Vec<_> = instructions.iter().copied()
        .filter(|&i| op(i) == Some(221)).map(&origin).collect();
    assert_eq!(retains, [0, 1]);
    let exit = edges(allocations[0])[0];
    assert!(drops(exit).is_empty());
    assert_eq!(body.dfg.insts[body.layout.last_inst(exit).unwrap()].opcode(), Opcode::Return);
    let failed = |i| {
        let release = edges(i)[0];
        assert_eq!(destinations(&body, release), [exit]);
        drops(release)
    };
    // Construction: the first member is the only live prefix.
    assert_eq!(failed(allocations[1]), [0]);
    // Replacement: saved and x still point at the original two cells.
    assert_eq!(failed(allocations[2]), [1, 0, 1, 0]);
    let stop = instructions.iter().copied()
        .find(|&i| calls(&body, i, imports["m0::stopHere"])).unwrap();
    assert_eq!(failed(stop), [2, 1, 0, 1, 0]);
    assert_eq!(failed(allocations[3]), [2, 1, 0, 1, 0]);
    // Success: release outgoing x, then saved, then the two *new* x fields.
    assert_eq!(drops(edges(allocations[3])[1]), [1, 0, 1, 0, 3, 2]);
}

#[test]
fn discarded_and_interpolated_text_releases_fresh_native_values_once() {
    let (body, imports) = lower(r#"
        @Test fn dispose_text() {
            let keeper = "borrowed";
            keeper;
            "discard";
            "left" + keeper;
            "prefix{keeper + keeper}";
            "{keeper + keeper}";
            AssertEq(keeper, "borrowed");
        }
    "#);
    let instructions: Vec<_> = body.layout.blocks()
        .flat_map(|block| body.layout.block_insts(block))
        .collect();
    let extract = |symbol: &str| instructions.iter().copied()
        .filter(|&inst| calls(&body, inst, imports[symbol])).collect::<Vec<_>>();
    let makes = extract("wang_str_new");
    let frees = extract("wang_rt_free_str");
    let resolves = |value| body.dfg.resolve_aliases(value);
    let count_frees = |value| frees.iter()
        .filter(|&&inst| resolves(body.dfg.inst_args(inst)[0]) == resolves(value)).count();

    // The original keeper is borrowed on every use, including the last
    // assertion. Other materializations before that assertion are fresh.
    assert_eq!(count_frees(body.dfg.inst_results(makes[0])[0]), 0);
    for &inst in &makes[1..4] {
        assert_eq!(count_frees(body.dfg.inst_results(inst)[0]), 1, "{body}");
    }
    let concatenations = extract("wang_str_concat_imm");
    assert_eq!(concatenations.len(), 4, "{body}");
    for inst in concatenations {
        assert_eq!(count_frees(body.dfg.inst_results(inst)[0]), 1, "{body}");
    }
}

#[test]
fn materialized_text_cleanup_is_exact_on_recoverable_native_failure_and_fallthrough() {
    let (body, imports) = lower(r#"
        fn rhs(fail: bool) -> string {
            Assert(!fail);
            return "right";
        }
        @Test fn release_text() {
            let borrowed = "keeper";
            let keeper_alias = borrowed;
            "prefix{rhs(true)}";
            "left" + rhs(true);
            "compare" == rhs(true);
            borrowed + rhs(true);
        }
    "#);
    let instructions: Vec<_> = body.layout.blocks()
        .flat_map(|block| body.layout.block_insts(block))
        .collect();
    let called = |symbol: &str| instructions.iter().copied()
        .filter(|&inst| calls(&body, inst, imports[symbol])).collect::<Vec<_>>();
    let makes = called("wang_str_new");
    let sites = called("m0::rhs");
    let frees = called("wang_rt_free_str");
    assert_eq!(makes.len(), 4, "{body}");
    assert_eq!(sites.len(), 4, "{body}");

    let resolves = |value| body.dfg.resolve_aliases(value);
    let matching_frees = |value| frees.iter().copied()
        .filter(|&inst| resolves(body.dfg.inst_args(inst)[0]) == resolves(value))
        .collect::<Vec<_>>();
    for (&make, &site) in makes[1..].iter().zip(&sites[..3]) {
        let block = body.layout.inst_block(site).unwrap();
        assert_eq!(body.layout.inst_block(make), Some(block), "{body}");
        let instructions: Vec<_> = body.layout.block_insts(block).collect();
        let make_at = instructions.iter().position(|&i| i == make).unwrap();
        let call_at = instructions.iter().position(|&i| i == site).unwrap();
        assert!(make_at < call_at, "{body}");
        assert!(instructions[call_at + 1..].iter()
            .any(|&i| calls(&body, i, imports["wang_test_failure_pending"])), "{body}");
        let edges = destinations(&body, block);
        let [failure, normal] = edges.as_slice() else { panic!("{body}"); };
        let free_blocks: Vec<_> = matching_frees(body.dfg.inst_results(make)[0])
            .into_iter().map(|i| body.layout.inst_block(i).unwrap()).collect();
        assert_eq!(free_blocks.len(), 2, "{body}");
        assert!(free_blocks.contains(failure) && free_blocks.contains(normal), "{body}");
    }
    assert!(matching_frees(body.dfg.inst_results(makes[0])[0]).is_empty(), "{body}");
}

#[test]
fn string_queries_release_only_the_owned_receiver_on_checked_rhs_failure() {
    for (method, symbol) in [
        ("Contains", "wang_str_contains"),
        ("StartsWith", "wang_str_starts"),
        ("EndsWith", "wang_str_ends"),
        ("IndexOf", "wang_str_index_of"),
    ] {
        let (body, imports) = lower(&format!(r#"
            fn rhs(fail: bool) -> string {{
                Assert(!fail);
                return "right";
            }}
            @Test fn release_receiver() {{
                let borrowed = "keeper";
                let keeper_alias = borrowed;
                "owned".{method}(rhs(true));
                borrowed.{method}(rhs(true));
                "direct".{method}("needle");
            }}
        "#));
        let called = |name: &str| body.layout.blocks()
            .flat_map(|b| body.layout.block_insts(b))
            .filter(|&i| calls(&body, i, imports[name])).collect::<Vec<_>>();
        let makes = called("wang_str_new");
        let sites = called("m0::rhs");
        let queries = called(symbol);
        let frees = called("wang_rt_free_str");
        let [borrowed, owned, direct, needle] = makes.as_slice() else { panic!("{body}"); };
        let [checked, borrowed_rhs] = sites.as_slice() else { panic!("{body}"); };
        let [normal_query, borrowed_query, direct_query] = queries.as_slice() else { panic!("{body}"); };
        let result = |inst| body.dfg.resolve_aliases(body.dfg.inst_results(inst)[0]);
        let arguments = |inst| body.dfg.inst_args(inst).iter().copied()
            .map(|v| body.dfg.resolve_aliases(v)).collect::<Vec<_>>();
        let frees_of = |value| frees.iter().copied()
            .filter(|&inst| arguments(inst) == [value]).collect::<Vec<_>>();
        let block = |inst| body.layout.inst_block(inst).unwrap();
        let before = |first, second| {
            assert_eq!(block(first), block(second), "{body}");
            let ordered: Vec<_> = body.layout.block_insts(block(first)).collect();
            let earlier = ordered.iter().position(|&i| i == first).unwrap();
            let later = ordered.iter().position(|&i| i == second).unwrap();
            assert!(earlier < later, "{body}");
        };

        // The checked RHS sees the already materialized receiver. Its
        // failure successor frees exactly that receiver and skips the query.
        before(*owned, *checked);
        let edges = destinations(&body, block(*checked));
        let [failure, normal] = edges.as_slice() else { panic!("{body}"); };
        assert!(body.layout.block_insts(block(*checked))
            .any(|i| calls(&body, i, imports["wang_test_failure_pending"])), "{body}");
        assert_eq!(block(*normal_query), *normal, "{body}");
        assert!(!body.layout.block_insts(*failure).any(|i| calls(&body, i, imports[symbol])), "{body}");
        let exit = destinations(&body, *failure);
        let [exit] = exit.as_slice() else { panic!("{body}"); };
        let terminal = body.layout.last_inst(*exit).unwrap();
        assert_eq!(body.dfg.insts[terminal].opcode(), Opcode::Return, "{body}");
        assert_eq!(arguments(*normal_query), [result(*owned), result(*checked)], "{body}");
        let owned_frees = frees_of(result(*owned));
        let [a, b] = owned_frees.as_slice() else { panic!("{body}"); };
        let normal_free = match (block(*a), block(*b)) {
            (x, y) if x == *failure && y == *normal => *b,
            (x, y) if x == *normal && y == *failure => *a,
            _ => panic!("{body}"),
        };
        before(*normal_query, normal_free);

        // A borrowed receiver is never released by either edge. A plain
        // successful query releases both materialized arguments after use.
        assert_eq!(arguments(*borrowed_query), [result(*borrowed), result(*borrowed_rhs)], "{body}");
        assert!(frees_of(result(*borrowed)).is_empty(), "{body}");
        assert_eq!(arguments(*direct_query), [result(*direct), result(*needle)], "{body}");
        for inst in [*direct, *needle] {
            let direct_frees = frees_of(result(inst));
            let [free] = direct_frees.as_slice() else { panic!("{body}"); };
            before(*direct_query, *free);
        }
        assert_eq!(frees.len(), 4, "{body}");
    }
}

#[test]
fn optional_reference_identity_casts_keep_exact_native_ownership() {
    let (body, imports) = lower(r#"
        @Test fn release_option_casts() {
            let owner: Rc<int64> = Rc.New(17);
            let weak = owner.Downgrade();
            let original = weak.Upgrade();
            original as Option<rc<int64>>;
            (weak.Upgrade() as Option<rc<int64>>) as Option<rc<int64>>;
            let alias = original as Option<rc<int64>>;
            let adopted = weak.Upgrade() as Option<rc<int64>>;
        }
    "#);
    let operations = body.layout.blocks().flat_map(|block| body.layout.block_insts(block))
        .filter_map(|inst| ownership_op(&body, imports["wang_ownership"], inst).map(|op| (op, inst)))
        .collect::<Vec<_>>();
    let sites = |op| operations.iter().filter(|&&(value, _)| value == op)
        .map(|&(_, inst)| inst).collect::<Vec<_>>();
    let result = |inst| body.dfg.resolve_aliases(body.dfg.inst_results(inst)[0]);
    let input = |inst| body.dfg.resolve_aliases(body.dfg.inst_args(inst)[1]);
    let block = |inst| body.layout.inst_block(inst).unwrap();

    let upgrades = sites(225);
    let [original, discarded, adopted] = upgrades.as_slice() else { panic!("{body}"); };
    let borrowed_slot = result(*original);
    let retained = sites(221);
    let [retained] = retained.as_slice() else { panic!("{body}"); };
    assert_eq!(input(*retained), borrowed_slot, "{body}");
    let releases = sites(222);
    let drops_of = |value| releases.iter().copied().filter(|&i| input(i) == value).collect::<Vec<_>>();

    // Reading and discarding a borrowed cast before the next Upgrade
    // must neither retain nor destroy the existing owner.
    let before_discarded = body.layout.block_insts(block(*discarded))
        .take_while(|&i| i != *discarded).collect::<Vec<_>>();
    assert!(!before_discarded.iter().any(|&i|
        matches!(ownership_op(&body, imports["wang_ownership"], i), Some(221 | 222))
            && input(i) == borrowed_slot), "{body}");

    // A fresh nested result gets one discharge before the later retain.
    let discarded_drops = drops_of(result(*discarded));
    let [discarded_drop] = discarded_drops.as_slice() else { panic!("{body}"); };
    assert_eq!(block(*discarded_drop), block(*retained), "{body}");
    assert!(body.layout.block_insts(block(*retained)).take_while(|&i| i != *retained)
        .any(|i| i == *discarded_drop), "{body}");

    // The adopted fresh result is not retained, and the final success
    // block retires that result, then the alias, then the original.
    let adopted_drops = drops_of(result(*adopted));
    let [adopted_drop] = adopted_drops.as_slice() else { panic!("{body}"); };
    let final_block = block(*adopted_drop);
    let releases_on_success = body.layout.block_insts(final_block)
        .filter(|&i| ownership_op(&body, imports["wang_ownership"], i) == Some(222))
        .map(input).collect::<Vec<_>>();
    let [adopted_slot, alias_slot, original_slot, _owner_slot] = releases_on_success.as_slice()
        else { panic!("{body}"); };
    assert_eq!([*adopted_slot, *alias_slot, *original_slot],
        [result(*adopted), result(*retained), borrowed_slot], "{body}");
}

#[test]
fn io_read_line_lowers_to_stdin_runtime_import() {
    let (_body, imports) = lower(
        r#"
        @Test fn read() {
            let line = Io.ReadLine();
            Io.Println(line);
        }
    "#,
    );
    assert!(
        imports.contains_key("wang_read_line"),
        "Io.ReadLine must dispatch to the stdin runtime import"
    );
}
