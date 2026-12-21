//! AnyIO task groups, cancellation scopes and cleanup over the asyncio scheduler.
//! Lexical cancellation scopes use task/run-owned native scheduler ancestry.

use crate::{
    args::{ArgValues, FromArgs},
    builtins::Builtins,
    bytecode::{CallResult, VM},
    defer_drop,
    exception_private::RunResult,
    frozen::FrozenFunction,
    intern::StaticStrings,
    modules::{ModuleFunctions, asyncio::AsyncioFunctions},
    types::{Module, PyTrait, Tuple, Type},
    value::Value,
};

/// Named identities persist in captured module values and frozen frames.
#[monty_macros::explicit_discriminants(checksum = 0x3707_4a11_9d77_eb7a)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display, serde::Serialize, serde::Deserialize)]
#[strum(serialize_all = "snake_case")]
pub(crate) enum AnyioFunctions {
    CreateTaskGroup = 0,
    StartSoon = 1,
    CancelScope = 2,
    ScopeCancel = 3,
    ScopeEnter = 4,
    ScopeExit = 5,
    GetCancelledExcClass = 6,
    AcloseForcefully = 7,
    Checkpoint = 8,
    CancelShieldedCheckpoint = 9,
}

/// As with `os.path`, both import forms share one cached child module.
pub(crate) fn create_module(vm: &mut VM<'_>) -> Module {
    let mut module = Module::new(StaticStrings::Anyio, vm.interns);
    let lowlevel = vm
        .import_native(StaticStrings::AnyioLowlevel)
        .expect("anyio.lowlevel is native");
    module.set_attr(StaticStrings::Lowlevel, Value::Ref(lowlevel), vm);
    for (name, function) in [
        (StaticStrings::CreateTaskGroup, AnyioFunctions::CreateTaskGroup),
        (StaticStrings::CancelScope, AnyioFunctions::CancelScope),
        (StaticStrings::AcloseForcefully, AnyioFunctions::AcloseForcefully),
        (
            StaticStrings::GetCancelledExcClass,
            AnyioFunctions::GetCancelledExcClass,
        ),
    ] {
        module.set_attr(name, Value::ModuleFunction(ModuleFunctions::Anyio(function)), vm);
    }
    module
}

/// The two checkpoints delegate to the same sleep and scope operations as guest code.
pub(crate) fn create_lowlevel_module(vm: &mut VM<'_>) -> Module {
    let mut module = Module::new(StaticStrings::AnyioLowlevel, vm.interns);
    for (name, function) in [
        (StaticStrings::Checkpoint, AnyioFunctions::Checkpoint),
        (
            StaticStrings::CancelShieldedCheckpoint,
            AnyioFunctions::CancelShieldedCheckpoint,
        ),
    ] {
        module.set_attr(name, Value::ModuleFunction(ModuleFunctions::Anyio(function)), vm);
    }
    module
}

#[derive(FromArgs)]
#[from_args(name = "aclose_forcefully", style = def)]
struct AcloseForcefullyArgs {
    resource: Value,
}

/// Report Python signature errors for both zero-argument coroutine functions.
#[derive(FromArgs)]
#[from_args(name = dynamic, style = def)]
struct CheckpointArgs {}

/// Bind both direct and extracted methods without retaining borrowed arguments.
#[derive(FromArgs)]
#[from_args(name = "start_soon", style = def)]
struct StartSoonArgs {
    #[from_args(pos_only, static_string = "Group")]
    group: Value,
    #[from_args(static_string = "Func")]
    func: Value,
    #[from_args(varargs)]
    args: Vec<Value>,
}

/// Bounded constructor: deadlines and writable shield are later work.
#[derive(FromArgs)]
#[from_args(name = "CancelScope", style = def)]
struct ScopeArgs {
    #[from_args(kw_only, default = Value::Bool(false))]
    shield: Value,
}

#[derive(FromArgs)]
#[from_args(name = "__exit__", style = def)]
struct ScopeExitArgs {
    #[from_args(pos_only)]
    scope: Value,
    #[from_args(pos_only)]
    exc_type: Value,
    #[from_args(pos_only)]
    exc_value: Value,
    #[from_args(pos_only)]
    traceback: Value,
}

