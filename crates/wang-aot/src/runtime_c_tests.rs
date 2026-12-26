//! Direct C-level contracts for the hosted AOT runtime.
//!
//! These tests compile the real `runtime_types.c` + `runtime.c` translation
//! units with the host C compiler and call the static runtime helpers directly.
//! The UTF-8 and JSON checks run twice: once with the target's SIMD path and
//! once with `WANG_RUNTIME_SCALAR_ONLY`, which is the fallback used on targets
//! without the SIMD baseline.
#![cfg(not(windows))]

use super::*;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

const HARNESS: &str = r#"

static void rc_check(int condition, const char *message) {
    if (!condition) {
        fprintf(stderr, "runtime C contract failed: %s\n", message);
        exit(1);
    }
}

static int64_t rc_reference_count(const char *data, int64_t len) {
    int64_t count = 0, i = 0;
    while (i < len) {
        int width = t_cp_len((unsigned char)data[i]);
        if (width > len - i) width = (int)(len - i);
        i += width;
        ++count;
    }
    return count;
}

static void rc_utf8_unit(const char *unit, int width) {
    char buf[256];
    for (int prefix = 0; prefix <= 40; ++prefix) {
        for (int suffix = 0; suffix <= 8; ++suffix) {
            int64_t len = 0;
            for (int i = 0; i < prefix; ++i) buf[len++] = 'a';
            for (int i = 0; i < width; ++i) buf[len++] = unit[i];
            for (int i = 0; i < suffix; ++i) buf[len++] = 'b';
            int64_t expected = prefix + 1 + suffix;
            rc_check(t_cp_count(buf, len) == expected, "t_cp_count scalar formula");
            rc_check(t_cp_count(buf, len) == rc_reference_count(buf, len),
                     "t_cp_count matches scalar reference");
            TWangStr *s = t_wstr_new(buf, len);
            rc_check(s != 0, "WangStr allocation");
            rc_check(wang_str_len((int64_t)(intptr_t)s) == expected, "wang_str_len");
            rc_check(wang_str_index_of((int64_t)(intptr_t)s, (int64_t)(intptr_t)t_wstr_new("b", 1)) ==
                         (suffix ? prefix + 1 : -1),
                     "wang_str_index_of uses scalar offset");
        }
    }
}

static void rc_utf8_contracts(void) {
    static const char u2[] = { (char)0xC3, (char)0xA9 };
    static const char u3[] = { (char)0xE5, (char)0xAD, (char)0x97 };
    static const char u4[] = { (char)0xF0, (char)0x9F, (char)0x8C, (char)0xB1 };
    rc_utf8_unit(u2, 2);
    rc_utf8_unit(u3, 3);
    rc_utf8_unit(u4, 4);

    char mixed[256];
    for (int prefix = 0; prefix <= 36; ++prefix) {
        int64_t len = 0;
        for (int i = 0; i < prefix; ++i) mixed[len++] = 'a';
        for (int i = 0; i < 3; ++i) mixed[len++] = u3[i];
        for (int i = 0; i < 2; ++i) mixed[len++] = u2[i];
        for (int i = 0; i < 4; ++i) mixed[len++] = u4[i];
        mixed[len++] = 'z';
        int64_t expected = prefix + 4;
        rc_check(t_cp_count(mixed, len) == expected, "mixed UTF-8 scalar count");
        rc_check(t_cp_count(mixed, len) == rc_reference_count(mixed, len),
                 "mixed UTF-8 matches scalar reference");
    }
}

static TWangStr *rc_render(slot_t value) {
    return (TWangStr *)(intptr_t)wang_json_stringify((int64_t)value);
}

static void rc_expect_text(TWangStr *actual, const char *expected, int what) {
    size_t len = strlen(expected);
    if (!actual || actual->len != (t_u64)len ||
        memcmp(actual->data, expected, len) != 0) {
        fprintf(stderr, "runtime C contract failed: text %d\n", what);
        exit(1);
    }
}

static slot_t rc_at_index(slot_t doc, const char *path) {
    return wang_json_get_path((int64_t)doc,
        (int64_t)(intptr_t)t_wstr_new(path, (int64_t)strlen(path)));
}

static int rc_parse_accepts(const char *text) {
    TJsonParser parser = { text, (int64_t)strlen(text), 0 };
    slot_t value = 0;
    if (!jp_value(&parser, &value, 0)) return 0;
    jp_ws(&parser);
    return parser.i == parser.len;
}

