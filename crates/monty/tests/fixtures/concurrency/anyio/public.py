import asyncio

import anyio.lowlevel
from anyio import CancelScope, create_task_group, get_cancelled_exc_class
from anyio.lowlevel import cancel_shielded_checkpoint, checkpoint


async def exercise() -> list[str]:
    events: list[str] = []
    assert get_cancelled_exc_class() is asyncio.CancelledError

    async def child(label: str) -> None:
        await asyncio.sleep(0)
        events.append(label)

    group = create_task_group()
    async with group:
        group.start_soon(child, 'child')
    events.append('drained')
    assert not group.cancel_scope.cancel_called
    try:
        async with group:
            events.append('group reused')
    except RuntimeError as error:
        assert type(error) is RuntimeError
        events.append('group closed')

    ready: asyncio.Queue[str] = asyncio.Queue()
    async with create_task_group() as nested:

        async def parent() -> None:
            try:
                nested.start_soon(child, 'grandchild')
            except RuntimeError as error:
                events.append(str(error))
            await ready.put('ready')

        nested.start_soon(parent)
        assert await ready.get() == 'ready'
    events.append('nested drained')

    failure = ValueError('child failed')

    async def fail() -> None:
        raise failure

    try:
        async with create_task_group() as failing:
            failing.start_soon(fail)
    except Exception as error:
        if isinstance(error, RuntimeError):
            assert len(error.args) == 1
            errors = error.args[0]
        else:
            errors = getattr(error, 'exceptions', None)
        assert isinstance(errors, tuple)
        assert len(errors) == 1 and errors[0] is failure
        events.append(type(error).__name__)

    scope = CancelScope()
    with scope:
        try:
            with scope:
                events.append('scope reentered')
        except RuntimeError as error:
            assert str(error) == "Each CancelScope may only be used for a single 'with' block"
            events.append('active scope rejected')
    try:
        with scope:
            events.append('scope reused')
    except RuntimeError as error:
        assert str(error) == "Each CancelScope may only be used for a single 'with' block"
        events.append('scope closed')

    with CancelScope() as outer:
        outer.cancel()
        with CancelScope(shield=True) as protected:
            await asyncio.sleep(0)
            events.append('shielded')
        assert protected.shield and not protected.cancel_called and not protected.cancelled_caught
        try:
            await asyncio.sleep(0)
        except asyncio.CancelledError:
            events.append('caught')
        await asyncio.sleep(0)
        events.append('missed repeated cancellation')
    assert outer.cancel_called and outer.cancelled_caught
    events.append('suppressed')

    with CancelScope(shield=True) as own:
        own.cancel()
        await asyncio.sleep(0)
        events.append('shield hid its own cancellation')
    assert own.cancel_called and own.cancelled_caught
    events.append('own cancellation')

    with CancelScope() as handled:
        handled.cancel()
        try:
            await asyncio.sleep(0)
        except asyncio.CancelledError:
            events.append('handled')
    assert handled.cancel_called and not handled.cancelled_caught
    await asyncio.sleep(0)
    events.append('after')

    async def marker(label: str) -> None:
        events.append(label)

    first = asyncio.create_task(marker('ready'))
    assert not first.done()
    await anyio.lowlevel.checkpoint()
    assert first.done()
    events.append('resumed')

    async def scoped_child() -> str:
        return 'child ran'

    outside = asyncio.create_task(marker('ready under shield'))
    assert not outside.done()
    with CancelScope() as pending:
        inside = asyncio.create_task(scoped_child())
        pending.cancel()
        await cancel_shielded_checkpoint()
        assert outside.done() and inside.done()
        events.append('child cancelled' if inside.cancelled() else inside.result())
        with CancelScope(shield=True):
            await checkpoint()
            events.append('nested shield')
        await checkpoint()
        events.append('missed pending cancellation')
    assert pending.cancel_called and pending.cancelled_caught
    events.append('pending suppressed')
    return events


trace = asyncio.run(exercise())
trace
