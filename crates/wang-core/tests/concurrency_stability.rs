#![cfg(not(target_arch = "wasm32"))]

// Each lane owns its VM on one thread. Both VMs share only the immutable
// checked program. Phase barriers prevent one lane from racing a whole round
// ahead and hiding a mistakenly process-global capability or entry variable.
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};
use wang_core::{driver::build_sources, BufferHost, CheckedProject, Value, Vm};

const ROUNDS: i64 = 100;
const SOURCE: &str = r#"
import fs;
var marker: int = -1;
var mutex_id: int64 = 0;
var cond_id: int64 = 0;

fn configure(tag: int, read_only: bool) {
    if (mutex_id == 0) {
        mutex_id = Json.AsI64(Json.Get(Sys.SyncMutexNew(), "value"));
        cond_id = Json.AsI64(Json.Get(Sys.SyncCondNew(), "value"));
    }
    marker = tag;
    fs.revoke("all");
    if (read_only) { fs.grant("read"); }
}

@Synchronized
fn report_access(ch: Channel<int>, tag: int) {
    let caps = fs.caps();
    marker = -77;
    if (caps.Len() == 0) {
        let result = fs.read_text_result("wang-isolation-missing-file");
        if (Json.AsString(Json.Get(result, "kind")) == "PermissionDenied") {
            ch.Send(tag);
            return;
        }
    } else if (caps.Len() == 1 && caps.Get(0) == "read") {
        ch.Send(tag + 1);
        return;
    }
    ch.Send(-1);
}

fn emit(ch: Channel<int>, tag: int) {
    ch.Send(tag);
    ch.Send(tag + 1);
}

fn produce(tag: int) {
    let ch: Channel<int> = Channel.Create(2);
    let a: Task = Task.Launch(emit, ch, tag);
    let b: Task = Task.Launch(emit, ch, tag + 2);
    let c: Task = Task.Launch(emit, ch, tag + 4);
    let d: Task = Task.Launch(emit, ch, tag + 6);
    var next = [0, 0, 0, 0];
    for i in 0..8 {
        let event = ch.Receive() - tag;
        Assert(event >= 0 && event < 8);
        let stream = event / 2;
        AssertEq(next[stream], event % 2);
        next[stream] = next[stream] + 1;
    }
    for j in 0..4 { AssertEq(next[j], 2); }
    Assert(a.Join() && b.Join() && c.Join() && d.Join());
    AssertEq(ch.Len(), 0);
    ch.Close();
}

fn block_send(ready: Channel<int>, full: Channel<int>) {
    ready.Send(1);
    full.Send(42);
}

fn block_recv(ready: Channel<int>, empty: Channel<int>) {
    ready.Send(2);
    empty.Receive();
}

fn interrupt() {
    let ready: Channel<int> = Channel.Create(2);
    let full: Channel<int> = Channel.Create(1);
    Assert(full.TrySend(41));
    Assert(!full.TrySend(42));
    let send: Task = Task.Launch(block_send, ready, full);
    AssertEq(ready.Receive(), 1);
    Assert(send.Cancel());
    Assert(!send.Join() && send.IsCancelled() && send.IsDone());
    full.Close();
    Assert(full.IsClosed() && !full.TrySend(43));
    AssertEq(full.Receive(), 41);
    AssertEq(full.ReceiveOr(-1), -1);

    let empty: Channel<int> = Channel.Create(1);
    let token = Cancel.Token();
    let first: Task = Task.LaunchWith(token, block_recv, ready, empty);
    AssertEq(ready.Receive(), 2);
    // The second task can still be queued on a single-core host.
    let second: Task = Task.LaunchWith(token, block_recv, ready, empty);
    token.Cancel();
    Assert(!first.Join() && !second.Join());
    Assert(token.IsCancelled() && first.IsCancelled() && second.IsCancelled());
    empty.Close();
    ready.Close();
}

