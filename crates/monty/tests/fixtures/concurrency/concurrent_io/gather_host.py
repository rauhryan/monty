import asyncio
import json

TRACE = []


async def operation(label):
    try:
        await exchange(label)
    except asyncio.CancelledError as error:
        TRACE.append([label, str(error)])
    finally:
        await exchange('cleanup-' + label)
        TRACE.append('cleaned-' + label)
        if label == 'A':
            raise ValueError('cleanup-A-failure')


async def branch():
    await asyncio.gather(operation('B'))


async def group():
    await asyncio.gather(operation('A'), asyncio.gather(branch()))


async def parent():
    scope = Scope()
    async with scope:
        handle = scope.spawn(group())
        try:
            await handle
        # A child may fail during cleanup, or the host may cancel the parent.
        except (asyncio.CancelledError, ValueError) as error:
            TRACE.append(['parent', str(error)])
    TRACE.append('parent-cleanup')
    await exchange('parent-cleanup')
    return json.dumps({'trace': TRACE, 'errors': [str(e) for e in scope.errors]})


asyncio.run(parent())
