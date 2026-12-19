//! Public async objects share a snapshot representation with external futures.
//! Resolve methods once for both the direct-call opcode and extracted bound methods.

use super::ExternalFuture;
use crate::{
    args::ArgValues,
    bytecode::{CallResult, VM},
    exception_private::{ExcType, ExcTypeExt, RunResult},
    heap::{DropWithContext, HeapObjectRead},
    modules::{ModuleFunctions, anyio::AnyioFunctions, asyncio::AsyncioFunctions},
    types::{Type, bind_method, str::PyStr},
    value::Value,
};

impl ExternalFuture {
    /// A miss reports the Python receiver name. Private queues and host futures
    /// must never acquire the public methods merely by sharing a heap variant.
    fn public_method(&self, name: &str) -> Result<ModuleFunctions, &'static str> {
        if self.public_task.is_some() {
            // Both task layouts use the native Task descriptors.
            return Err("Task");
        }
        if self.queue.as_ref().is_some_and(|q| q.public_maxsize.is_some()) {
            return Ok(ModuleFunctions::Asyncio(match name {
                "put" => AsyncioFunctions::QueuePut,
                "get" => AsyncioFunctions::QueueGet,
                "qsize" => AsyncioFunctions::QueueSize,
                "empty" => AsyncioFunctions::QueueEmpty,
                "full" => AsyncioFunctions::QueueFull,
                "task_done" => AsyncioFunctions::QueueTaskDone,
                "join" => AsyncioFunctions::QueueJoin,
                _ => return Err("Queue"),
            }));
        }
        if let Some(group) = &self.task_group {
            return match (group.anyio, name) {
                (true, "start_soon") => Ok(ModuleFunctions::Anyio(AnyioFunctions::StartSoon)),
                (false, "create_task") => Ok(ModuleFunctions::Asyncio(AsyncioFunctions::GroupCreateTask)),
                _ => Err("TaskGroup"),
            };
        }
        if self.cancel_scope.is_some() {
            return Ok(ModuleFunctions::Anyio(match name {
                "cancel" => AnyioFunctions::ScopeCancel,
                "__enter__" => AnyioFunctions::ScopeEnter,
                "__exit__" => AnyioFunctions::ScopeExit,
                _ => return Err("CancelScope"),
            }));
        }
        Err(Type::Coroutine.name())
    }
}

impl<'h> HeapObjectRead<'h, ExternalFuture> {
    /// Inspect live properties or capture the receiver for a subsequent call.
    pub(crate) fn get_async_attr(&self, vm: &VM<'h>, attr: &PyStr<'h>) -> Option<CallResult> {
        let future = self.get(vm.heap);
        let name = attr.as_str(vm);
        let value = match name {
            "maxsize" => Value::Int(future.queue.as_ref()?.public_maxsize?),
            "cancel_scope" => {
                let scope = future.task_group.as_ref().filter(|group| group.anyio)?.cancel_scope?;
                vm.heap.inc_ref(scope);
                Value::Ref(scope)
            }
            "cancel_called" => Value::Bool(future.cancel_scope.as_ref()?.cancel_called),
            "cancelled_caught" => Value::Bool(future.cancel_scope.as_ref()?.cancelled_caught),
            "shield" => Value::Bool(future.cancel_scope.as_ref()?.shield),
            _ => bind_method(&Value::ModuleFunction(future.public_method(name).ok()?), self.id(), vm),
        };
        Some(CallResult::Value(value))
    }

    /// Avoid allocating a bound method when the receiver is already on the stack.
    pub(crate) fn call_async_attr(&self, vm: &mut VM<'h>, attr: &PyStr<'h>, args: ArgValues) -> RunResult<CallResult> {
        let name = attr.as_str(vm);
        let function = match self.get(vm.heap).public_method(name) {
            Ok(function) => function,
            Err(receiver) => {
                let error = ExcType::attribute_error(receiver, name);
                args.drop_with(vm);
                return Err(error);
            }
        };
        vm.heap.inc_ref(self.id());
        function.call(vm, args.prepend(Value::Ref(self.id())))
    }
}