fn exercise(tag: int, read_only: bool) {
    let access: Channel<int> = Channel.Create(1);
    let job: Task = Task.Launch(report_access, access, tag);
    Assert(job.Join() && job.IsCompleted());
    if (read_only) {
        AssertEq(access.ReceiveOr(-1), tag + 1);
        AssertEq(fs.caps().Get(0), "read");
    } else {
        AssertEq(access.ReceiveOr(-1), tag);
        AssertEq(fs.caps().Len(), 0);
    }
    access.Close();
    interrupt();
    produce(tag);
    Assert(Json.AsBool(Json.Get(Sys.SyncMutexLock(mutex_id, 1000), "value")));
    let timeout = Sys.SyncCondWait(cond_id, mutex_id, 1);
    Assert(Json.AsBool(Json.Get(timeout, "ok")));
    Assert(!Json.AsBool(Json.Get(timeout, "value")));
    Assert(!Json.AsBool(Json.Get(Sys.SyncMutexLock(mutex_id, 0), "value")));
    Sys.SyncMutexUnlock(mutex_id);
    AssertEq(marker, tag);
    Io.Println("{marker}");
}

fn closed_send() {
    let ch: Channel<int> = Channel.Create(1);
    ch.Close();
    ch.Send(1);
}

fn closed_recv() {
    let ch: Channel<int> = Channel.Create(1);
    ch.Close();
    ch.Receive();
}

fn main() {}
"#;

fn lane(
    program: Arc<CheckedProject>,
    id: i64,
    commands: mpsc::Receiver<(i64, &'static str)>,
    completed: mpsc::Sender<(i64, &'static str)>,
) {
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program.clone(), false).unwrap();
    for (round, phase) in commands {
        let tag = (2 * round + id) * 10;
        let args = vec![Value::Int(tag), Value::Bool((round + id) % 2 == 0)];
        if let Err(errors) = vm.run_function(program.entry, phase, args) {
            panic!(
                "VM {id} round {round} {phase}: {}",
                wang_core::render_diagnostics(&errors)
            );
        }
        if phase == "exercise" {
            assert_eq!(vm.host().take_out(), format!("{tag}\n"));
            assert!(vm.host().take_err().is_empty());
            for (name, reason) in [
                ("closed_send", "closed for send"),
                ("closed_recv", "closed for receive"),
            ] {
                let errors = vm
                    .run_function(program.entry, name, vec![])
                    .err()
                    .expect(name);
                assert!(
                    errors.iter().any(|e| e.message.contains(reason)),
                    "{errors:?}"
                );
            }
        }
        completed.send((round, phase)).unwrap();
    }
}

#[test]
fn concurrent_dispatch_cancellation_closure_and_vm_grants_are_isolated() {
    let program = build_sources("main.wang", &[("main.wang".into(), SOURCE.into())])
        .unwrap_or_else(|errors| panic!("{}", wang_core::render_diagnostics(&errors)));
    let lanes = [0, 1].map(|id| {
        let (tx, commands) = mpsc::channel();
        let (completed, rx) = mpsc::channel();
        let project = program.clone();
        let worker = thread::spawn(move || lane(project, id, commands, completed));
        (tx, rx, worker)
    });
    let started = Instant::now();
    for round in 0..ROUNDS {
        for phase in ["configure", "exercise"] {
            for (send, _, _) in &lanes {
                send.send((round, phase)).unwrap();
            }
            for (id, (_, result, _)) in lanes.iter().enumerate() {
                let actual = result
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap_or_else(|err| panic!("VM {id} round {round} {phase}: {err}"));
                assert_eq!(actual, (round, phase));
            }
        }
    }
    for (sender, _, worker) in lanes {
        drop(sender);
        worker.join().unwrap();
    }
    println!(
        "VM lanes=2 rounds={ROUNDS} ordered events={} elapsed={:?}",
        ROUNDS * 16,
        started.elapsed()
    );
}
