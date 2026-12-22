use std::sync::Arc;
use wang_core::{driver::build_sources, BufferHost, CheckedProject, Diagnostic, Vm};

const CODE: &str = "E_CHANNEL_PAYLOAD_TYPE";
const DIRECT: &str = r#"
fn inject<T>(channel: Channel<bool>, value: T) {
    channel.Send(value);
}

fn main() {
    let channel: Channel<bool> = Channel.Create(1);
    inject(channel, 7);
    Io.Println(channel.ReceiveOr(false));
}
"#;

fn checked(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn rejects_at(source: &str, operand: &str) {
    let issues = checked(source).expect_err(source);
    let issue = issues
        .iter()
        .find(|d| d.code.as_deref() == Some(CODE))
        .unwrap_or_else(|| panic!("{source}\n{issues:?}"));
    let span = issue.span.expect("channel send error has an operand span");
    assert_eq!(&source[span.start as usize..span.end as usize], operand);
    assert!(issue.message.contains("concrete payload type"), "{issue:?}");
}

#[test]
fn concrete_channel_cannot_receive_an_unresolved_generic_write() {
    let issues = checked(DIRECT).unwrap_err();
    let rendered = wang_core::render_diagnostics(&issues);
    assert!(
        rendered.contains("cannot prove channel send payload is `bool`")
            && rendered.contains("main.wang"),
        "{rendered}",
    );
    rejects_at(DIRECT, "value");
    for method in ["Send", "SendBlocking", "TrySend"] {
        let source =
            format!("fn inject<T>(ch: Channel<bool>, payload: T) {{ ch.{method}(payload); }}");
        rejects_at(&source, "payload");
    }
}

#[test]
fn match_helper_and_containers_cannot_hide_the_unresolved_payload() {
    for source in [
        "fn send<T>(ch:Channel<bool>, item:T, flag:bool) { ch.Send(match(flag) { true => false, false => item }); }",
        "fn pass(item:bool)->bool { return item; } fn send<T>(ch:Channel<bool>, item:T) { ch.Send(pass(item)); }",
        "fn send<T>(ch:Channel<[bool]>, item:T) { ch.TrySend([item]); }",
        "fn send<T>(ch:Channel<[bool]>, item:[T]) { ch.Send(item); }",
        "fn send<T>(ch:Channel<T>, item:T) { ch.Send(item); }",
        "fn send<T,U>(ch:Channel<T>, item:U) { ch.Send(item); }",
    ] {
        rejects_at(source, "item");
    }
    for source in [
        "fn send(ch:Channel<[bool]>) { ch.Send([]); ch.TrySend([true, false]); }",
        "fn send(ch:Channel<List<bool>>) { ch.Send([]); ch.TrySend([true, false]); }",
        "fn send<T>(ch:Channel<bool>, unused:T) { ch.TrySend(false); }",
    ] {
        assert!(checked(source).is_ok(), "{source}");
    }
}

#[test]
fn proven_payloads_and_intentional_vm_erasure_remain_available() {
    let source = include_str!("../../../tests/ChannelCheckedIngress.test.wang");
    let project = checked(source).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "concrete channel sends passed\n");

    let dynamic = r#"
fn inject<T>(channel: Channel<any>, value: T) { channel.Send(value); }
fn main() {
    let channel: Channel<any> = Channel.Create(1);
    inject(channel, 7);
    Io.Println(channel.TryReceive());
}
"#;
    vm.load(checked(dynamic).unwrap(), false).unwrap();
    vm.run().unwrap();
    assert_eq!(vm.host().take_out(), "7\n");
}

#[test]
fn channel_snapshots_keep_list_and_array_tags_without_aliasing_the_sender() {
    let source = r#"
fn main() {
    let numbers: List<int32> = List.New();
    numbers.Push(7);
    let typed: Channel<List<int32>> = Channel.Create(1);
    Assert(typed.TrySend(numbers));
    numbers.Set(0, 42);
    let received = typed.Receive();
    AssertEq(Reflect.TypeOf(received), "list");
    AssertEq(received.Get(0), 7);
    received.Set(0, 13);
    AssertEq(numbers.Get(0), 42);

    let erased: Channel<any> = Channel.Create(2);
    let fixed: [int32] = [9];
    Assert(erased.TrySend(numbers));
    Assert(erased.TrySend(fixed));
    let opaque_list = erased.Receive();
    let opaque_array = erased.Receive();
    AssertEq(Reflect.TypeOf(opaque_list), "list");
    AssertEq(Reflect.TypeOf(opaque_array), "array");
    Io.Println("channel sequence tags and ownership passed");
}
"#;
    let mut vm = Vm::new(BufferHost::new());
    vm.load(checked(source).unwrap(), false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "channel sequence tags and ownership passed\n");
}
