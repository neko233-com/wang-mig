use wang_core::driver::build_sources;
use wang_core::ownership::{self, E_BORROW_ESCAPE, E_BORROW_WRITE};

fn issues(source: &str) -> Vec<(String, String)> {
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    ownership::check(&project).into_iter().map(|issue| {
        let span = issue.span.unwrap();
        let file = issue.file.unwrap();
        (issue.code.unwrap(), file.text[span.start as usize..span.end as usize].to_owned())
    }).collect()
}

#[test]
fn map_and_set_snapshots_do_not_let_borrowed_views_escape() {
    let cases = [
        ("Map<int32,memview>", "input.Values().Get(0)"),
        ("ReadOnlyMap<memview,int32>", "input.Keys().Get(0)"),
        ("Set<memview>", "input.Values().Get(0)"),
        ("ReadOnlySet<memview>", "input.Values().Get(0)"),
    ];
    for (kind, projection) in cases {
        let source = format!("fn leak(input: {kind}) -> memview {{ return {projection}; }} fn main() {{}}");
        assert_eq!(issues(&source), [(E_BORROW_ESCAPE.to_owned(), projection.to_owned())], "{source}");
    }

    let erased = r#"
fn leak(input: ReadOnlyMap<int32,memview>) -> any {
    let alias: any = input.Values();
    return alias;
}
fn main() {}
"#;
    assert_eq!(issues(erased), [(E_BORROW_ESCAPE.to_owned(), "alias".to_owned())]);
}

#[test]
fn fresh_array_shell_is_writable_but_the_projected_view_is_not() {
    let source = r#"
fn check(input: ReadOnlyMap<int32,memview>) {
    let snapshots = input.Values();
    let original = snapshots.Get(0);
    let alias = original.Sub(0, 1);
    let owned = b"x";
    snapshots.Set(0, owned.View());
    alias.Set(0, 1);
}
fn main() {
    let owned = b"a";
    let input: Map<int32,memview> = Map.New();
    input.Set(1, owned.View());
    let read_only: ReadOnlyMap<int32,memview> = input;
    check(read_only);
}
"#;
    assert_eq!(issues(source), [(E_BORROW_WRITE.to_owned(), "alias".to_owned())]);
}

#[test]
fn scalar_snapshots_and_user_methods_do_not_acquire_a_borrow() {
    // No execution entry: in library mode the analyzer covers all own code.
    let source = r#"
class Owner {
    fn Values() -> [memview] {
        let own = b"x";
        return [own.View()];
    }
}
fn scalar_values(input: ReadOnlyMap<int32,int32>) -> [int32] {
    let snapshot = input.Values();
    snapshot.Set(0, 7);
    return snapshot;
}
fn scalar_keys(input: Map<int32,memview>) -> [int32] {
    let snapshot = input.Keys();
    snapshot.Set(0, 7);
    return snapshot;
}
fn scalar_set(input: ReadOnlySet<int32>) -> [int32] {
    let snapshot = input.Values();
    snapshot.Set(0, 7);
    return snapshot;
}
fn named_values(input: Owner) -> [memview] {
    let snapshot = input.Values();
    let view = snapshot.Get(0);
    view.Set(0, 7);
    return snapshot;
}
"#;
    assert!(issues(source).is_empty());
}

const KEEP_VIEW: &str = "fn keep(view: memview) -> bool { return view.Len() > 0; }";

#[test]
fn first_and_where_do_not_export_borrowed_sequence_elements() {
    for (kind, result, expression) in [
        ("List<memview>", "memview", "input.First()"),
        ("[memview]", "any", "input.First(keep)"),
        ("ReadOnlyList<memview>", "any", "input.Where(keep)"),
        ("List<memview>", "memview", "input.Where(keep).First()"),
    ] {
        let source = format!(
            "{KEEP_VIEW}\nfn leak(input: {kind}) -> {result} {{ return {expression}; }}"
        );
        assert_eq!(
            issues(&source),
            [(E_BORROW_ESCAPE.to_owned(), expression.to_owned())],
            "{source}"
        );
    }
}

