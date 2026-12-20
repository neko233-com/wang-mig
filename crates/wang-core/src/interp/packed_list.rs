//! Fixed private owner slots per invocation. A lexical alias resolves to its
//! checked place; it cannot keep a Vec pointer, borrow or storage alive.
use super::*;
use crate::ir::{PackedBinding, PackedCall, PackedF32, PackedLoan, PackedLoanMode, PackedOp,
    PackedPlace, PackedFloatPacket, PackedReadWindow, PackedSpanBinding, PackedSpanCall};
use crate::types::PackedElement;
use crate::value::Float32x4;

#[derive(Clone, Copy)]
pub(super) struct Loan {
    identity: PackedLoan,
    range: PackedReadWindow,
}

struct Owner {
    place: PackedPlace,
    loan: Option<Loan>,
    storage: Rc<std::cell::RefCell<Vec<u8>>>,
}

impl Owner {
    fn allocate(place: PackedPlace, cap: i64) -> Option<Self> {
        let size = PackedF32::bytes(cap)? as usize;
        let mut data = Vec::new();
        data.try_reserve_exact(size).ok()?;
        data.resize(size, 0);
        // Use the VM's usual heap accounting without publishing a byte
        // value in the Wang scope or allocating an object for each lane.
        let Value::Bytes(storage) = Value::bytes(data) else { unreachable!() };
        Some(Self { place, loan: None, storage })
    }
}

pub(super) type Loans = [Option<Loan>; PackedPlace::LIMIT];

#[derive(Default)]
pub(super) struct Frame {
    owners: [Option<Owner>; PackedPlace::LIMIT],
}

impl Frame {
    fn get(&self, place: PackedPlace) -> Option<&Owner> {
        self.owners[place.slot()].as_ref().filter(|owner| owner.place == place)
    }

    fn get_mut(&mut self, place: PackedPlace) -> Option<&mut Owner> {
        self.owners[place.slot()].as_mut().filter(|owner| owner.place == place)
    }

    fn install(&mut self, place: PackedPlace, capacity: i64) -> Option<()> {
        let slot = place.slot();
        // Births are ordered outer binds; a second allocation never
        // replaces any existing owner, even on the allocation error path.
        if self.owners[slot].is_some() || self.owners[..slot].iter().any(Option::is_none) {
            return None;
        }
        self.owners[slot] = Some(Owner::allocate(place, capacity)?);
        Some(())
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        for owner in self.owners.iter_mut().rev() {
            drop(owner.take());
        }
    }
}

fn count_and_capacity(data: &[u8]) -> Option<(i64, i64)> {
    let size = i64::try_from(data.len()).ok()?;
    let capacity = (size - PackedF32::HEADER) / PackedF32::WIDTH;
    if PackedF32::bytes(capacity) != Some(size) {
        return None;
    }
    let count = i64::from(u32::from_le_bytes(data[..4].try_into().ok()?));
    (count <= capacity).then_some((count, capacity))
}

fn pack_lane(element: PackedElement, value: Value) -> Option<u32> {
    match (element, value) {
        (PackedElement::F32, Value::Float(v)) => Some(crate::builtins::numeric_f32_bits(v)),
        (PackedElement::I32, Value::Int(v)) => i32::try_from(v).ok().map(|word| word as u32),
        (PackedElement::U32, Value::UInt(v)) => u32::try_from(v).ok(),
        _ => None,
    }
}

fn unpack_lane(element: PackedElement, bits: u32) -> Value {
    match element {
        PackedElement::F32 => Value::Float(crate::builtins::numeric_f32_value(bits)),
        PackedElement::I32 => Value::Int(i64::from(bits as i32)),
        PackedElement::U32 => Value::UInt(u64::from(bits)),
    }
}

// Never publish a count before the data. The only possible refusal after
// validation is a failed reservation, which leaves the original Vec intact.
fn append(data: &mut Vec<u8>, count: i64, cap: i64, bits: u32,
          grow: fn(&mut Vec<u8>, i64) -> bool) -> bool {
    let Some(next) = PackedF32::next(count, cap) else { return false };
    let Some(total) = PackedF32::bytes(next) else { return false };
    let offset = (PackedF32::HEADER + count * PackedF32::WIDTH) as usize;
    if next != cap && !grow(data, total) {
        return false;
    }
    data[offset..offset + 4].copy_from_slice(&bits.to_le_bytes());
    data[..4].copy_from_slice(&((count + 1) as u32).to_le_bytes());
    true
}

