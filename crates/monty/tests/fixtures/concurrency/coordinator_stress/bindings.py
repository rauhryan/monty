"""Cooperative generator scopes driven one request at a time."""
# ruff: noqa: F821


class ChildHandle:
    """Opaque guest identity; no reference to the task, result, or owning scope."""

    def __init__(self, task_id, owner):
        self._id = task_id
        self._owner = owner
        self._done = False


class Scope:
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

    def spawn(self, factory, label, mode=None):
        return (yield {'kind': 'spawn', 'scope': self.scope['id'], 'label': label, 'mode': mode, 'factory': factory})

    def join(self, child):
        return (yield {'kind': 'join', 'scope': self.scope['id'], 'child': child})

    def cancel(self, child, reason='guest'):
        return (yield {'kind': 'task-cancel', 'scope': self.scope['id'], 'child': child, 'reason': reason})

    def checkpoint(self):
        return (yield {'kind': 'checkpoint', 'scope': self.scope['id']})

    def put(self, queue, value):
        return (yield {'kind': 'put', 'scope': self.scope['id'], 'queue': queue, 'value': value})

    def get(self, queue):
        return (yield {'kind': 'get', 'scope': self.scope['id'], 'queue': queue})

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
