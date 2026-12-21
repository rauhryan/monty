import asyncio
import json
from typing import TYPE_CHECKING

from anyio import CancelScope, aclose_forcefully
from anyio.lowlevel import cancel_shielded_checkpoint, checkpoint

if TYPE_CHECKING:

    async def exchange(label: str) -> str:
        raise NotImplementedError


class Resource:
    async def aclose(self) -> None:
        await cancel_shielded_checkpoint()
        with CancelScope(shield=True):
            assert await exchange('release') == 'released'


async def main() -> str:
    scope = CancelScope()
    original: asyncio.CancelledError | None = None

    async def trigger() -> None:
        await exchange('control')
        scope.cancel()

    try:
        with scope:
            task = asyncio.create_task(trigger())
            try:
                await exchange('work')
                raise AssertionError('work returned')
            except asyncio.CancelledError as signal:
                original = signal
                raise
            finally:
                await aclose_forcefully(Resource())
                if scope.cancel_called:
                    try:
                        await checkpoint()
                        raise AssertionError('lost guest cancellation')
                    except asyncio.CancelledError as repeated:
                        assert repeated is original
    except asyncio.CancelledError as caught:
        assert caught is original
        assert not scope.cancel_called and not scope.cancelled_caught
        return json.dumps('host')
    assert scope.cancel_called and scope.cancelled_caught
    await task
    return json.dumps('guest')


asyncio.run(main())
