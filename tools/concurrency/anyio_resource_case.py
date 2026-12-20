"""Exercise the installed aclose_forcefully with an observable cleanup trace."""

import asyncio

from anyio import CancelScope, aclose_forcefully
from anyio.abc import AsyncResource


class ClosingResource(AsyncResource):
    def __init__(self, behavior, log):
        self.behavior = behavior
        self.log = log

    async def aclose(self) -> None:
        self.log.append('close')
        try:
            if self.behavior == 'error':
                raise ValueError('cleanup failed')
            if self.behavior == 'checkpoint':
                await asyncio.sleep(0)
            if self.behavior == 'wait':
                with CancelScope(shield=True):
                    self.log.append(await host_wait())
            self.log.append('closed')
        except asyncio.CancelledError as error:
            self.log.append(type(error).__name__)
            raise
        finally:
            self.log.append('finally')


async def exercise(behavior):
    log = []
    try:
        await aclose_forcefully(ClosingResource(behavior, log))
    except ValueError as error:
        log.append([type(error).__name__, str(error)])
    await asyncio.sleep(0)
    log.append('after')
    return log


async def host_wait() -> str:
    await asyncio.sleep(0)
    return 'host reply'
