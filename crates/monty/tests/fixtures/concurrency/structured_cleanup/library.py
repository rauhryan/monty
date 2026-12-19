"""Cooperative generator scopes driven one request at a time."""
# ruff: noqa: F821


class Timebox:
    """Own children and inert cleanup descriptors until an explicit drain barrier."""

    def __init__(self, state, task, deadline, suppress=False):
        self.state = state
        self.task = task
        self.deadline = deadline
        self.suppress = suppress
        self.scope = None

    def run(self, body, mode):
        """Hold the result or exception until drain and all cleanup requests finish."""
        self.scope = open_scope(self.state, self.task, self.deadline)
        try:
            result = yield from body(self, mode)
        except Exception as error:
            yield from self.close(str(error))
            if not self.suppress:
                raise
        else:
            yield from self.close(None)
            return result

    def defer(self, operation, handle):
        """Store data only: registration cannot start an external effect."""
        assert self.scope['phase'] == 'body'
        self.scope['deferred'].append([operation, handle])

    def operation(self, payload):
        return (yield {'kind': 'operation', 'scope': self.scope['id'], 'payload': payload})

    def spawn(self, label, mode):
        return (yield {'kind': 'spawn', 'scope': self.scope['id'], 'label': label, 'mode': mode})

    def join(self, child):
        return (yield {'kind': 'join', 'scope': self.scope['id'], 'child': child})

    def close(self, cause):
        scope = self.scope
        scope['cause'] = cause
        scope['phase'] = 'closing'
        self.task['phase'] = 'closing'
        yield {'kind': 'drain', 'scope': scope['id']}
        scope['phase'] = 'resource-cleanup'
        self.task['phase'] = 'resource-cleanup'
        scope['cursor'] = len(scope['deferred'])
        while scope['cursor'] > 0:
            scope['cursor'] -= 1
            try:
                yield from self.operation(scope['deferred'][scope['cursor']])
            except Exception as error:
                scope['failures'].append(str(error))
        close_scope(self.state, self.task, scope)


def parent_body(state, task, mode):
    try:
        result = yield from Timebox(state, task, 50, mode == 'suppress').run(parent_work, mode)
        return 'after-scope' if result is None else result
    except ValueError:
        if mode == 'catch':
            return 'caught-parent-success'
        raise


def nested_work(inner, mode):
    inner.defer('inner-arbitrary', 'I')
    yield from inner.operation(['nested-work'])


def parent_work(tg, mode):
    tg.defer('parent-arbitrary', 'P')
    if mode == 'nested':
        yield from Timebox(tg.state, tg.task, 25).run(nested_work, mode)
    first = yield from tg.spawn('a', mode)
    second = yield from tg.spawn('b', mode)
    if mode == 'early':
        return 'early'
    if mode in ('early-live', 'error', 'suppress', 'break'):
        yield from tg.operation(['parent-work'])
        if mode in ('error', 'suppress'):
            raise ValueError('body-original')
        return 'after-scope' if mode == 'break' else 'early-live'
    one = yield from tg.join(first)
    if one['kind'] == 'error' and mode != 'ignore-error':
        raise ValueError('child:failed' if one['cause'] is None else 'child:' + one['cause'])
    two = yield from tg.join(second)
    return [one, two]


def child_body(state, task, mode):
    return Timebox(state, task, 40).run(child_work, mode)


def child_work(tg, mode):
    hold = yield from tg.operation(['acquire', tg.task['label']])
    tg.defer('arbitrary-child', hold)
    tg.defer('another-name', hold)
    try:
        return (yield from tg.operation(['use', hold]))
    except ValueError:
        if mode == 'catch':
            return 'caught-child-success'
        raise
