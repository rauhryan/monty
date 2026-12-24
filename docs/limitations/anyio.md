# Supplied `anyio` subset

Native and Wasm workers supply `anyio.create_task_group`, `CancelScope`, `get_cancelled_exc_class`
and `aclose_forcefully`, plus two [checkpoints](#checkpoints) in `anyio.lowlevel`.
Imports under `anyio` never fall back to files from another installation.
Use the supported [asyncio entry](asyncio.md#module-surface); `anyio.run` is absent.
The type checker includes stubs for this subset.

## Forced close

`await anyio.aclose_forcefully(resource)` calls `resource.aclose()` once inside an already cancelled scope.
Code before the first checkpoint runs. An unshielded checkpoint delivers cancellation.
The scope suppresses its own cancellation on exit, so the caller can continue.
Other exceptions propagate unchanged.

If cleanup must wait for a host reply, enter `CancelScope(shield=True)` before making the call.
A host must still answer it, even during forced close.
The helper sets no deadline.

AnyIO 4.14.2 annotates the argument as `anyio.abc.AsyncResource`.
Monty checks for an `async def aclose(self) -> None` method.
A class can satisfy that requirement without inheriting from a base class.
A synchronous method returning `None` fails type checking.

## Checkpoints

`await anyio.lowlevel.checkpoint()` gives other ready tasks a turn and checks for cancellation.
`await anyio.lowlevel.cancel_shielded_checkpoint()` gives them a turn inside a temporary shield.
It leaves a pending guest cancellation for the next unshielded checkpoint.
Neither helper clears host termination. Both use [asyncio.sleep(0)](asyncio.md) and take no arguments.
`checkpoint_if_cancelled` is unavailable.

## Task-group restrictions

Only the task that entered the group can call `start_soon`.
If a child tries to add work to its own group, Monty raises `RuntimeError: TaskGroup admission is closed or foreign`.
AnyIO 4.14.2 on asyncio lets the child start another child.
The group can be entered only once.
`start_soon` requires a callable producing a new ordinary coroutine, accepts positional arguments and returns None.
The `name` keyword, `start`, `task_status`, backend selection and the `anyio.abc` classes are absent.
General introspection and signature/error-message parity are unsupported.
`cancel_scope` becomes available when the group is entered.

Failures use the actual-exception `RuntimeError` tuple described in the [asyncio group subset](asyncio.md#public-taskgroup-subset).
They do not produce upstream `ExceptionGroup` objects.
Group failure and host/native task cancellation retain the [asyncio platform policies](asyncio.md), including
native automatic cleanup protection and sticky first host termination.
Failure-driven group cancellation does not implement upstream repeated level cancellation.

## Cancellation scope differences

`CancelScope(*, shield=False)` requires an active supported `asyncio.run`.
Deadlines and writable shield attributes are unsupported.
A scope belongs to the task/run that constructs it; another task cannot enter or exit it.
Cancellation requests from another task in the same active run are permitted; requests outside that run are rejected.
Scopes are single-use and must exit in lexical LIFO order.
AnyIO 4.14.2 on asyncio rejects entering an active scope twice but permits reuse after a completed block.
Cancelling before entry or after exit is permitted; repeated cancellation is idempotent.
`cancel_called` records a request to cancel that scope.
`cancelled_caught` becomes true when the scope suppresses its own cancellation on exit.
A caught cancellation followed by normal scope exit does not set `cancelled_caught`.
Ordinary errors, even identically worded errors, are not suppressed.

Guest cancellation repeats at scheduler waits, host function admission and task activation while its source scope is active.
Directly awaiting a coroutine enters its body in the same task.
It can run synchronous code and install cleanup before the first checkpoint, such as `await asyncio.sleep(0)`.
Awaiting a task handle is a checkpoint even if its result is ready.
A lexical shield masks ancestor guest scopes, including inherited group ancestry, but never its own cancellation.
Group children inherit ancestry through the group scope, excluding temporary scopes entered later by their owner.
A task created with `asyncio.create_task` inherits the creator's active scopes in Monty.
Cancelling one of those scopes can prevent the child from starting, even if the parent later shields its own checkpoint.
On CPython with AnyIO 4.14.2, a task created directly with `asyncio.create_task` does not join the scope.
Ending an inherited shield wakes newly cancellable blocked waits.
Exiting the shield exposes pending ancestor cancellation at the next checkpoint.
Native automatic finally protection does not mask guest level cancellation; yielding guest-cancelled cleanup must
explicitly enter a shield. Group exits still drain admitted children before releasing their owner.
Host function calls are checkpoints even when called synchronously; arbitrary synchronous code is not preempted.

`get_cancelled_exc_class()` returns `asyncio.CancelledError`.
Scopes suppress only their own cancellation signal identity, not arbitrary user-raised instances of that class.
Shields do not mask the initial native host cancellation delivery, clear host cancellation, reopen host-cancelled
admission, or advance execution without host input. Native automatic cleanup protection still applies to host cancellation.
Physical disposal abandons execution without running authored cleanup.

For example, suppose the body awaits a host call and its `finally` awaits another call inside a shield.
If another task cancels the body's scope, the host can reply to the cleanup call and the scope can suppress its own cancellation.
If the host terminates execution at the same wait, the host still needs to answer the cleanup call.
Even if the guest catches that cancellation and returns a value, the terminal status is `cancelled` with the first host reason.

Other AnyIO APIs, including deadlines, `fail_after`, `move_on_after`, sleeps, streams, synchronization, threads and
backend modules, are absent.