/// Dispatch authoring calls into native group and lexical scope state.
pub(crate) fn call(vm: &mut VM<'_>, function: AnyioFunctions, args: ArgValues) -> RunResult<CallResult> {
    match function {
        AnyioFunctions::AcloseForcefully => {
            let AcloseForcefullyArgs { resource } = AcloseForcefullyArgs::from_args(args, vm)?;
            let scope = Value::ModuleFunction(ModuleFunctions::Anyio(AnyioFunctions::CancelScope));
            vm.frozen_awaitable(FrozenFunction::AcloseForcefully, vec![resource, scope], false)
                .map(CallResult::Value)
        }
        AnyioFunctions::Checkpoint => {
            CheckpointArgs::from_args(args, vm, "checkpoint")?;
            let sleep = Value::ModuleFunction(ModuleFunctions::Asyncio(AsyncioFunctions::Sleep));
            vm.frozen_awaitable(FrozenFunction::Checkpoint, vec![sleep], false)
                .map(CallResult::Value)
        }
        AnyioFunctions::CancelShieldedCheckpoint => {
            CheckpointArgs::from_args(args, vm, "cancel_shielded_checkpoint")?;
            let sleep = Value::ModuleFunction(ModuleFunctions::Asyncio(AsyncioFunctions::Sleep));
            let scope = Value::ModuleFunction(ModuleFunctions::Anyio(AnyioFunctions::CancelScope));
            vm.frozen_awaitable(FrozenFunction::CancelShieldedCheckpoint, vec![sleep, scope], false)
                .map(CallResult::Value)
        }
        AnyioFunctions::CreateTaskGroup => {
            args.check_zero_args("create_task_group", vm.heap)?;
            Ok(CallResult::Value(vm.new_task_group(true)))
        }
        AnyioFunctions::StartSoon => {
            let StartSoonArgs { group, func, args } = StartSoonArgs::from_args(args, vm)?;
            // Binding owns all incoming values. The tuple and frozen frame take
            // those roots even if admission or the user callable later fails.
            let args = Tuple::allocate(args.into_iter().collect(), vm.heap);
            vm.call_frozen_exact(
                FrozenFunction::AnyioStartSoon,
                [
                    group,
                    func,
                    args,
                    Value::ModuleFunction(ModuleFunctions::AnyioCheckGroup),
                    Value::ModuleFunction(ModuleFunctions::Asyncio(AsyncioFunctions::GroupCreateTask)),
                ],
            )
        }
        AnyioFunctions::CancelScope => {
            let ScopeArgs { shield } = ScopeArgs::from_args(args, vm)?;
            defer_drop!(shield, vm);
            let shield = shield.py_bool_sync(vm)?;
            Ok(CallResult::Value(vm.new_anyio_scope(shield)?))
        }
        AnyioFunctions::ScopeEnter => {
            let scope = args.get_one_arg("__enter__", vm.heap)?;
            defer_drop!(scope, vm);
            let Value::Ref(id) = scope else { unreachable!() };
            vm.anyio_scope_context(*id, None, true)
        }
        AnyioFunctions::ScopeExit => {
            let ScopeExitArgs {
                scope,
                exc_type,
                exc_value,
                traceback,
            } = ScopeExitArgs::from_args(args, vm)?;
            defer_drop!(scope, vm);
            defer_drop!(exc_type, vm);
            defer_drop!(exc_value, vm);
            defer_drop!(traceback, vm);
            let Value::Ref(id) = scope else { unreachable!() };
            let exc = if let Value::Ref(id) = exc_value {
                Some(*id)
            } else {
                None
            };
            vm.anyio_scope_context(*id, exc, false)
        }
        AnyioFunctions::ScopeCancel => {
            let scope = args.get_one_arg("cancel", vm.heap)?;
            defer_drop!(scope, vm);
            let Value::Ref(id) = scope else { unreachable!() };
            vm.cancel_anyio_scope(*id)?;
            Ok(CallResult::Value(Value::None))
        }
        AnyioFunctions::GetCancelledExcClass => {
            args.check_zero_args("get_cancelled_exc_class", vm.heap)?;
            Ok(CallResult::Value(Value::Builtin(Builtins::Type(Type::CancelledError))))
        }
    }
}

/// Admission is checked before calling authored code, including bound methods.
pub(crate) fn check_group(vm: &mut VM<'_>, args: ArgValues) -> RunResult<CallResult> {
    let group = args.get_one_arg("AnyIO group admission", vm.heap)?;
    defer_drop!(group, vm);
    let Value::Ref(id) = group else {
        unreachable!("frozen group receiver")
    };
    vm.check_group_admission(*id)?;
    Ok(CallResult::Value(Value::None))
}

/// Enter the cancelled scope when the coroutine runs, in the task doing the close.
pub(crate) const ACLOSE_FORCEFULLY_SOURCE: &str = "
async def aclose_forcefully(resource, CancelScope):
    with CancelScope() as closing:
        closing.cancel()
        await resource.aclose()
";

pub(crate) const CHECKPOINT_SOURCE: &str = "
async def checkpoint(sleep):
    await sleep(0)
";

pub(crate) const CANCEL_SHIELDED_CHECKPOINT_SOURCE: &str = "
async def cancel_shielded_checkpoint(sleep, CancelScope):
    with CancelScope(shield=True):
        await sleep(0)
";
