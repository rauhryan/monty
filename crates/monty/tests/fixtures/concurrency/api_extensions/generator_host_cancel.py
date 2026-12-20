# ruff: noqa: F821
import asyncio
import json


def leaf(signals):
    try:
        yield exchange('body')
    except asyncio.CancelledError as signal:
        signals.append(signal)
        try:
            raise
        finally:
            assert (yield exchange('cleanup')) == 'ok'


def delegate(signals):
    try:
        yield from leaf(signals)
    except asyncio.CancelledError as signal:
        assert signal is signals[0]
        assert str(signal) == 'FIRST'
        signals.append(signal)


async def main():
    signals = []
    try:
        await asyncio.gather(delegate(signals))
    except asyncio.CancelledError as signal:
        assert str(signal) == 'FIRST'
    else:
        assert False, 'gather escaped host cancellation'
    assert len(signals) == 2
    return json.dumps('suppressed')


asyncio.run(main())
