"""Compare installed AnyIO sources with Monty's built-in subset and file imports."""

import argparse
import asyncio
import hashlib
import inspect
import json
import subprocess
from contextlib import asynccontextmanager
from importlib.metadata import distribution
from pathlib import Path
from runpy import run_path

import anyio
import anyio_resource_case as resource_case
from anyio import aclose_forcefully, get_all_backends
from anyio._backends._asyncio import AsyncIOBackend
from replay import equal, strict_json

VERSION = '4.14.2'
SOURCE_SHA256 = '3657030d4d42f1c2c2ec5158cbd7cb0fe1c81bcd2d574309ac040d03a6f9f16f'


TRACES = {
    'close': ['close', 'finally', 'after'],
    'checkpoint': ['created', 'child', 'checkpoint', 'done', 'shielded'],
    'managed': ['body', 'close', 'shielded', 'finally', 'released', True, 'after'],
}
ABC_ERROR = "ModuleNotFoundError: No module named 'abc'"
THREADING_ERROR = "ModuleNotFoundError: No module named 'threading'"
COLLECTIONS_ERROR = "ModuleNotFoundError: No module named 'collections.abc'; 'collections' is not a package"
ASYNC_FOR_ERROR = 'NotImplementedError: The monty syntax parser does not yet support async for loops'
BLOCKERS = {
    'package': ABC_ERROR,
    'unsupported_member': "ImportError: cannot import name 'get_all_backends' from 'anyio' (unknown location)",
    'absolute_resource': "ModuleNotFoundError: No module named 'anyio._core'; 'anyio' is not a package",
    'eventloop': THREADING_ERROR,
    'tasks': COLLECTIONS_ERROR,
    'backend': ASYNC_FOR_ERROR,
    'abc_import': ABC_ERROR,
    'threading_import': THREADING_ERROR,
    'collections_import': COLLECTIONS_ERROR,
    'async_for': ASYNC_FOR_ERROR,
}
PACKAGE_READS = ['/upstream/__init__.py', '/upstream/_core/__init__.py', '/upstream/_core/_contextmanagers.py']
MISSING_ASYNCIO = [
    'get_running_loop',
    'current_task',
    'all_tasks',
    'Runner',
    'AbstractEventLoop',
    'future_add_to_awaited_by',
    'future_discard_from_awaited_by',
    'Task.add_done_callback',
    'Task.cancelling',
    'Task.uncancel',
]


# Only _resources.py and its _core initializer come from the installed distribution.
# The adapter implements the dependencies that _resources imports.
ADAPTER = 'resource_adapter'
ADAPTER_ABC = """class AsyncResource:
    async def __aenter__(self):
        return self

    async def __aexit__(self, exc_type, exc_value, traceback):
        await self.aclose()

    async def aclose(self) -> None:
        raise NotImplementedError('subclass must implement aclose')
"""
RESOURCE_TRACES = {
    'success': ['close', 'closed', 'finally', 'after'],
    'checkpoint': ['close', 'CancelledError', 'finally', 'after'],
    'error': ['close', 'finally', ['ValueError', 'cleanup failed'], 'after'],
    'wait': ['close', 'host reply', 'closed', 'finally', 'after'],
}


def resource_probes(files):
    adapter_files = {
        f'{ADAPTER}/__init__.py': f'from {ADAPTER}._core._resources import aclose_forcefully as aclose_forcefully',
        f'{ADAPTER}/_core/__init__.py': files['anyio/_core/__init__.py'],
        f'{ADAPTER}/_core/_resources.py': files['anyio/_core/_resources.py'],
        f'{ADAPTER}/_core/_tasks.py': 'from anyio import CancelScope as CancelScope',
        f'{ADAPTER}/abc.py': ADAPTER_ABC,
    }
    imports = f'from {ADAPTER} import aclose_forcefully\nfrom {ADAPTER}.abc import AsyncResource\n'
    caller = (
        'import asyncio\nimport json\nfrom anyio import CancelScope\n'
        + imports
        + inspect.getsource(resource_case.ClosingResource)
        + inspect.getsource(resource_case.exercise)
    )
    cases = {
        f'resource_{behavior}': caller + f'json.dumps(asyncio.run(exercise({behavior!r})))'
        for behavior in RESOURCE_TRACES
    }
    cases.update(
        {
            'typed_resource_valid': imports
            + """
import asyncio
class Resource(AsyncResource):
    closed: bool = False
    async def aclose(self) -> None:
        self.closed = True

resource = Resource()
asyncio.run(aclose_forcefully(resource))
resource.closed""",
            'typed_resource_invalid': imports + 'async def close() -> None:\n    await aclose_forcefully(1)\nTrue',
            'adapter_context': imports
            + """
class Resource(AsyncResource):
    async def aclose(self):
        events.append('close')

import asyncio
events = []
async def run():
    resource = Resource()
    async with resource as entered:
        events.append(entered is resource)
    return events
asyncio.run(run())""",
        }
    )
    return adapter_files, cases


