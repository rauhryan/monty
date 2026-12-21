import asyncio
from typing import TYPE_CHECKING

from cleanup import workers

if TYPE_CHECKING:
    from cleanup import Started


async def main() -> list[str]:
    signal = asyncio.CancelledError('stopped before startup')
    errors: list[str] = []

    async def silent(started: Started) -> None:
        pass

    async def twice(started: Started) -> None:
        await started('first')
        await started('second')

    async def stopped(started: Started) -> None:
        raise signal

    for child in [silent, twice, stopped]:
        try:
            async with workers() as scope:
                await scope.start(child)
        except RuntimeError as error:
            failures = error.args[0]
            assert len(failures) == 1
            errors.append(str(failures[0]))
        except asyncio.CancelledError as caught:
            assert caught is signal
            errors.append(str(caught))
    return errors


asyncio.run(main())
