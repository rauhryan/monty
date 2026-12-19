# ruff: noqa: F821
import asyncio

TRACE = []


async def trigger_chain(mode):
    try:
        try:
            if mode == 'unchained':
                raise TypeError('ROOT')
            if mode == 'cause_and_context':
                try:
                    raise KeyError('CONTEXT')
                except KeyError:
                    raise RuntimeError('ROOT') from ValueError('CAUSE')
            if mode == 'from_none':
                try:
                    raise KeyError('HIDDEN')
                except KeyError:
                    raise RuntimeError('ROOT') from None
            if mode == 'handled_history':
                try:
                    raise KeyError('HANDLED')
                except KeyError:
                    pass
                raise ValueError('ROOT')
            if mode == 'cleanup_context':
                try:
                    raise ValueError('BODY')
                finally:
                    await exchange('cleanup')
                    raise RuntimeError('CLEANUP')
            if mode == 'depth_limit':
                cause = KeyError('L5')
                for idx, exc_type in [
                    (4, LookupError),
                    (3, TypeError),
                    (2, ValueError),
                    (1, RuntimeError),
                ]:
                    try:
                        raise exc_type(f'L{idx}') from cause
                    except BaseException as err:
                        cause = err
                raise OSError('ROOT') from cause
            if mode == 'self_cycle':
                err = ValueError('SELF')
                raise err from err
            if mode == 'two_cycle':
                first = ValueError('A')
                second = TypeError('B')
                try:
                    raise first from second
                except ValueError:
                    pass
                try:
                    raise second from first
                except TypeError:
                    pass
                raise first
            if mode == 'utf8_budget':
                # Root uses its own 4096-byte cap; links share one extra 4096-byte budget.
                # Byte 1096 of link2 lands inside a 2-byte UTF-8 sequence, backing up to 1095.
                root_msg = 'R' * 4097
                link1 = ValueError('A' * 3000)
                link2 = KeyError('B' + 'é' * 600)
                link3 = LookupError('é' * 10)
                try:
                    raise link2 from link3
                except KeyError:
                    pass
                try:
                    raise link1 from link2
                except ValueError:
                    pass
                raise RuntimeError(root_msg) from link1
            if mode == 'null_and_empty':
                empty = ValueError('')
                null_msg = KeyError()
                try:
                    raise empty from null_msg
                except ValueError:
                    pass
                raise RuntimeError() from empty
            if mode == 'mixed_depth_exact':
                # Four links: cause -> context -> cause -> context (exact bound, not truncated).
                e4 = KeyError('E4')
                try:
                    raise e4
                except KeyError:
                    try:
                        raise ValueError('E3')
                    except ValueError as e3:
                        try:
                            raise TypeError('E2') from e3
                        except TypeError:
                            try:
                                raise LookupError('E1')
                            except LookupError as e1:
                                raise RuntimeError('ROOT') from e1
            if mode == 'cyclic_args':
                token = []
                token.append(token)
                cause = KeyError(token)
                try:
                    raise ValueError('MID') from cause
                except ValueError as mid:
                    raise TypeError(token) from mid
            raise AssertionError(f'unknown mode: {mode}')
        finally:
            if mode != 'cleanup_context':
                await exchange('cleanup')
    except asyncio.CancelledError as signal:
        TRACE.append(['caught', str(signal)])
        await exchange('recovery')
        return 'recovered'


async def active_selector_chain():
    async def choose():
        await exchange('selector')
        return TypeError

    try:
        try:
            raise KeyError('CONTEXT')
        except KeyError:
            try:
                raise RuntimeError('ROOT') from ValueError('CAUSE')
            except await choose():
                TRACE.append('wrong-handler')
    except asyncio.CancelledError as signal:
        TRACE.append(['caught', str(signal)])
        await exchange('recovery')
        return 'recovered'