class Resource:
    def __init__(self):
        self.log = []

    async def aclose(self):
        self.log.append('close')
        try:
            await asyncio.sleep(0)
            self.log.append('missed cancellation')
        finally:
            self.log.append('finally')


async def close():
    resource = Resource()
    await aclose_forcefully(resource)
    await asyncio.sleep(0)
    resource.log.append('after')
    return resource.log


async def checkpoint():
    log = []

    async def child():
        log.append('child')
        await AsyncIOBackend.checkpoint()
        log.append('done')

    task = asyncio.create_task(child())
    log.append('created')
    await AsyncIOBackend.checkpoint()
    log.append('checkpoint')
    await AsyncIOBackend.cancel_shielded_checkpoint()
    log.append('shielded')
    await task
    return log


async def managed():
    """Check that forced cleanup preserves the exception raised inside an async context manager."""
    log = []

    class ManagedResource:
        async def aclose(self):
            log.append('close')
            try:
                await AsyncIOBackend.cancel_shielded_checkpoint()
                log.append('shielded')
                await AsyncIOBackend.checkpoint()
                log.append('missed cancellation')
            finally:
                log.append('finally')

    @asynccontextmanager
    async def opening():
        resource = ManagedResource()
        try:
            yield resource
        finally:
            await aclose_forcefully(resource)
            log.append('released')

    error = ValueError('body')
    try:
        async with opening():
            log.append('body')
            raise error
    except ValueError as caught:
        log.append(caught is error)
    await AsyncIOBackend.checkpoint()
    log.append('after')
    return log


def sources():
    dist = distribution('anyio')
    files = {p.as_posix(): p.read_text() for p in dist.files if p.parts[0] == 'anyio' and p.suffix == '.py'}
    digest = hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()
    if (dist.version, digest) != (VERSION, SOURCE_SHA256):
        raise RuntimeError(f'expected AnyIO {VERSION} sources, found {dist.version} ({digest})')
    if inspect.getsource(anyio) != files['anyio/__init__.py']:
        raise RuntimeError('CPython imported a different package initializer')
    if Path(inspect.getfile(aclose_forcefully)).read_text() != files['anyio/_core/_resources.py']:
        raise RuntimeError('CPython imported a different resource module')
    return files


def public_contract():
    """Run the shared typed example against the installed distribution on CPython."""
    directory = Path(__file__).resolve().parents[2] / 'crates/monty/tests/fixtures/concurrency/anyio'
    program = directory / 'public.py'
    events = strict_json((directory / 'events.json').read_text())
    reference = run_path(str(program))['trace']
    expected = [event if isinstance(event, str) else event['cpython'] for event in events]
    if not equal(reference, expected):
        raise RuntimeError(f'CPython public AnyIO trace changed: {reference}')
    monty = [event if isinstance(event, str) else event['monty'] for event in events]
    return program.read_text(), reference, monty


def forced_close_contract():
    """Use the same host script and expected events as the cross-worker test."""
    case = strict_json(Path(__file__).with_name('cases.json').read_text())['anyio/forced_close']
    program = Path(__file__).resolve().parents[2] / 'crates/monty/tests/fixtures/concurrency' / case['source']
    labels = []

    async def exchange(label):
        labels.append(label)
        await asyncio.sleep(0)
        return 'ok'

    trace = strict_json(run_path(str(program), init_globals={'exchange': exchange})['trace'])
    if not equal(trace, case['result']) or [{label: 'ok'} for label in labels] != case['batches']:
        raise RuntimeError(f'CPython forced close changed: {labels}, {trace}')
    return program.read_text(), {'labels': labels, 'events': trace}


def isolated(files):
    """Run original function bodies with only the globals they use at runtime."""
    prelude = """from __future__ import annotations
import asyncio
import json
from asyncio import sleep
from anyio import CancelScope
"""
    close_code = inspect.getsource(aclose_forcefully)
    methods = [inspect.getsource(f) for f in (AsyncIOBackend.checkpoint, AsyncIOBackend.cancel_shielded_checkpoint)]
    if close_code not in files['anyio/_core/_resources.py'] or any(
        method not in files['anyio/_backends/_asyncio.py'] for method in methods
    ):
        raise RuntimeError('imported functions differ from pinned sources')
    backend_code = 'class AsyncIOBackend:\n' + ''.join(methods)
    return {
        'close': prelude
        + close_code
        + inspect.getsource(Resource)
        + inspect.getsource(close)
        + 'json.dumps(asyncio.run(close()))',
        'checkpoint': prelude + backend_code + inspect.getsource(checkpoint) + 'json.dumps(asyncio.run(checkpoint()))',
        'managed': prelude
        + 'from contextlib import asynccontextmanager\n'
        + close_code
        + backend_code
        + inspect.getsource(managed)
        + 'json.dumps(asyncio.run(managed()))',
    }