impl<H: Host> Vm<H> {
    pub(super) fn packed_bind(
        &mut self, module: usize, scopes: &mut Vec<HashMap<String, Value>>,
        plan: PackedBinding<'_>, span: Span,
    ) -> Result<(), RuntimeError> {
        match plan {
            PackedBinding::Alias { owner } => {
                if self.packed_lists.get(owner).is_none() {
                    return Err(RuntimeError::new(module, span, "missing packed owner"));
                }
            }
            PackedBinding::Allocate { owner, capacity } => {
                let error = || RuntimeError::new(module, span, owner.capacity_error());
                let Value::Int(cap) = self.eval(module, scopes, capacity)? else { return Err(error()) };
                self.packed_lists.install(owner, cap).ok_or_else(error)?;
            }
        }
        Ok(())
    }

    pub(super) fn packed_loan_state(&self) -> Loans {
        std::array::from_fn(|slot| self.packed_lists.owners[slot].as_ref().and_then(|owner| owner.loan))
    }

    pub(super) fn restore_packed_loans(&mut self, previous: Loans) {
        for (owner, loan) in self.packed_lists.owners.iter_mut().zip(previous) {
            if let Some(owner) = owner {
                owner.loan = loan.filter(|loan| loan.identity.owner == owner.place);
            }
        }
    }

    pub(super) fn bind_packed_span(
        &mut self, module: usize, scopes: &mut Vec<HashMap<String, Value>>,
        plan: PackedSpanBinding<'_>, span: Span,
    ) -> Result<(), RuntimeError> {
        let start = self.eval(module, scopes, plan.start)?;
        let count = self.eval(module, scopes, plan.count)?;
        let invalid = || RuntimeError::new(module, span, "missing checked packed span owner");
        let (Value::Int(start), Value::Int(count)) = (start, count) else {
            return Err(invalid());
        };
        let owner = self.packed_lists.get_mut(plan.loan.owner).ok_or_else(invalid)?;
        if owner.loan.map(|loan| loan.identity) != plan.parent {
            return Err(invalid());
        }
        let range = if let Some(parent) = owner.loan {
            parent.range.subwindow(start, count)
        } else {
            let data = owner.storage.try_borrow().map_err(|_| invalid())?;
            let len = count_and_capacity(&data).ok_or_else(invalid)?.0;
            PackedReadWindow::checked(len, start, count)
        }.ok_or_else(|| RuntimeError::new(module, span, plan.loan.mode.bounds_error())
            .with_code(crate::trap::BOUNDS))?;
        // A failed relative check leaves the original loan untouched.
        // The ordinary block snapshot reinstates the parent on lexical exit.
        owner.loan = Some(Loan { identity: plan.loan, range });
        Ok(())
    }

