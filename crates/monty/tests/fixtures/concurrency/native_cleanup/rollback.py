# ruff: noqa: F821
import asyncio


async def main():
    try:
        try:
            raise ValueError('payment failed')
        finally:
            try:
                await exchange('rollback')
                raise RuntimeError('rollback failed')
            finally:
                await exchange('release')
    except asyncio.CancelledError as signal:
        assert str(signal) == 'stop'
        await exchange('recovery')
        return 'recovered'


asyncio.run(main())
