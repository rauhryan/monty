import asyncio
import json
from typing import TYPE_CHECKING

from anyio import CancelScope

if TYPE_CHECKING:

    async def exchange(label: str) -> str:
        raise NotImplementedError


async def main() -> str:
    scope = CancelScope()

    async def trigger() -> None:
        await exchange('control')
        scope.cancel()

    try:
        with scope:
            task = asyncio.create_task(trigger())
            try:
                await exchange('work')
                raise AssertionError('work returned')
            finally:
                with CancelScope(shield=True):
                    assert await exchange('release') == 'released'
    except asyncio.CancelledError:
        assert not scope.cancel_called and not scope.cancelled_caught
        return json.dumps('host')
    assert scope.cancel_called and scope.cancelled_caught
    await task
    return json.dumps('guest')


asyncio.run(main())