    fn copy_packed_span(
        &mut self, module: usize, scopes: &mut Vec<HashMap<String, Value>>, span: Span,
        dst_loan: PackedLoan, src_loan: PackedLoan, operands: [&Expr; 3],
    ) -> Result<Value, RuntimeError> {
        let invalid = || RuntimeError::new(module, span, "invalid checked packed copy");
        let [dst_at, src_at, count] = operands;
        let dst_at = self.eval(module, scopes, dst_at)?;
        let src_at = self.eval(module, scopes, src_at)?;
        let count = self.eval(module, scopes, count)?;
        let (Value::Int(dst_at), Value::Int(src_at), Value::Int(count)) = (dst_at, src_at, count)
            else { return Err(invalid()) };
        if dst_loan.owner.element() != src_loan.owner.element() {
            return Err(invalid());
        }
        let dst_owner = self.packed_lists.get(dst_loan.owner).ok_or_else(invalid)?;
        let src_owner = self.packed_lists.get(src_loan.owner).ok_or_else(invalid)?;
        if Rc::ptr_eq(&dst_owner.storage, &src_owner.storage) {
            return Err(invalid());
        }
        let dst = dst_owner.loan.filter(|loan| loan.identity == dst_loan).ok_or_else(invalid)?;
        let src = src_owner.loan.filter(|loan| loan.identity == src_loan).ok_or_else(invalid)?;
        let mut dst_bytes = dst_owner.storage.try_borrow_mut().map_err(|_| invalid())?;
        let src_bytes = src_owner.storage.try_borrow().map_err(|_| invalid())?;
        let dst_len = count_and_capacity(&dst_bytes).ok_or_else(invalid)?.0;
        let src_len = count_and_capacity(&src_bytes).ok_or_else(invalid)?.0;
        let (Some(dst_range), Some(src_range)) = (dst.range.copy_bytes(dst_len, dst_at, count),
            src.range.copy_bytes(src_len, src_at, count)) else { return Ok(Value::Bool(false)) };
        if count != 0 {
            let output = dst_bytes.get_mut(dst_range).ok_or_else(invalid)?;
            let input = src_bytes.get(src_range).ok_or_else(invalid)?;
            output.copy_from_slice(input);
        }
        Ok(Value::Bool(true))
    }

    fn copy_within_packed_span(
        &mut self, module: usize, scopes: &mut Vec<HashMap<String, Value>>, span: Span,
        loan: PackedLoan, operands: [&Expr; 3],
    ) -> Result<Value, RuntimeError> {
        let invalid = || RuntimeError::new(module, span, "invalid checked packed within-copy");
        let [dst_at, src_at, count] = operands;
        let dst_at = self.eval(module, scopes, dst_at)?;
        let src_at = self.eval(module, scopes, src_at)?;
        let count = self.eval(module, scopes, count)?;
        let (Value::Int(dst_at), Value::Int(src_at), Value::Int(count)) = (dst_at, src_at, count)
            else { return Err(invalid()) };
        let owner = self.packed_lists.get(loan.owner).ok_or_else(invalid)?;
        let view = owner.loan.filter(|active| active.identity == loan).ok_or_else(invalid)?.range;
        let mut data = owner.storage.try_borrow_mut().map_err(|_| invalid())?;
        let (len, _) = count_and_capacity(&data).ok_or_else(invalid)?;
        if view.copy_bytes(len, 0, view.len()).is_none() {
            return Ok(Value::Bool(false));
        }
        let (Some(dst), Some(src)) = (view.copy_bytes(len, dst_at, count), view.copy_bytes(len, src_at, count))
            else { return Ok(Value::Bool(false)) };
        // count_and_capacity validated the actual allocation size and len <= cap.
        if !src.is_empty() && src.start != dst.start {
            data.copy_within(src, dst.start);
        }
        Ok(Value::Bool(true))
    }

