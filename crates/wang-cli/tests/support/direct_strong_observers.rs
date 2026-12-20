//! Separate from the text cases: count only the extra traffic of the hot loop.
use super::{build, memstats, run, support, Scratch, CLI};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

#[test]
fn direct_strong_observers_balance_on_vm_cold_and_native() {
    let scratch = Scratch(support::exclusive_temp_dir("strong-observers"));
    let dir = &scratch.0;
    let cli = Path::new(CLI);
    // Keep all observer definitions, clone checks, traces and branches from
    // the shared fixture. Vary only the number of constructor pairs in main.
    let original = include_str!("../../../../tests/F2DirectStrongTemporaries.test.wang");
    let source = original.replacen(
        "    direct_observers();",
        r#"    direct_observers();
    let args = Os.Args();
    var rounds: int32 = 32;
    if (args.Len() == 1 && args[0] == "64") { rounds = 64; }
    var total: int32 = 0;
    for i in 0..rounds {
        total += read_pair(Arc.New(7), Rc.New(2), 1);
        total += Arc.New(7).WithOffset(Rc.New(2), 1);
    }
    AssertEq(total, 16 * rounds);
    Io.Println(rounds);"#,
        1,
    );
    assert_ne!(source, original);
    let entry = dir.join("main.wang");
    fs::write(&entry, source).unwrap();
    let vm = run(dir, cli, "run main.wang", false);
    assert_eq!(vm.stdout, b"32\ndirect temporary observers passed\n");
    assert!(vm.stderr.is_empty(), "{:?}", vm.stderr);
    run(dir, cli, "build-lib --format 1 main.wang -o app.wanglib", false);
    let exe = build(dir);

    let cold = dir.join("cold");
    fs::create_dir(&cold).unwrap();
    let archive = cold.join("app.wanglib");
    fs::copy(dir.join("app.wanglib"), &archive).unwrap();
    fs::remove_file(&entry).unwrap();
    assert!(!entry.try_exists().unwrap());
    assert_eq!(fs::read_dir(&cold).unwrap().count(), 1);
    let packed = run(&cold, cli, "run app.wanglib", false);
    assert_eq!(packed.stdout, vm.stdout);
    assert!(support::app_stderr(&packed.stderr, true).is_empty());
    eprintln!(
        "cold SHA-256 {:X}",
        Sha256::digest(fs::read(&archive).unwrap())
    );

    let measure = |rounds: &str| {
        let pe = run(dir, &exe, rounds, true);
        let expected = format!("{rounds}\ndirect temporary observers passed\n");
        assert_eq!(pe.stdout, expected.as_bytes());
        let (line, allocated, released) = memstats(&pe.stderr);
        assert!(allocated >= released, "{line}");
        eprintln!("strong observers rounds={rounds} {line}");
        (allocated, released)
    };
    let n = measure("32");
    let twice = measure("64");
    // Two constructors per invocation, two invocations per extra round.
    // Compare logical events in this same PE; no claims about RSS or layout.
    assert_eq!(twice.0.checked_sub(n.0), Some(4 * 32));
    assert_eq!(twice.1.checked_sub(n.1), Some(4 * 32));
}