def package_probes(args, files, report):
    """Prepare the isolated, imported and adapted package cases."""
    cases = isolated(files)
    expected = {
        'close': asyncio.run(close()),
        'checkpoint': asyncio.run(checkpoint()),
        'managed': asyncio.run(managed()),
    }
    if not equal(expected, TRACES):
        raise RuntimeError(f'CPython trace changed: {expected}')
    backends = get_all_backends()
    if backends != ('asyncio', 'trio'):
        raise RuntimeError(f'CPython get_all_backends() changed: {backends}')
    if args.write_cases:
        args.write_cases.mkdir(parents=True, exist_ok=False)
        for name, code in cases.items():
            (args.write_cases / f'{name}.py').write_text(code + '\n')
        (args.write_cases / 'batches.json').write_text('[]\n')
        (args.write_cases / 'expected.json').write_text(json.dumps(expected, indent=2) + '\n')
        print(json.dumps(expected))
        raise SystemExit(0)

    # Aliasing the entire tree preserves relative imports. Absolute 'anyio'
    # imports still resolve normally, so this only diagnoses initial blockers.
    package = {
        'resolution': "import anyio\n[hasattr(anyio, 'CancelScope'), hasattr(anyio, 'get_all_backends'), getattr(anyio, '__file__', None)]",
        'unsupported_member': 'from anyio import get_all_backends',
        'typed_unsupported_member': 'from anyio import get_all_backends',
        'typed_unsupported_child': 'import anyio._core',
        'absolute_resource': 'from anyio._core._resources import aclose_forcefully',
        'package': 'import upstream\nupstream.get_all_backends()',
        'typed_package_valid': """from upstream import aclose_forcefully
from upstream.abc import AsyncResource
async def close(resource: AsyncResource) -> None:
    await aclose_forcefully(resource)""",
        'typed_package_invalid': """from upstream import aclose_forcefully
async def close() -> None:
    await aclose_forcefully(1)""",
        'abc_import': 'from abc import abstractmethod',
        'threading_import': 'import threading',
        'collections_import': 'from collections.abc import Coroutine',
        'async_for': 'async def consume(stream):\n    async for item in stream:\n        pass',
        'eventloop': files['anyio/_core/_eventloop.py'],
        'tasks': files['anyio/_core/_tasks.py'],
        'backend': files['anyio/_backends/_asyncio.py'],
        'missing_asyncio_attributes': """import asyncio
async def child():
    await asyncio.sleep(0)

async def missing():
    task = asyncio.create_task(child())
    await task
    names = ['get_running_loop', 'current_task', 'all_tasks', 'Runner', 'AbstractEventLoop',
             'future_add_to_awaited_by', 'future_discard_from_awaited_by']
    methods = ['get_coro', 'get_name', 'set_name', 'add_done_callback', 'cancelling', 'uncancel']
    return [name for name in names if not hasattr(asyncio, name)] + [
        'Task.' + name for name in methods if not hasattr(task, name)
    ]
asyncio.run(missing())""",
    }
    adapter_files, adapter_cases = resource_probes(files)
    resource_expected = {name: asyncio.run(resource_case.exercise(name)) for name in RESOURCE_TRACES}
    if not equal(resource_expected, RESOURCE_TRACES):
        raise RuntimeError(f'CPython resource trace changed: {resource_expected}')
    if args.case == 'resource':
        cases = adapter_cases
    elif args.case == 'package':
        cases = package
    elif args.case in expected:
        cases = {args.case: cases[args.case]}
    elif args.case is None:
        cases.update(package)
        cases.update(adapter_cases)
    report.update(cpython=expected, cpython_get_all_backends=backends, cpython_resource=resource_expected)
    return cases, adapter_files, adapter_cases


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        '--write-cases', type=Path, help='export standalone cases for the concurrency transport and exit'
    )
    parser.add_argument('--backend', choices=['native', 'wasm', 'both', 'cpython'], default='both')
    parser.add_argument(
        '--case', choices=['isolated', 'checkpoint', 'close', 'managed', 'package', 'resource', 'public']
    )
    args = parser.parse_args()
    if args.backend == 'cpython' and args.case != 'public':
        parser.error('--backend cpython requires --case public')
    if args.case == 'public' and args.write_cases:
        parser.error('--write-cases only exports isolated cases')
    files = sources()
    report = {'anyio': VERSION, 'sha256': SOURCE_SHA256}
    if args.case == 'public':
        cases, files, adapter_files, adapter_cases = {}, {}, {}, {}
    else:
        cases, adapter_files, adapter_cases = package_probes(args, files, report)
    if args.case in (None, 'public'):
        cases['typed_public'], report['cpython_public'], public_expected = public_contract()
        cases['typed_forced_close'], report['cpython_forced_close'] = forced_close_contract()
        if args.backend == 'cpython':
            print(json.dumps(report))
            return

    failed = False
    for backend in ('native', 'wasm') if args.backend == 'both' else (args.backend,):
        run = subprocess.run(
            ['node', str(Path(__file__).with_suffix('.mjs')), backend],
            input=json.dumps({'files': files, 'adapter': adapter_files, 'cases': cases}),
            text=True,
            stdout=subprocess.PIPE,
            check=True,
            timeout=45,
        )
        results = strict_json(run.stdout)
        if results.keys() != cases.keys():
            raise RuntimeError('worker omitted or added cases')
        for name, result in results.items():
            if name == 'typed_public':
                passed = not result['attempts'] and equal(result.get('output'), public_expected)
            elif name == 'typed_forced_close':
                passed = not result['attempts'] and equal(result.get('output'), report['cpython_forced_close'])
            elif name in TRACES:
                passed = 'output' in result and equal(strict_json(result['output']), TRACES[name])
            elif name.startswith('resource_'):
                behavior = name.removeprefix('resource_')
                passed = 'output' in result and equal(strict_json(result['output']), RESOURCE_TRACES[behavior])
                if behavior == 'wait':
                    passed = passed and result.get('restored') is True
            elif name == 'adapter_context':
                passed = equal(result.get('output'), [True, 'close'])
            elif name == 'typed_resource_valid':
                passed = result.get('output') is True
            elif name == 'typed_resource_invalid':
                passed = result.get('diagnostics', '').splitlines() == [
                    'main.py:4:29: error[invalid-argument-type] Argument to function `aclose_forcefully` '
                    'is incorrect: Expected `AsyncResource`, found `Literal[1]`'
                ]
            elif name in ('typed_package_valid', 'typed_package_invalid'):
                # The valid caller reaches the initializer. A bad argument must fail before execution.
                reads = result['reads']
                if name == 'typed_package_valid':
                    result['expected_error'] = ABC_ERROR
                    passed = result.get('error') == ABC_ERROR and reads[-len(PACKAGE_READS) :] == PACKAGE_READS
                    reads = reads[: -len(PACKAGE_READS)]
                else:
                    passed = result.get('diagnostics', '').splitlines() == [
                        'main.py:3:29: error[invalid-argument-type] Argument to function `aclose_forcefully` '
                        'is incorrect: Expected `AsyncResource`, found `Literal[1]`'
                    ]
                passed = (
                    passed
                    and len(reads) == len(set(reads))
                    and {
                        '/upstream/__init__.py',
                        '/upstream/_core/_resources.py',
                        '/upstream/abc/_resources.py',
                    }.issubset(reads)
                )
            elif name == 'typed_unsupported_child':
                passed = not result['attempts'] and result.get('diagnostics', '').splitlines() == [
                    'main.py:1:8: error[import-not-found] Cannot resolve imported module `anyio._core`'
                ]
            elif name == 'typed_unsupported_member':
                passed = (
                    result.get('diagnostics', '').splitlines()
                    == ['main.py:1:19: error[missing-module-member] Module `anyio` has no member `get_all_backends`']
                    and not result['attempts']
                )
            elif name == 'resolution':
                passed = equal(result.get('output'), [True, False, None]) and not result['attempts']
            elif name == 'missing_asyncio_attributes':
                passed = result.get('output') == MISSING_ASYNCIO
            else:
                result['expected_error'] = BLOCKERS[name]
                passed = result.get('error') == BLOCKERS[name]
                if name in ('unsupported_member', 'absolute_resource'):
                    passed = passed and not result['attempts']
                if name == 'package':
                    passed = passed and result['reads'] == PACKAGE_READS
            if name in adapter_cases:
                reads = result['reads']
                if name != 'adapter_context':
                    # Type checking reads the same files in dependency discovery order.
                    paths = {'/' + path for path in adapter_files}
                    passed = passed and set(reads[: len(paths)]) == paths
                    reads = reads[len(paths) :]
                runtime_reads = [
                    f'/{ADAPTER}/__init__.py',
                    f'/{ADAPTER}/_core/__init__.py',
                    f'/{ADAPTER}/_core/_resources.py',
                    f'/{ADAPTER}/abc.py',
                    f'/{ADAPTER}/_core/_tasks.py',
                ]
                passed = passed and reads == ([] if name == 'typed_resource_invalid' else runtime_reads)
            result['match'] = passed
            failed |= not passed
        report[backend] = results

    print(json.dumps(report, indent=2))
    raise SystemExit(int(failed))


if __name__ == '__main__':
    main()