    pub(super) fn eval_packed_span(
        &mut self, module: usize, scopes: &mut Vec<HashMap<String, Value>>,
        plan: PackedSpanCall<'_>, span: Span,
    ) -> Result<Value, RuntimeError> {
        if let Some((source, operands)) = plan.copy() {
            return self.copy_packed_span(module, scopes, span, plan.loan, source, operands);
        }
        if let Some(operands) = plan.copy_within() {
            return self.copy_within_packed_span(module, scopes, span, plan.loan, operands);
        }
        if let Some(packet) = plan.float_packet() {
            return self.eval_packed_float_packet(module, scopes, plan.loan, packet, span);
        }
        let invalid = || RuntimeError::new(module, span, "expired or invalid checked packed span")
            .with_code(crate::trap::VIEW_EXPIRED);
        let (op, args) = plan.lane().ok_or_else(invalid)?;
        let mut args = args.iter();
        let index = args.next().map(|arg| self.eval(module, scopes, arg)).transpose()?;
        let value = args.next().map(|arg| self.eval(module, scopes, arg)).transpose()?;
        if args.next().is_some() || !plan.loan.mode.allows_span(op) {
            return Err(invalid());
        }
        let owner = self.packed_lists.get(plan.loan.owner).ok_or_else(invalid)?;
        let range = owner.loan.filter(|loan| loan.identity == plan.loan).ok_or_else(invalid)?.range;
        let index_error = || RuntimeError::new(module, span, plan.loan.mode.index_error())
            .with_code(crate::trap::BOUNDS);
        let element = plan.loan.owner.element();
        match (op, index, value) {
            (PackedOp::Len, None, None) => Ok(Value::Int(range.len())),
            (PackedOp::Get, Some(Value::Int(index)), None) => {
                let absolute = range.index(index).ok_or_else(index_error)?;
                let data = owner.storage.try_borrow().map_err(|_| invalid())?;
                if absolute >= count_and_capacity(&data).ok_or_else(invalid)?.0 {
                    return Err(index_error());
                }
                let at = (PackedF32::HEADER + absolute * PackedF32::WIDTH) as usize;
                let bytes = data.get(at..at + 4).ok_or_else(invalid)?;
                let bits = u32::from_le_bytes(bytes.try_into().map_err(|_| invalid())?);
                Ok(unpack_lane(element, bits))
            }
            (PackedOp::Set, Some(Value::Int(index)), Some(value)) => {
                let absolute = range.index(index).ok_or_else(index_error)?;
                let mut data = owner.storage.try_borrow_mut().map_err(|_| invalid())?;
                if absolute >= count_and_capacity(&data).ok_or_else(invalid)?.0 {
                    return Err(index_error());
                }
                let at = (PackedF32::HEADER + absolute * PackedF32::WIDTH) as usize;
                let lane = data.get_mut(at..at + 4).ok_or_else(invalid)?;
                let bits = pack_lane(element, value).ok_or_else(invalid)?;
                lane.copy_from_slice(&bits.to_le_bytes());
                Ok(Value::Void)
            }
            _ => Err(invalid()),
        }
    }

