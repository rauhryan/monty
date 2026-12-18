import asyncio
import json

TRACE = []


async def consumer(q, label):
    try:
        value = await asyncio._queue_get(q)
        TRACE.append([label, value])
    except asyncio.CancelledError as error:
        TRACE.append([label, str(error)])


async def parent():
    q = asyncio._queue(2)
    scope = Scope()
    async with scope:
        a = scope.spawn(consumer(q, 'A'))
        b = scope.spawn(consumer(q, 'B'))
        c = scope.spawn(consumer(q, 'C'))
        await exchange('empty')
        scope.cancel(b)
        try:
            await b
        except asyncio.CancelledError:
            pass
        await asyncio._queue_put(q, 'one')
        await asyncio._queue_put(q, 'two')
        await a
        await c
    return json.dumps(TRACE)


asyncio.run(parent())