#[test]
fn where_keeps_a_writable_list_shell_but_its_selected_view_read_only() {
    // Library scope intentionally reaches every local function.
    let source = format!(r#"
{KEEP_VIEW}
fn inspect(input: List<memview>) {{
    let selected = input.Where(keep);
    let alias = selected.First().Sub(0, 1);
    let owned = b"x";
    selected.Set(0, owned.View());
    alias.Set(0, 1);
}}
"#);
    assert_eq!(issues(&source), [(E_BORROW_WRITE.to_owned(), "alias".to_owned())]);
}

#[test]
fn sequence_scalar_copies_and_user_first_where_keep_existing_behavior() {
    let source = r#"
fn positive(value: int32) -> bool { return value > 0; }
fn scalar(input: List<int32>) -> any { return input.First(); }
fn scalar_filter(input: [int32]) -> [int32] {
    let items = input.Where(positive);
    items.Set(0, 9);
    return items;
}
let owned_first = b"a";
let owned_where = b"b";
class Owner {
    fn First() -> memview {
        return owned_first.View();
    }
    fn Where() -> [memview] {
        return [owned_where.View()];
    }
}
fn owned(input: Owner) -> [memview] {
    let first = input.First();
    first.Set(0, 7);
    let selected = input.Where();
    return selected;
}
"#;
    assert!(issues(source).is_empty());
}


const OWNED_SHELL_BORROWED_READ: &str = include_str!("../../../tests/fixtures/OwnedShellBorrowedRead.wang");

#[test]
fn removing_stored_views_preserves_borrowed_return_and_write_provenance() {
    for (parameter, setup) in [
        ("view: memview", "let shell: [memview] = [view];"),
        ("views: List<memview>", "let shell = views.Where(keep);"),
    ] {
        for operation in ["shell.Pop()", "shell.Remove(0)"] {
            let source = format!(
                "{KEEP_VIEW}\nfn leak({parameter}) -> memview {{ {setup} return {operation}; }}"
            );
            assert_eq!(issues(&source), [(E_BORROW_ESCAPE.to_owned(), operation.to_owned())]);
            let source = format!(
                "{KEEP_VIEW}\nfn leak({parameter}) -> any {{ {setup} let erased: any = {operation}; return erased; }}"
            );
            assert_eq!(issues(&source), [(E_BORROW_ESCAPE.to_owned(), "erased".to_owned())]);

            let source = format!(
                "{KEEP_VIEW}\nfn mutate({parameter}) {{ {setup} let alias = {operation}.Sub(0, 1); alias.Set(0, 7); }}"
            );
            // The extraction changes the owned shell; only the projected
            // alias write is illegal, not the Pop/Remove call on the shell.
            assert_eq!(issues(&source), [(E_BORROW_WRITE.to_owned(), "alias".to_owned())]);
        }
    }
}

#[test]
fn writable_shell_removal_scalar_copies_and_user_methods_remain_allowed() {
    use wang_core::{BufferHost, Vm};
    let program = build_sources("main.wang", &[("main.wang".into(), OWNED_SHELL_BORROWED_READ.into())]).unwrap();
    let errors = ownership::check(&program);
    assert!(errors.is_empty(), "{errors:?}");
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "155\n65\n90\n");

    let controls = r#"
fn keep_positive(value: int32) -> bool { return value > 0; }
fn scalar_pop(values: List<int32>) -> any {
    let shell = values.Where(keep_positive);
    return shell.Pop();
}
fn scalar_remove(values: [int32]) -> any {
    let shell: [int32] = [values.Get(0)];
    return shell.Remove(0);
}
fn owned_view() -> memview {
    let source = b"x";
    let shell = [source.View()];
    return shell.Pop();
}
class Owner {
    fn Pop() -> memview { return owned_view(); }
    fn Remove(index: int32) -> memview { return owned_view(); }
}
fn user_methods(input: Owner) -> memview {
    let selected = input.Pop();
    selected.Set(0, 7);
    return input.Remove(0);
}
"#;
    assert!(issues(controls).is_empty());
}

#[test]
fn fifo_and_map_projection_keep_the_borrowed_storage_after_removal() {
    for (storage, expression, removes) in [
        ("Queue<memview>", "input.Peek()", false),
        ("Queue<memview>", "input.Pop()", true),
        ("Queue<memview>", "input.Dequeue()", true),
        ("Map<int32, memview>", "input.Get(0)", false),
        ("Map<int32, memview>", "input.Remove(0)", true),
    ] {
        // Library scope covers the borrowed receiver check. Default source
        // check succeeds; inspection neither loads nor runs the Wang code.
        let escaped = format!("fn extract(input: {storage}) -> any {{             let result: any = {expression}; return result; }}");
        let mut expected = Vec::new();
        if removes {
            expected.push((E_BORROW_WRITE.to_owned(), "input".to_owned()));
        }
        expected.push((E_BORROW_ESCAPE.to_owned(), "result".to_owned()));
        assert_eq!(issues(&escaped), expected, "{escaped}");

        let write = format!("fn extract(input: {storage}) {{             let view = {expression}.Sub(0, 1); view.Set(0, 1); }}");
        let mut expected = Vec::new();
        if removes {
            expected.push((E_BORROW_WRITE.to_owned(), "input".to_owned()));
        }
        expected.push((E_BORROW_WRITE.to_owned(), "view".to_owned()));
        assert_eq!(issues(&write), expected, "{write}");
    }
}

#[test]
fn stored_projection_keeps_owned_shell_and_scalar_copy_controls() {
    let source = r#"
fn scalar(queue: Queue<int32>, map: ReadOnlyMap<int32, int32>) -> any {
    let item: any = queue.Peek();
    let number: any = map.Get(0);
    return number;
}
fn owned() -> memview {
    let owner = b"x";
    let queue: Queue<memview> = Queue.New();
    queue.Push(owner.View());
    let map: Map<int32, memview> = Map.New();
    map.Set(1, queue.Dequeue());
    return map.Remove(1);
}
class SameSpelling {
    fn Dequeue() -> memview { return owned(); }
    fn Remove(key: int32) -> memview { return owned(); }
}
fn user(receiver: SameSpelling) -> memview {
    let value = receiver.Dequeue();
    value.Set(0, 1);
    return receiver.Remove(1);
}
"#;
    assert!(issues(source).is_empty());
}
