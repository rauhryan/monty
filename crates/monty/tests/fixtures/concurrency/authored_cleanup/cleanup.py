import asyncio
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable
    from types import TracebackType
    from typing import Literal, Self


class Cleanup:
    def __init__(self) -> None:
        self.callbacks: list[tuple[str, Callable[[], Awaitable[None]]]] = []
        self.failures: list[str] = []

    def defer(self, when: Literal['always', 'success', 'failure'], callback: Callable[[], Awaitable[None]]) -> None:
        self.callbacks.append((when, callback))

    async def __aenter__(self) -> Self:
        return self

    async def __aexit__(
        self, exc_type: type[BaseException] | None, exc: BaseException | None, tb: TracebackType | None
    ) -> None:
        outcome = 'success' if exc is None else 'failure'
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
