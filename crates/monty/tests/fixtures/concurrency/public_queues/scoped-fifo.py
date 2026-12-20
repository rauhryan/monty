import asyncio
import json

TRACE = []


async def producer(q, value):
    await q.put(value)
    TRACE.append(value)


async def parent():
    q = asyncio.Queue(1)
    await q.put('seed')
    scope = Scope()
    async with scope:
        a = scope.spawn(producer(q, 'A'))
        b = scope.spawn(producer(q, 'B'))
        await exchange('full')
        values = [await q.get(), await q.get(), await q.get()]
        await a
        await b
    larger = asyncio.Queue(3)
    for value in [1, 2, 3]:
        await larger.put(value)
    await exchange('contents')
    values.append([await larger.get(), await larger.get(), await larger.get()])
    return json.dumps({'values': values, 'puts': TRACE})


asyncio.run(parent())
