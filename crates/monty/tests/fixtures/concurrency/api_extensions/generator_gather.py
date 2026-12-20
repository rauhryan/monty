# ruff: noqa: F821
import asyncio
import json


def immediate(value):
    if False:
        yield
    return value


async def read(label):
    return await exchange(label)


def request(label):
    return (yield read(label))


def child(label):
    reply = yield from request(label)
    return label + reply


async def main():
    first = child('a')
    try:
        asyncio.gather(first, 42)
    except TypeError:
        pass
    else:
        assert False
    token = []
    values = await asyncio.gather(immediate(token), first, child('b'), first, return_exceptions=True)
    assert values[0] is token
    assert values[1:3] == ['aok', 'bok']
    assert isinstance(values[3], ValueError)
    assert str(values[3]) == 'generator already executing'
    return json.dumps('ok')


asyncio.run(main())
