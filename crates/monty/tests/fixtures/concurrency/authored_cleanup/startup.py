import asyncio
import json
from typing import TYPE_CHECKING

from anyio import CancelScope, aclose_forcefully
from anyio.lowlevel import cancel_shielded_checkpoint, checkpoint
from cleanup import Cleanup, workers

if TYPE_CHECKING:
    from cleanup import Started

    async def exchange(label: str) -> str:
        raise NotImplementedError


class Lease:
    async def aclose(self) -> None:
        await cancel_shielded_checkpoint()
        with CancelScope(shield=True):
            assert await exchange('release') == 'ok'


async def main() -> str:
    events: list[str] = []
    finish: asyncio.Queue[str] = asyncio.Queue()
    startup_error = ValueError('setup failed')
    child_error = ValueError('child failed')

    async def child(started: Started) -> None:
        lease = Lease()

        async def release() -> None:
            await aclose_forcefully(lease)
            events.append('released')

        try:
            async with Cleanup() as inner:
                token = await exchange('acquire')
                inner.defer('always', release)
                if await exchange('configure') == 'fail':
                    raise startup_error
                await started(token)
                if await finish.get() == 'fail':
                    raise child_error
                await checkpoint()
                events.append('worked')
        finally:
            events.append('child done')

    async def commit() -> None:
        assert await exchange('commit') == 'ok'

    async def rollback() -> None:
        assert await exchange('rollback') == 'ok'

    async def abort() -> None:
        assert await exchange('abort') == 'ok'

    async def close() -> None:
        assert events[-1] == 'child done'
        assert await exchange('close') == 'ok'

    try:
        async with workers() as scope:
            scope.cleanup.defer('always', close)
            scope.cleanup.defer('success', commit)
            scope.cleanup.defer('failure', rollback)
            scope.cleanup.defer('cancel', abort)
            assert await scope.start(child) == 'lease'
            events.append('ready')
            await finish.put(await exchange('work'))
    except RuntimeError as error:
        failures = error.args[0]
        assert len(failures) == 1
        assert failures[0] is (child_error if 'ready' in events else startup_error)
        events.append(str(failures[0]))
    except asyncio.CancelledError as signal:
        events.append(str(signal))
    return json.dumps(events)


asyncio.run(main())
