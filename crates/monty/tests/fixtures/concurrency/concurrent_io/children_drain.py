import asyncio
import json

TRACE = []


async def operation(label):
    try:
        await exchange(label)
    except asyncio.CancelledError:
        TRACE.append('cancel-' + label)
    finally:
        await exchange('cleanup-' + label)
        TRACE.append('drain-' + label)


async def parent():
    scope = Scope()
    async with scope:
        scope.spawn(operation('A'))
        scope.spawn(operation('B'))
        await exchange('exit')
    TRACE.append('parent-cleanup')
    return json.dumps({'trace': TRACE, 'errors': [str(error) for error in scope.errors]})


asyncio.run(parent())