static void rc_json_contracts(void) {
    static const char wide[] =
        "[9223372036854775808,18446744073709551615,-9223372036854775808,0]";
    TWangStr *source = t_wstr_new(wide, (int64_t)strlen(wide));
    slot_t doc = wang_json_parse((int64_t)(intptr_t)source);
    rc_check(doc != 0, "wide JSON parse");

    slot_t high = rc_at_index(doc, "[0]");
    slot_t max_u64 = rc_at_index(doc, "[1]");
    slot_t min_i64 = rc_at_index(doc, "[2]");
    slot_t zero = rc_at_index(doc, "[3]");
    rc_check(wang_json_as_i64((int64_t)high) == INT64_MAX, "u64 saturation > INT64_MAX");
    rc_check(wang_json_as_i64((int64_t)max_u64) == INT64_MAX, "u64 saturation max");
    rc_check(wang_json_as_i64((int64_t)min_i64) == INT64_MIN, "i64 min exact");
    rc_check(wang_json_as_i64((int64_t)zero) == 0, "zero exact");
    rc_check(wang_json_as_f64((int64_t)high) == 9223372036854775808.0, "wide as f64");
    rc_check(t_json_kind((int64_t)min_i64) == T_JSON_NUM, "i64 kind");
    rc_expect_text(rc_render(doc), wide, 1);

    slot_t max_doc = wang_json_parse((int64_t)(intptr_t)
        t_wstr_new("18446744073709551615", 20));
    rc_expect_text(rc_render(max_doc), "18446744073709551615", 2);
    slot_t reparse = wang_json_parse((int64_t)(intptr_t)rc_render(max_doc));
    rc_check(wang_json_as_i64((int64_t)reparse) == INT64_MAX, "wide stringify reparse");

    rc_check(!rc_parse_accepts("18446744073709551616"), "u64 overflow rejected");
    rc_check(!rc_parse_accepts("-9223372036854775809"), "i64 underflow rejected");
    rc_check(rc_parse_accepts("18446744073709551615"), "u64 max accepted");
    rc_check(rc_parse_accepts("-9223372036854775808"), "i64 min accepted");
}

static slot_t rc_reply(slot_t reply, const char *field) {
    return wang_json_get((int64_t)reply,
        (int64_t)(intptr_t)t_wstr_new(field, (int64_t)strlen(field)));
}

static int rc_ok(slot_t reply) {
    return wang_json_as_bool((int64_t)rc_reply(reply, "ok")) != 0;
}

static void rc_expect_error(slot_t reply, const char *message) {
    rc_check(!rc_ok(reply), "expected atomic rejection");
    TWangStr *kind = (TWangStr *)(intptr_t)wang_json_as_string(rc_reply(reply, "kind"));
    rc_expect_text(kind, "InvalidArgument", 10);
    TWangStr *msg = (TWangStr *)(intptr_t)wang_json_as_string(rc_reply(reply, "message"));
    rc_expect_text(msg, message, 11);
}

static slot_t rc_order_text(int index) {
    static const char *names[] = { "relaxed", "acquire", "release", "acq_rel", "seq_cst" };
    const char *name = names[index];
    return (slot_t)(intptr_t)t_wstr_new(name, (int64_t)strlen(name));
}

