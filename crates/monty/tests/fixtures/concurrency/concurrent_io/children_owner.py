import asyncio


async def fail(label):
    raise ValueError(label)


async def foreign(handle):
    try:
        await handle
    except ValueError as error:
        assert str(error) == 'foreign child handle'
    else:
        raise AssertionError('foreign join succeeded')
    try:
        asyncio._cancel(handle)
    except ValueError as error:
        assert str(error) == 'foreign child handle'
    else:
        raise AssertionError('foreign cancel succeeded')


async def parent():
    scope = Scope()
    async with scope:
        first = scope.spawn(fail('first'))
        scope.spawn(fail('second'))
        await scope.spawn(foreign(first))
        await exchange('exit')
    assert [str(error) for error in scope.errors] == ['first', 'second']
    async with Scope():
        await foreign(first)


asyncio.run(parent())