    fn eval_packed_float_packet(
        &mut self, module: usize, scopes: &mut Vec<HashMap<String, Value>>,
        loan: PackedLoan, packet: PackedFloatPacket<'_>, span: Span,
    ) -> Result<Value, RuntimeError> {
        let invalid = || RuntimeError::new(module, span, "expired or invalid checked packed SIMD span")
            .with_code(crate::trap::VIEW_EXPIRED);
        let bounds = || RuntimeError::new(module, span, loan.mode.index_error())
            .with_code(crate::trap::BOUNDS);
        let (offset_expr, vector_expr) = match packet {
            PackedFloatPacket::Load { offset } => (offset, None),
            PackedFloatPacket::Store { offset, value } => (offset, Some(value)),
        };
        let offset = self.eval(module, scopes, offset_expr)?;
        let vector = vector_expr.map(|e| self.eval(module, scopes, e)).transpose()?;
        let Value::Int(offset) = offset else { return Err(invalid()); };
        if i32::try_from(offset).is_err() || loan.owner.element() != PackedElement::F32 {
            return Err(invalid());
        }
        // Operand calls can enter other frames. Only now reacquire the exact
        // loan and its current logical length, never a saved byte address.
        let owner = self.packed_lists.get(loan.owner).ok_or_else(invalid)?;
        let window = owner.loan.filter(|active| active.identity == loan).ok_or_else(invalid)?.range;
        match (loan.mode, vector) {
            (crate::ir::PackedLoanMode::Read, None) => {
                let data = owner.storage.try_borrow().map_err(|_| invalid())?;
                let len = count_and_capacity(&data).ok_or_else(invalid)?.0;
                let span = window.packet_byte_range(len, offset).ok_or_else(bounds)?;
                let bytes: &[u8; 16] = data.get(span).and_then(|slice| slice.try_into().ok())
                    .ok_or_else(invalid)?;
                let lanes = std::array::from_fn(|i| {
                    let at = i * 4;
                    f32::from_bits(u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]))
                });
                Ok(Value::Float32x4(Float32x4(lanes)))
            }
            (crate::ir::PackedLoanMode::Write, Some(Value::Float32x4(Float32x4(lanes)))) => {
                let mut data = owner.storage.try_borrow_mut().map_err(|_| invalid())?;
                let len = count_and_capacity(&data).ok_or_else(invalid)?.0;
                let span = window.packet_byte_range(len, offset).ok_or_else(bounds)?;
                let mut packet_bytes = [0u8; 16];
                for (lane, out) in lanes.into_iter().zip(packet_bytes.chunks_exact_mut(4)) {
                    out.copy_from_slice(&crate::ir::canonical_f32_bits(lane.to_bits()).to_le_bytes());
                }
                data.get_mut(span).ok_or_else(invalid)?.copy_from_slice(&packet_bytes);
                Ok(Value::Void)
            }
            _ => Err(invalid()),
        }
    }

    pub(super) fn packed_method(
        &mut self, module: usize, scopes: &mut Vec<HashMap<String, Value>>,
        plan: PackedCall<'_>, span: Span,
    ) -> Result<Value, RuntimeError> {
        let invalid = || RuntimeError::new(module, span, "invalid packed list operation");
        // Complete nested argument calls before borrowing. They can read or
        // mutate this same list, or enter a different invocation of the owner.
        let mut values = [Value::Void, Value::Void];
        for (slot, arg) in values.iter_mut().zip(plan.args) {
            *slot = self.eval(module, scopes, arg)?;
        }
        let owner = self.packed_lists.get(plan.owner).ok_or_else(invalid)?;
        if let Some(loan) = owner.loan.filter(|loan| loan.identity.conflicts_with_owner(plan.owner, plan.op)) {
            return Err(RuntimeError::new(module, span, format!("{} still live", loan.identity.mode.label())));
        }
        let mut data = owner.storage.try_borrow_mut().map_err(|_| invalid())?;
        let (count, capacity) = count_and_capacity(&data).ok_or_else(invalid)?;
        let element = plan.owner.element();
        match (plan.op, values) {
            (PackedOp::Len, _) => Ok(Value::Int(count)),
            (PackedOp::Capacity, _) => Ok(Value::Int(capacity)),
            (PackedOp::TryPush, [v, _]) => {
                let bits = pack_lane(element, v).ok_or_else(invalid)?;
                Ok(Value::Bool(append(&mut data, count, capacity, bits, try_grow_bytes)))
            }
            (PackedOp::Get | PackedOp::Set, [Value::Int(index), value]) => {
                if !(0..count).contains(&index) {
                    return Err(RuntimeError::new(
                        module,
                        span,
                        format!("{} (index {}, length {})", plan.owner.index_error(), index, count),
                    ).with_code(crate::trap::BOUNDS));
                }
                let at = (PackedF32::HEADER + index * PackedF32::WIDTH) as usize;
                let lane = &mut data[at..at + 4];
                if plan.op == PackedOp::Get {
                    let bits = u32::from_le_bytes(lane.try_into().unwrap());
                    Ok(unpack_lane(element, bits))
                } else {
                    let bits = pack_lane(element, value).ok_or_else(invalid)?;
                    lane.copy_from_slice(&bits.to_le_bytes());
                    Ok(Value::Void)
                }
            }
            _ => Err(invalid()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_float32_size_fence_has_no_candidate_above_the_limit() {
        let max = 536_870_910;
        assert_eq!(PackedF32::MAX, max);
        assert_eq!(PackedF32::bytes(max), Some(2_147_483_644));
        assert_eq!(PackedF32::bytes(max + 1), None);
        assert_eq!(PackedF32::bytes(-1), None);
        assert_eq!(PackedF32::next(0, 0), Some(1));
        assert_eq!(PackedF32::next(max - 1, max - 1), Some(max));
        assert_eq!(PackedF32::next(max - 1, max), Some(max));
        assert_eq!(PackedF32::next(max, max), None);
        assert_eq!(PackedF32::next(9, 8), None);
    }

    #[test]
    fn packed_pair_backings_grow_and_release_by_exact_place() {
        let (left, right) = (PackedPlace::new(41, 0).unwrap(), PackedPlace::new(42, 1).unwrap());
        let mut frame = Frame::default();
        assert!(frame.install(right, 1).is_none());
        frame.install(left, 1).unwrap();
        let before = Rc::downgrade(&frame.get(left).unwrap().storage);
        assert!(frame.install(left, 2).is_none());
        frame.install(right, 1).unwrap();
        let left_data = &frame.get(left).unwrap().storage;
        let right_data = &frame.get(right).unwrap().storage;
        assert!(!Rc::ptr_eq(left_data, right_data));
        assert!(Rc::ptr_eq(left_data, &before.upgrade().unwrap()));
        assert!(frame.get(PackedPlace::new(left.declaration(), right.slot()).unwrap()).is_none());
        let after = Rc::downgrade(right_data);
        {
            let mut a = left_data.borrow_mut();
            let mut b = right_data.borrow_mut();
            assert!(append(&mut a, 0, 1, 0x8000_0000, try_grow_bytes));
            assert!(append(&mut b, 0, 1, 0x3f80_0000, try_grow_bytes));
            let stable_left = a.as_ptr();
            assert!(append(&mut b, 1, 1, 0x4000_0000, try_grow_bytes));
            assert_eq!(a.as_ptr(), stable_left);
            assert_eq!(count_and_capacity(&a), Some((1, 1)));
            assert_eq!(count_and_capacity(&b), Some((2, 2)));
            assert_eq!(&a[4..], &0x8000_0000u32.to_le_bytes());
            assert_eq!(&b[4..8], &0x3f80_0000u32.to_le_bytes());
            assert_eq!(&b[8..12], &0x4000_0000u32.to_le_bytes());
        }
        drop(frame);
        assert!(before.upgrade().is_none() && after.upgrade().is_none());
    }

    #[test]
    fn install_refuses_out_of_range_capacity_and_leaves_slot_empty() {
        let place = PackedPlace::new(41, 0).unwrap();
        let mut frame = Frame::default();
        assert!(frame.install(place, -1).is_none());
        assert!(frame.install(place, PackedF32::MAX + 1).is_none());
        assert!(frame.get(place).is_none());
        assert!(frame.install(place, 2).is_some());
        assert!(frame.get(place).is_some());
    }

    #[test]
    fn restored_empty_frame_rejects_the_expired_loan_identity() {
        let place = PackedPlace::new(42, 0).unwrap();
        let mut frame = Frame::default();
        frame.install(place, 1).unwrap();
        let plan = PackedLoan { owner: place, view: 11, mode: PackedLoanMode::Read };
        let loan = Loan { identity: plan, range: PackedReadWindow::checked(0, 0, 0).unwrap() };
        frame.get_mut(place).unwrap().loan = Some(loan);
        // The active plan matches the cached loan identity.
        assert!(frame.get(place).unwrap().loan.filter(|l| l.identity == plan).is_some());
        // Lexical exit restores an empty loan frame: the stale plan no longer matches.
        frame.get_mut(place).unwrap().loan = None;
        assert!(frame.get(place).unwrap().loan.filter(|l| l.identity == plan).is_none());
        // A loan with a different view identity never matches the stale plan either.
        let other = PackedLoan { view: 12, ..plan };
        frame.get_mut(place).unwrap().loan = Some(Loan {
            identity: other,
            range: PackedReadWindow::checked(0, 0, 0).unwrap(),
        });
        assert!(frame.get(place).unwrap().loan.filter(|l| l.identity == plan).is_none());
    }

    #[test]
    fn lane_pack_refuses_a_value_of_the_wrong_element_type() {
        assert!(pack_lane(PackedElement::I32, Value::Float(1.0)).is_none());
        assert!(pack_lane(PackedElement::F32, Value::Int(5)).is_none());
        assert!(pack_lane(PackedElement::U32, Value::Int(-1)).is_none());
        let bits = pack_lane(PackedElement::I32, Value::Int(-2147483648)).unwrap();
        assert_eq!(bits, 0x8000_0000u32);
        assert!(matches!(unpack_lane(PackedElement::I32, bits), Value::Int(-2147483648)));
    }

    #[test]
    fn count_and_capacity_rejects_a_header_longer_than_the_backing() {
        let mut data = vec![0u8; PackedF32::bytes(3).unwrap() as usize];
        assert_eq!(count_and_capacity(&data), Some((0, 3)));
        data[..4].copy_from_slice(&4u32.to_le_bytes());
        assert!(count_and_capacity(&data).is_none());
    }

    #[test]
    fn packed_float32_refusal_keeps_the_original_buffer_and_prefix() {
        let owner = Owner::allocate(PackedPlace::new(41, 0).unwrap(), 8).unwrap();
        let weak = Rc::downgrade(&owner.storage);
        let mut data = owner.storage.borrow_mut();
        assert_eq!(data.len(), 36);
        assert_eq!(count_and_capacity(&data), Some((0, 8)));
        for i in 0..8 {
            assert!(append(&mut data, i, 8, i as u32 + 1, |_, _| panic!("no growth")));
        }
        assert_eq!(count_and_capacity(&data), Some((8, 8)));
        let before = data.clone();
        let base = data.as_ptr();
        assert!(!append(&mut data, 8, 8, 0x8000_0000, |_, bytes| {
            assert_eq!(bytes, 68);
            false
        }));
        assert_eq!(base, data.as_ptr());
        assert_eq!(*data, before);
        assert!(append(&mut data, 8, 8, 0x8000_0000, try_grow_bytes));
        assert_eq!(count_and_capacity(&data), Some((9, 16)));
        assert_eq!(&data[4..36], &before[4..]);
        assert_eq!(&data[36..40], &[0, 0, 0, 128]);
        assert_eq!(&data[40..], &[0; 28]);
        drop(data);
        assert!(Rc::ptr_eq(&owner.storage, &weak.upgrade().unwrap()));
        assert_eq!(Rc::strong_count(&owner.storage), 1);
        drop(owner);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn storage_separates_four_byte_header_from_four_byte_stride_payload() {
        assert_eq!(PackedF32::HEADER, 4);
        assert_eq!(PackedF32::WIDTH, 4);
        for cap in [0, 1, 3, 8] {
            assert_eq!(PackedF32::bytes(cap), Some(PackedF32::HEADER + cap * PackedF32::WIDTH));
        }
        let owner = Owner::allocate(PackedPlace::new(41, 0).unwrap(), 3).unwrap();
        let mut data = owner.storage.borrow_mut();
        assert_eq!(data.len(), (PackedF32::HEADER + 3 * PackedF32::WIDTH) as usize);
        // The count lives in the four-byte header; lane i starts at 4 + 4*i.
        data[..4].copy_from_slice(&2u32.to_le_bytes());
        let lane0 = (PackedF32::HEADER + 0 * PackedF32::WIDTH) as usize;
        let lane1 = (PackedF32::HEADER + 1 * PackedF32::WIDTH) as usize;
        data[lane0..lane0 + 4].copy_from_slice(&0x3f80_0000u32.to_le_bytes());
        data[lane1..lane1 + 4].copy_from_slice(&0x4000_0000u32.to_le_bytes());
        assert_eq!(count_and_capacity(&data), Some((2, 3)));
        // Zeroing the payload must not touch the header count.
        for slot in data[PackedF32::HEADER as usize..].iter_mut() {
            *slot = 0;
        }
        assert_eq!(u32::from_le_bytes(data[..4].try_into().unwrap()), 2);
    }

    #[test]
    fn growth_keeps_the_same_owner_storage_alive_and_preserves_prefix() {
        let owner = Owner::allocate(PackedPlace::new(41, 0).unwrap(), 1).unwrap();
        let weak = Rc::downgrade(&owner.storage);
        let storage = Rc::clone(&owner.storage);
        {
            let mut data = storage.borrow_mut();
            assert!(append(&mut data, 0, 1, 0x3f80_0000, try_grow_bytes));
            assert!(append(&mut data, 1, 1, 0x4000_0000, try_grow_bytes));
            assert_eq!(count_and_capacity(&data), Some((2, 2)));
            assert_eq!(&data[4..8], &0x3f80_0000u32.to_le_bytes());
            assert_eq!(&data[8..12], &0x4000_0000u32.to_le_bytes());
        }
        // The original owner still owns the grown buffer; growth does not
        // hand the storage to a fresh allocation or release the owner.
        assert!(weak.upgrade().is_some());
        assert_eq!(Rc::strong_count(&storage), 2);
        drop(storage);
        assert!(Rc::ptr_eq(&owner.storage, &weak.upgrade().unwrap()));
        drop(owner);
        assert!(weak.upgrade().is_none());
    }
}
