# ruff: noqa: F821
import asyncio
import json

TRACE = []


async def operation(name):
    return json.loads(await exchange(json.dumps({'phase': name})))


async def cleanup_exit_body(mode):
    token = []
    token.append(token)
    aliases = [token, token]
    try:
        if mode == 'error':
            raise TypeError('ORIGINAL')
        return aliases
    finally:
        try:
            TRACE.append('inner')
            await operation('inner')
        finally:
            assert aliases[0] is token and aliases[1] is token
            TRACE.append('outer')
            await operation('outer')


async def cleanup_exit_entry(mode):
    try:
        await cleanup_exit_body(mode)
        TRACE.append('FORBIDDEN')
    except asyncio.CancelledError as error:
        TRACE.append(['caught', str(error)])
    return None
