import asyncio
from contextlib import asynccontextmanager
from typing import TYPE_CHECKING

from anyio import create_task_group

if TYPE_CHECKING:
    from collections.abc import AsyncIterator, Awaitable, Callable
    from types import TracebackType
    from typing import Literal, Self

    Started = Callable[[str], Awaitable[None]]


class Cleanup:
    def __init__(self) -> None:
        self.callbacks: list[tuple[str, Callable[[], Awaitable[None]]]] = []
        self.failures: list[str] = []

    def defer(
        self, when: Literal['always', 'success', 'failure', 'cancel'], callback: Callable[[], Awaitable[None]]
    ) -> None:
        self.callbacks.append((when, callback))

    async def __aenter__(self) -> Self:
        return self

    async def __aexit__(
        self, exc_type: type[BaseException] | None, exc: BaseException | None, tb: TracebackType | None
    ) -> None:
        outcome = 'success' if exc is None else 'failure'
        if isinstance(exc, asyncio.CancelledError):
            outcome = 'cancel'
        cancelled = None
        first_failure = None
        while self.callbacks:
            when, callback = self.callbacks.pop()
            if when in ('always', outcome):
                try:
                    await callback()
                except asyncio.CancelledError as signal:
                    if cancelled is None:
                        cancelled = signal
                except Exception as error:
                    self.failures.append(str(error))
                    if first_failure is None:
                        first_failure = error
        if cancelled is not None:
            raise cancelled
        if exc is None and first_failure is not None:
            raise first_failure


class Workers:
    def __init__(self) -> None:
        self.group = create_task_group()
        self.cleanup = Cleanup()

    async def start(self, child: Callable[[Started], Awaitable[None]]) -> str:
        ready: asyncio.Queue[str | asyncio.CancelledError] = asyncio.Queue(1)
        reported = False

        async def started(token: str) -> None:
            nonlocal reported
            if reported:
                raise RuntimeError('duplicate startup acknowledgement')
            reported = True
            await ready.put(token)

        async def launch() -> None:
            try:
                await child(started)
            except asyncio.CancelledError as signal:
                # A cancelled child alone does not interrupt the group owner.
                if not reported:
                    await ready.put(signal)
                raise
            if not reported:
                raise RuntimeError('child exited before startup')

        self.group.start_soon(launch)
        message = await ready.get()
        if isinstance(message, asyncio.CancelledError):
            raise message
        return message


@asynccontextmanager
async def workers() -> AsyncIterator[Workers]:
    scope = Workers()
    # Drain the children before selecting the parent's cleanup actions.
    async with scope.cleanup:
        async with scope.group:
            yield scope
