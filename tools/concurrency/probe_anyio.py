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

from anyio import aclose_forcefully
from anyio._backends._asyncio import AsyncIOBackend

VERSION = '4.14.2'
SOURCE_SHA256 = '3657030d4d42f1c2c2ec5158cbd7cb0fe1c81bcd2d574309ac040d03a6f9f16f'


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
    return files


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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        '--write-cases', type=Path, help='export standalone cases for the concurrency transport and exit'
    )
    parser.add_argument('--backend', choices=['native', 'wasm', 'both'], default='both')
    parser.add_argument('--case', choices=['isolated', 'checkpoint', 'close', 'managed', 'package'])
    args = parser.parse_args()
    files = sources()
    cases = isolated(files)
    expected = {
        'close': asyncio.run(close()),
        'checkpoint': asyncio.run(checkpoint()),
        'managed': asyncio.run(managed()),
    }
    if args.write_cases:
        args.write_cases.mkdir(parents=True, exist_ok=False)
        for name, code in cases.items():
            (args.write_cases / f'{name}.py').write_text(code + '\n')
        (args.write_cases / 'batches.json').write_text('[]\n')
        (args.write_cases / 'expected.json').write_text(json.dumps(expected, indent=2) + '\n')
        print(json.dumps(expected))
        return

    # Aliasing the entire tree preserves relative imports. Absolute 'anyio'
    # imports still resolve normally, so this only diagnoses initial blockers.
    package = {
        'resolution': "import anyio\ngetattr(anyio, '__file__', None)",
        'package': 'import upstream\nupstream.__file__',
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
    if args.case == 'package':
        cases = package
    elif args.case in expected:
        cases = {args.case: cases[args.case]}
    elif args.case is None:
        cases.update(package)
    report = {'anyio': VERSION, 'sha256': SOURCE_SHA256, 'cpython': expected}
    failed = False
    for backend in ('native', 'wasm') if args.backend == 'both' else (args.backend,):
        run = subprocess.run(
            ['node', str(Path(__file__).with_suffix('.mjs')), backend],
            input=json.dumps({'files': files, 'cases': cases}),
            text=True,
            stdout=subprocess.PIPE,
            check=True,
            timeout=45,
        )
        results = json.loads(run.stdout)
        if results.keys() != cases.keys():
            raise RuntimeError('worker omitted or added cases')
        for name, result in results.items():
            if name in expected:
                passed = 'output' in result and json.loads(result['output']) == expected[name]
            elif name in ('resolution', 'package'):
                path = '/anyio/__init__.py' if name == 'resolution' else '/upstream/__init__.py'
                passed = result.get('output') == path and path in result['reads']
            else:
                # Keep diagnostic module failures and missing attributes out
                # of the import score. Standalone modules have no parent package.
                continue
            result['match'] = passed
            failed |= not passed
        report[backend] = results

    print(json.dumps(report, indent=2))
    raise SystemExit(int(failed))


if __name__ == '__main__':
    main()
