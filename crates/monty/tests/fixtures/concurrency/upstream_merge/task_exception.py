# ruff: noqa: F821
import asyncio
import json

formatted = []


class Token:
    def __str__(self):
        formatted.append('str')
        return 'token'

    def __repr__(self):
        formatted.append('repr')
        return 'Token()'


async def child(cause, failure):
    try:
        try:
            raise cause
        except ValueError:
            raise failure from cause
    except RuntimeError as caught:
        assert caught is failure
        assert await exchange('caught') == 'ok'
        assert caught.empty.args == () and cause.args[0] is caught.args[0]
        caught.assigned = (caught.args[0], caught.extra)
        caught.args = caught.assigned
        caught.extra.append('child')
        raise


async def main():
    token = Token()
    payload = []
    saved = {Token: token, token: payload}
    empty = ValueError()
    cause = ValueError(token)
    failure = RuntimeError(token, payload)
    failure.empty = empty
    failure.extra = payload
    task = asyncio.create_task(child(cause, failure))
    try:
        await task
    except RuntimeError as caught:
        assert caught is failure and task.exception() is caught
    else:
        assert False, 'expected the child to fail'

    assert await exchange('cached') == 'ok'
    error = task.exception()
    assert error is failure
    assert error.__cause__ is cause and error.__context__ is cause
    assert error.__suppress_context__ is True
    assert error.empty is empty and empty.args == ()
    assert error.args is error.assigned
    assert cause.args == (token,) and cause.args[0] is token
    assert error.args[0] is saved[Token] is token
    assert error.args[1] is error.extra is saved[token] is payload
    assert Token() not in saved
    assert payload == ['child']
    assert formatted == []
    return json.dumps('ok')


asyncio.run(main())
