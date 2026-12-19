# ruff: noqa: F821
import asyncio

TRACE = []


async def cancel_during_cleanup(mode):
    token = []
    token.append(token)
    original = TypeError(token)
    alias = original
    try:
        try:
            raise original
        finally:
            assert original is alias
            await exchange('cleanup')
            assert original is alias
    except asyncio.CancelledError as signal:
        assert str(signal) == 'FIRST'
        TRACE.append('caught')
        if mode == 'uncaught':
            raise
        await exchange('recovery')
        nested = []
        for i in range(32):
            nested = [nested]
        result = [[42], token, nested]
        if mode == 'later':
            try:
                return result
            finally:
                raise TypeError('LATER')
        return result
