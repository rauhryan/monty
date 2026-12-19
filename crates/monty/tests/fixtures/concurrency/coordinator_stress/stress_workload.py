"""Fixed concurrency, scalar application outcome, repeated producer/worker lifecycles."""
# ruff: noqa: F821


def producer(scope, mode):
    yield from scope.put('work', mode)


def worker(scope, mode):
    if mode == 'cancel':
        scope.defer('close', 'worker')
        scope.defer('audit', 'worker')
    value = yield from scope.get('work')
    if mode == 'cancel':
        yield from scope.operation(['hold', value])
    return value


def parent_body(scope, mode):
    state = scope.state
    state['queues'] = {'work': {'items': [], 'get': [], 'put': []}}
    state['cycles'] = 0
    scope.defer('close', 'parent')
    total = 0
    for i in range(1500):
        if i > 0:
            yield from scope.cancel(a, 'completed-producer')
            yield from scope.cancel(b, 'completed-worker')
        a = yield from scope.spawn(producer, 'producer', i)
        b = yield from scope.spawn(worker, 'worker', 'cancel' if mode == 'cancel' and i == 1000 else None)
        yield from scope.join(a)
        result = yield from scope.join(b)
        assert result['kind'] == 'value'
        total += result['value']
        state['cycles'] += 1
        if state['cycles'] % 50 == 0:
            yield from scope.operation(['sample', state['cycles']])
    return total


def pump(state, messages):
    turn(state, messages, 4)
    for _ in range(10000):
        assert len(state['tasks']) <= 3
        assert len(state['scopes']) <= 3
        assert len(state['events']) <= 64
        if not state['ready']:
            return
        turn(state, [], 4)
    assert False, 'stress pump did not reach an external boundary'


def measurement(state):
    result = observe(state)
    result['cycles'] = state['cycles']
    result['reclaimed_tasks'] = state['reclaimed_tasks']
    result['created_tasks'] = state['next_task']
    result['seen_count'] = len(state['seen'])
    return result
