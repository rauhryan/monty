"""Native live-heap fixtures for fresh scopes and rejected spawn input owners."""
# ruff: noqa: F821


def parent_body(state, task, mode):
    return Timebox(state, task, 50).run(outer_work, mode)


def outer_work(outer, mode):
    outer.defer('outer-last', token)
    try:
        yield from Timebox(outer.state, outer.task, 25).run(inner_work, mode)
        yield from outer.operation(['after-inner'])
    except ValueError as error:
        assert str(error) == 'FIRST'
    yield from Timebox(outer.state, outer.task, 10).run(fresh_work, mode)
    return 'returned'


def inner_work(inner, mode):
    inner.defer('inner-last', token)
    yield from inner.operation(['gate'])


def fresh_work(fresh, mode):
    fresh.defer('fresh-last', token)
    if stage == 'new-scope':
        global saved_events
        saved_events = state['events'][:]
        host()
    try:
        yield from fresh.spawn(token, token)
        assert False, 'cancelled ownership admitted a child'
    except ValueError as error:
        assert str(error) == 'scope-closed:S2'
    yield from fresh.operation(['fresh-body'])


def enter_fresh_scope():
    """Accepted inner reply must survive deferred and repeated cancellation."""
    step()
    settle(value=token)
    step()
    step()
    settle(value=token)
    cancel('FIRST')
    cancel('REPEAT-INNER')
    assert state['tasks']['T0']['resume'][1] is token
    step()
    assert state['tasks']['T0']['resume'] == ['error', 'FIRST']
    step()


def reject_spawn():
    """Neither a host rejection nor a repeat may overwrite the pending error."""
    command(state, {'run': 'R11', 'kind': 'spawn', 'task': 'T0', 'scope': 'S2', 'input': token})
    cancel('REPEAT-REJECTED')
    assert state['tasks']['T0']['resume'] == ['error', 'scope-closed:S2']
    assert state['next_task'] == 1
    assert state['next_boundary'] == 2
    assert state['scopes']['S2']['children'] == []