static void rc_atomic_contracts(void) {
    for (int i = 0; i < 5; ++i)
        rc_check(t_posix_atomic_order(rc_order_text(i)) == i, "valid memory order");
    static const char *bad_orders[] = { "", "typo", "Seq_Cst", "seq_cst ", "sequenced" };
    for (int i = 0; i < 5; ++i) {
        const char *name = bad_orders[i];
        rc_check(t_posix_atomic_order((slot_t)(intptr_t)
            t_wstr_new(name, (int64_t)strlen(name))) == -1, "invalid memory order");
    }

    for (int order = 0; order < 5; ++order) {
        slot_t text = rc_order_text(order);
        int load_bad = order == 2 || order == 3;
        int store_bad = order == 1 || order == 3;
        int64_t atom = p_new(P_I64, 7);
        int64_t flag = p_new(P_BOOL, 0);

        slot_t load = wang_posix_atomic(125, atom, 0, 0, text);
        if (load_bad) rc_expect_error(load, "invalid memory order for atomic load");
        else {
            rc_check(rc_ok(load), "atomic i64 load accepted");
            rc_check(wang_json_as_i64((int64_t)rc_reply(load, "value")) == 7, "initial i64");
        }
        slot_t flag_load = wang_posix_atomic(131, flag, 0, 0, text);
        if (load_bad) rc_expect_error(flag_load, "invalid memory order for atomic load");
        else {
            rc_check(rc_ok(flag_load), "atomic bool load accepted");
            rc_check(wang_json_as_bool((int64_t)rc_reply(flag_load, "value")) == 0, "initial bool");
        }

        slot_t store = wang_posix_atomic(126, atom, 9, 0, text);
        if (store_bad) rc_expect_error(store, "invalid memory order for atomic store");
        else rc_check(rc_ok(store), "atomic i64 store accepted");
        slot_t flag_store = wang_posix_atomic(132, flag, 1, 0, text);
        if (store_bad) rc_expect_error(flag_store, "invalid memory order for atomic store");
        else rc_check(rc_ok(flag_store), "atomic bool store accepted");

        slot_t add = wang_posix_atomic(127, atom, 2, 0, text);
        rc_check(rc_ok(add), "atomic add accepted");
        rc_check(wang_json_as_i64((int64_t)rc_reply(add, "value")) == (store_bad ? 7 : 9),
                 "atomic add returns previous");
        slot_t sub = wang_posix_atomic(128, atom, 2, 0, text);
        rc_check(rc_ok(sub), "atomic sub accepted");
        rc_check(wang_json_as_i64((int64_t)rc_reply(sub, "value")) == (store_bad ? 9 : 11),
                 "atomic sub returns previous");
        slot_t cas_miss = wang_posix_atomic(129, atom, 8, 44, text);
        rc_check(rc_ok(cas_miss), "atomic cas miss accepted");
        rc_check(wang_json_as_bool((int64_t)rc_reply(cas_miss, "value")) == 0, "cas miss");
        slot_t cas_hit = wang_posix_atomic(129, atom, store_bad ? 7 : 9, 44, text);
        rc_check(rc_ok(cas_hit), "atomic cas hit accepted");
        rc_check(wang_json_as_bool((int64_t)rc_reply(cas_hit, "value")) == 1, "cas hit");
        slot_t final = wang_posix_atomic(125, atom, 0, 0, rc_order_text(4));
        rc_check(rc_ok(final) && wang_json_as_i64((int64_t)rc_reply(final, "value")) == 44,
                 "final i64 value");
        slot_t flag_cas = wang_posix_atomic(133, flag, store_bad ? 0 : 1, 0, text);
        rc_check(rc_ok(flag_cas), "atomic bool cas accepted");
        rc_check(wang_json_as_bool((int64_t)rc_reply(flag_cas, "value")) == 1, "bool cas hit");
    }

    slot_t atom = p_new(P_I64, 7);
    slot_t unknown = wang_posix_atomic(125, atom, 0, 0,
        (slot_t)(intptr_t)t_wstr_new("typo", 4));
    rc_expect_error(unknown, "invalid memory order for atomic load");
}

extern int64_t wang_bytes_op(int64_t op, int64_t a, int64_t b, int64_t c, int64_t d);
extern void wang_test_begin(void);
extern int wang_test_failure_pending(void);

/* AOT/native view freshness: after the backing owner is Clear-truncated, every
 * access path on the still-held window (Get / Set / Sub / AsString) must be
 * rejected by the runtime guard, while a freshly derived empty window stays
 * clean. Mirrors the VM-side builtins stale contracts. */
