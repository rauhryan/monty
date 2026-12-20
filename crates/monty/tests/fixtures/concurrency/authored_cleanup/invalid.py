from cleanup import Cleanup


async def requires_argument(label: str) -> None:
    pass


Cleanup().defer('always', requires_argument)
