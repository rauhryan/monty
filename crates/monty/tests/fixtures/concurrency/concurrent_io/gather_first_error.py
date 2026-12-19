import asyncio
import json

TRACE = []


async def operation(label):
    try:
        await exchange(label)
        if label == 'A':
            raise ValueError('first-error')
    finally:
        await exchange('cleanup-' + label)
        TRACE.append('cleaned-' + label)
        if label == 'B':
            raise ValueError('cleanup-B-failure')


async def group():
    await asyncio.gather(operation('A'), operation('B'))


async def parent():
    scope = Scope()
    async with scope:
        handle = scope.spawn(group())
        try:
            await handle
        except ValueError as error:
            TRACE.append(str(error))
        await exchange('continue')
    TRACE.append('parent-cleanup')
    await exchange('parent-cleanup')
    return json.dumps({'trace': TRACE, 'errors': [str(e) for e in scope.errors]})


asyncio.run(parent())
