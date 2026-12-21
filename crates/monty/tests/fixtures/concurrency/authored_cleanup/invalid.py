from cleanup import Cleanup, workers


async def requires_argument(label: str) -> None:
    pass


Cleanup().defer('always', requires_argument)


async def invalid_start() -> None:
    async with workers() as scope:
        await scope.start(requires_argument)
