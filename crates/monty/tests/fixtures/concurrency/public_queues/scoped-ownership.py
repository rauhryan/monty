import asyncio


async def blocked(q, value, put):
    try:
        if put:
            await q.put(value)
        else:
            await q.get()
    finally:
        await exchange('cleanup')


async def parent():
    q = asyncio.Queue(1)
    empty = asyncio.Queue(1)
    cycle = [q, empty]
    cycle.append(cycle)
    await q.put(cycle)
    async with Scope() as scope:
        scope.spawn(blocked(q, cycle, True))
        scope.spawn(blocked(empty, cycle, False))
        try:
            await exchange('body')
        except asyncio.CancelledError:
            pass
    assert await q.get() is cycle
    q = empty = cycle = scope = None
    await exchange('parent-cleanup')


asyncio.run(parent())
