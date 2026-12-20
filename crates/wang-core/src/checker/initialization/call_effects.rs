//! Cold invocation identities are source facts, not runtime call permissions.
use super::{resolved_global, CheckedProject, FnDef, GlobalDef, Receiver, Res};
use crate::Type;
use std::collections::HashMap;

#[derive(Clone)]
pub(super) struct Invocation<'a> {
    pub(super) function: &'a FnDef,
    pub(super) receivers: Vec<Receiver<'a>>,
    /// A callback loaded from a global adds the target only at roots after
    /// that slot's initializer. Its ordinary operand read is checked first.
    pub(super) ready_callback: Option<&'a GlobalDef>,
}

impl<'a> Invocation<'a> {
    pub(super) fn direct(function: &'a FnDef, receivers: Vec<Receiver<'a>>) -> Self {
        Self { function, receivers, ready_callback: None }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Callback<'a> {
    pub(super) function: &'a FnDef,
    pub(super) ready_slot: Option<&'a GlobalDef>,
}

impl<'a> Callback<'a> {
    pub(super) fn invocation(self) -> Invocation<'a> {
        Invocation {
            function: self.function,
            receivers: Vec::new(),
            ready_callback: self.ready_slot,
        }
    }
}

pub(super) enum CallEffect<'a> {
    NoInvoke,
    /// Raw host and DLL bodies are outside this checked-Wang proof, not
    /// assertions of purity or of arbitrary external reentry safety.
    ExternalBoundary,
    Finite { calls: Vec<Invocation<'a>>, incomplete: bool },
    Unproven,
}

impl<'a> CallEffect<'a> {
    pub(super) fn from_calls(calls: impl IntoIterator<Item = Invocation<'a>>) -> Self {
        let mut targets = Vec::new();
        let mut incomplete = false;
        for call in calls {
            if call.function.is_extern || call.function.body.is_none() {
                incomplete = true;
            } else {
                // The calling operation determines whether the body is
                // entered. A direct call in the VM invokes its checked body;
                // launches and detached spawn do not come through here.
                targets.push(call);
            }
        }
        if targets.is_empty() {
            Self::Unproven
        } else {
            Self::Finite { calls: targets, incomplete }
        }
    }
}

pub(super) type ImmutableCallbacks<'a> = HashMap<&'a str, &'a FnDef>;

pub(super) fn immutable_callbacks(project: &CheckedProject) -> ImmutableCallbacks<'_> {
    let mut targets = ImmutableCallbacks::new();
    for slot in project.globals_in_initialization_order() {
        if slot.mutable || slot.hot {
            continue;
        }
        let Type::Fn(params, ret) = &slot.ty else { continue };
        let Some(init) = &slot.init else { continue };
        if project.types.get(init.id as usize) != Some(&slot.ty) {
            continue;
        }
        let target = match project.resolutions.get(init.id as usize) {
            Some(Res::FnRef { module, name }) => {
                project.functions.get(&format!("m{module}::{name}")).filter(|target| {
                    !target.is_async
                        && !target.is_extern
                        && target.body.is_some()
                        && target.type_params.is_empty()
                        && target.generic_instance.is_none()
                        && target.take_params.is_empty()
                        && target.mutable_params.is_empty()
                        && !target.has_payload_signature()
                        && target.ret == **ret
                        && target.params.iter().map(|(_, ty)| ty).eq(params)
                        && std::iter::once(&target.ret).chain(params.iter()).all(|ty|
                            !ty.owns_rc_handle())
                })
            }
            Some(Res::Global { .. }) => resolved_global(project, init)
                .filter(|earlier| earlier.ty == slot.ty)
                .and_then(|earlier| targets.get(earlier.key.as_str()).copied()),
            _ => None,
        };
        if let Some(target) = target {
            // Presence in this table, not spelling or module numbering,
            // establishes that an alias points to an earlier proven slot.
            targets.insert(slot.key.as_str(), target);
        }
    }
    targets
}
