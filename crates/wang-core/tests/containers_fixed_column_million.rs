//! VM-only fixed-column storage evidence for the P0 `containers` contract.
//!
//! `soa.float32_column(rows)` is an independent fixed column: one owned byte
//! buffer holds `rows` consecutive little-endian binary32 slots. This probe
//! measures the 1,000,000-row payload on the VM: length, Vec capacity, the
//! separate object/byte header slots, write/read round-trip, and a stable
//! payload address. Rust System-allocator block attribution (headers,
//! rounding, live-block ownership) is a separate Windows x64 probe; this
//! test does not extrapolate that evidence to the generic growable `List`.

use std::rc::Rc;
use wang_core::value::heap_alloc_count;
use wang_core::{driver::build_sources, BufferHost, Value, Vm};

const SOURCE: &str = r#"
import soa;
import soa_float;

fn make(rows: int32) -> soa.Float32Column {
    return soa.float32_column(rows);
}

fn write_samples(column: soa.Float32Column) {
    column.set(0, 1.5);
    column.set(column.rows / 2, -12.5);
    column.set(column.rows - 1, Math.Float32FromBits(2147483648));
}

fn read_samples(column: soa.Float32Column) {
    AssertEq(Math.Float32ToBits(column.get(0)), 1069547520 as uint32);
    AssertEq(Math.Float32ToBits(column.get(column.rows / 2)), 3242721280 as uint32);
    AssertEq(Math.Float32ToBits(column.get(column.rows - 1)), 2147483648 as uint32);
}

fn main() { }
"#;

const ROWS: usize = 1_000_000;
const PAYLOAD: usize = 4_000_000;

fn sample(vm: &mut Vm<BufferHost>, rows: usize) {
    let before = heap_alloc_count();
    let column = vm.run_function(0, "make", vec![Value::Int(rows as i64)]).unwrap();
    let made = heap_alloc_count() - before;

    let Value::Obj(ref owner) = column else { panic!("expected the column object") };
    let object = owner.borrow();
    assert_eq!(object.name, "Float32Column");
    assert_eq!(object.fields.len(), 2);
    assert!(matches!(object.get("rows"), Some(Value::Int(n)) if *n == rows as i64));
    let Some(Value::Bytes(buffer)) = object.get("data") else {
        panic!("expected the byte payload field");
    };
    let data = buffer.borrow();
    assert_eq!(data.len(), rows * 4);
    assert_eq!(data.capacity(), data.len(), "fixed column keeps an exact-capacity payload");
    let address = data.as_ptr() as usize;
    drop(data);
    drop(object);

    // Construction publishes exactly two tracked Wang slots: the column
    // object and its byte payload. The Vec header and Rc blocks live inside
    // those two slots, not as extra tracked allocations.
    assert_eq!(made, 2, "expected one Obj slot and one Bytes slot");

    for phase in ["write_samples", "read_samples"] {
        vm.run_function(0, phase, vec![column.clone()]).unwrap();
        let object = owner.borrow();
        let Some(Value::Bytes(buffer)) = object.get("data") else {
            panic!("expected the byte payload field");
        };
        let data = buffer.borrow();
        assert_eq!(data.as_ptr() as usize, address, "payload address must not move");
        assert_eq!((data.len(), data.capacity()), (rows * 4, rows * 4));
    }

    let object = owner.borrow();
    let Some(Value::Bytes(buffer)) = object.get("data") else {
        panic!("expected the byte payload field");
    };
    let data = buffer.borrow();
    let mid = (rows / 2) * 4;
    let last = data.len() - 4;
    assert_eq!(&data[..4], &1.5f32.to_bits().to_le_bytes());
    assert_eq!(&data[mid..mid + 4], &(-12.5f32).to_bits().to_le_bytes());
    assert_eq!(&data[last..], &(-0.0f32).to_bits().to_le_bytes());
    assert!(data[4..mid].iter().chain(&data[mid + 4..last]).all(|&v| v == 0));
    assert_eq!(Rc::strong_count(&buffer), 1);
}

#[test]
fn fixed_column_payload_capacity_and_headers_are_separate() {
    let project = build_sources("main.wang", &[("main.wang".into(), SOURCE.into())]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    sample(&mut vm, 5);
    sample(&mut vm, ROWS);
}

#[test]
fn million_row_payload_is_exactly_four_megabytes() {
    let project = build_sources("main.wang", &[("main.wang".into(), SOURCE.into())]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    let column = vm.run_function(0, "make", vec![Value::Int(ROWS as i64)]).unwrap();
    let Value::Obj(owner) = column else { panic!("expected the column object") };
    let Some(Value::Bytes(buffer)) = owner.borrow().get("data").cloned() else {
        panic!("expected the byte payload field");
    };
    let data = buffer.borrow();
    assert_eq!(data.len(), PAYLOAD);
    assert_eq!(data.capacity(), PAYLOAD);
}