static void rc_view_stale_contracts(void) {
    wang_test_begin();
    int64_t owner = wang_bytes_op(0, 6, 0, 0, 0);
    rc_check(owner != 0, "stale: owner allocated");
    char payload[] = "abcdef";
    for (int i = 0; i < 6; ++i)
        wang_bytes_op(3, owner, i, (int64_t)payload[i], 0);
    rc_check(!wang_test_failure_pending(), "stale: owner writes clean");

    int64_t view = wang_bytes_op(5, owner, 1, 4, 0);
    rc_check(view != 0, "stale: sub view allocated");
    int64_t ch = wang_bytes_op(2, view, 0, 0, 0);
    rc_check(!wang_test_failure_pending(), "stale: fresh read clean");
    rc_check(ch == 98, "stale: fresh read value");

    /* Truncate the backing; the held view becomes stale. */
    wang_bytes_op(16, owner, 0, 0, 0);

    wang_test_begin();
    wang_bytes_op(2, view, 0, 0, 0);
    rc_check(wang_test_failure_pending(), "stale: Get rejected after Clear");

    wang_test_begin();
    wang_bytes_op(3, view, 0, 120, 0);
    rc_check(wang_test_failure_pending(), "stale: Set rejected after Clear");

    wang_test_begin();
    wang_bytes_op(5, view, 0, 1, 0);
    rc_check(wang_test_failure_pending(), "stale: Sub rejected after Clear");

    wang_test_begin();
    wang_bytes_op(6, view, 0, 0, 0);
    rc_check(wang_test_failure_pending(), "stale: AsString rejected after Clear");

    /* A fresh view over the truncated backing is an empty clean window. */
    wang_test_begin();
    int64_t fresh = wang_bytes_op(9, owner, 0, 0, 0);
    int64_t fresh_len = wang_bytes_op(1, fresh, 0, 0, 0);
    rc_check(!wang_test_failure_pending(), "stale: fresh view clean after Clear");
    rc_check(fresh_len == 0, "stale: fresh view empty");

    /* Regrow to the old length: the generation bump still rejects the old view. */
    wang_test_begin();
    int64_t grew = wang_bytes_op(14, owner, 6, 0, 0);
    rc_check(!wang_test_failure_pending() && grew == 1, "stale: regrow owner");
    wang_test_begin();
    wang_bytes_op(2, view, 0, 0, 0);
    rc_check(wang_test_failure_pending(), "stale: old view rejected after same-length regrowth");
    wang_test_begin();
    int64_t fresh_two = wang_bytes_op(9, owner, 0, 0, 0);
    int64_t fresh_two_len = wang_bytes_op(1, fresh_two, 0, 0, 0);
    rc_check(!wang_test_failure_pending() && fresh_two_len == 6, "stale: fresh view after regrowth");
}

int main(void) {
    rc_utf8_contracts();
    rc_json_contracts();
    rc_atomic_contracts();
    rc_view_stale_contracts();
    puts("runtime c contracts ok");
    return 0;
}
"#;

fn run(cmd: &mut Command, what: &str) -> String {
    let output = cmd.output().unwrap_or_else(|e| panic!("spawn {what}: {e}"));
    assert!(
        output.status.success(),
        "{what} failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn build_and_run(scalar_only: bool) {
    let host = Triple::host();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_string());
    let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "wang-runtime-c-{}-{}-{}-{}",
        std::process::id(),
        if scalar_only { "scalar" } else { "simd" },
        seq,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    fs::create_dir(&dir).unwrap();

    let runtime_src = dir.join("runtime.c");
    let runtime_obj = dir.join("runtime.o");
    let types_src = dir.join("types.c");
    let types_obj = dir.join("types.o");
    let exe = dir.join("contracts");

    fs::write(&runtime_src, hosted_runtime_source(&host)).unwrap();
    let mut types = hosted_runtime_types();
    types.push_str(HARNESS);
    fs::write(&types_src, types).unwrap();

    let mut compile_runtime = Command::new(&cc);
    compile_runtime
        .args(HOSTED_C_OPTIONS)
        .args(runtime_c_flags(&host))
        .arg("-c")
        .arg(&runtime_src)
        .arg("-o")
        .arg(&runtime_obj);
    run(&mut compile_runtime, "compile runtime.c");

    let mut compile_types = Command::new(&cc);
    compile_types
        .args(HOSTED_C_OPTIONS)
        .args(runtime_c_flags(&host));
    if scalar_only {
        compile_types.arg("-DWANG_RUNTIME_SCALAR_ONLY");
    }
    compile_types
        .arg("-c")
        .arg(&types_src)
        .arg("-o")
        .arg(&types_obj);
    run(
        &mut compile_types,
        "compile runtime_types.c contract harness",
    );

    let mut link = Command::new(&cc);
    link.arg(&types_obj).arg(&runtime_obj).arg("-o").arg(&exe);
    if cfg!(target_os = "linux") {
        link.args(["-no-pie", "-Wl,--gc-sections", "-lm", "-ldl", "-lpthread"]);
    }
    run(&mut link, "link runtime C contract harness");

    let stdout = run(&mut Command::new(&exe), "run runtime C contract harness");
    assert!(
        stdout.contains("runtime c contracts ok"),
        "missing harness receipt: {stdout:?}"
    );
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn posix_runtime_c_contracts_cover_simd_and_scalar_fallback() {
    build_and_run(false);
    build_and_run(true);
}
