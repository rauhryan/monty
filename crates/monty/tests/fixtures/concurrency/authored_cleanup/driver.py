# ruff: noqa: F821
import asyncio

import anyio
from cleanup import Cleanup


async def main() -> str:
    completed: list[str] = []
    captured: list[object] = []
    captured.append(captured)

    async def child() -> None:
        completed.append(await exchange('child'))

    async def inner_always() -> None:
        await exchange('inner-always')

    async def inner_success() -> None:
        await exchange('inner-success')

    async def outer_always() -> None:
        assert captured[0] is captured
        await exchange('outer-always')

    async def outer_success() -> None:
        await exchange('outer-success')

    async def outer_failure() -> None:
        await exchange('outer-failure')
        raise ValueError('callback-failed')

    original = ValueError('body-original')
    outer = Cleanup()
    try:
        async with outer:
            outer.defer('always', outer_always)
            outer.defer('failure', outer_failure)
            outer.defer('success', outer_success)
            async with Cleanup() as inner:
                inner.defer('always', inner_always)
                inner.defer('success', inner_success)
                async with anyio.create_task_group() as group:
                    group.start_soon(child)
                assert len(completed) == 1
            await exchange('parent-work')
            if completed == ['failure']:
                raise original
    except ValueError as error:
        assert error is original
        assert outer.failures == ['callback-failed']
        raise
    except asyncio.CancelledError as signal:
        assert str(signal) == 'FIRST'
        raise
    assert outer.failures == []
    return 'done'


asyncio.run(main())
