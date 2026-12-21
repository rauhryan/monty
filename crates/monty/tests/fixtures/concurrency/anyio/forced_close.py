import asyncio
import json
from typing import TYPE_CHECKING

import anyio.lowlevel
from anyio import CancelScope, aclose_forcefully
from anyio.lowlevel import cancel_shielded_checkpoint, checkpoint

if TYPE_CHECKING:

    async def exchange(label: str) -> str:
        raise NotImplementedError


class Resource:
    def __init__(self, mode: str, events: list[str], failure: ValueError) -> None:
        self.mode = mode
        self.events = events
        self.failure = failure

    async def aclose(self) -> None:
        self.events.append(self.mode)
        try:
            if self.mode == 'fail':
                raise self.failure
            if self.mode == 'cancel':
                await checkpoint()
                raise AssertionError('forced close continued past a checkpoint')
            if self.mode == 'wait':
                await cancel_shielded_checkpoint()
                with CancelScope(shield=True):
                    self.events.append(await exchange('release'))
            self.events.append('closed')
        except asyncio.CancelledError:
            self.events.append('cancelled')
            raise
        finally:
            self.events.append('finally')


async def main() -> str:
    events: list[str] = []
    failure = ValueError('close failed')
    assert await exchange('before') == 'ok'
    for mode in ['immediate', 'cancel', 'fail', 'wait']:
        resource = Resource(mode, events, failure)
        try:
            await aclose_forcefully(resource=resource)
        except ValueError as caught:
            assert caught is failure
            events.append('original error')
        await anyio.lowlevel.checkpoint()
        events.append('after')
    assert await exchange('after') == 'ok'
    from anyio import lowlevel
    from anyio.lowlevel import checkpoint as again

    assert lowlevel is anyio.lowlevel and again is checkpoint
    return json.dumps(events)


trace = asyncio.run(main())
trace
