"""Measure independent suspended Monty workflows on Linux using fresh JS worker pools."""

import argparse
import hashlib
import json
import os
import platform
import resource
import subprocess
import sys
import tempfile
import time
from pathlib import Path

DRIVER = Path(__file__).with_suffix('.mjs')
BACKENDS = ('native', 'wasm')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--count', type=int, default=1000, help='distinct saved workflows')
    parser.add_argument('--width', type=int, default=2, help='outstanding host calls per workflow')
    parser.add_argument('--order', action='store_true', help='use the typed order example with two acquisitions')
    parser.add_argument('--skip-type-check', action='store_true', help='skip checking the known order source on feed')
    parser.add_argument(
        '--cache-type-checks', action='store_true', help='reuse successful first-feed checks per worker'
    )
    parser.add_argument('--wasm-spares', type=int, default=0, help='extra Wasm worker slots kept warm for recycling')
    parser.add_argument('--producer', choices=BACKENDS, default='native')
    parser.add_argument('--workers', type=int, default=4, help='concurrent producer sessions')
    parser.add_argument(
        '--restore', type=reader, action='append', help='backend:workers, repeat for independent readers'
    )
    parser.add_argument('--codec', choices=['raw', 'gzip', 'zstd'], default='zstd')
    parser.add_argument('--prelude', action='store_true', help='enable implicit imports')
    parser.add_argument('--warmup', type=int, default=100, help='unmeasured workflows per phase')
    parser.add_argument('--recycle', type=int, default=1000, help='checkouts per worker, 0 disables recycling')
    parser.add_argument('--scratch', type=Path, default=Path.cwd(), help='filesystem for the temporary checkpoint file')
    args = parser.parse_args()
    if not 1 <= args.warmup <= args.count or not 1 <= args.width <= 64 or args.recycle < 0:
        parser.error('require 1 <= warmup <= count, 1 <= width <= 64 and nonnegative recycle')
    if args.order and args.width != 2:
        parser.error('the order example has exactly two concurrent host calls')
    if args.skip_type_check and not args.order:
        parser.error('--skip-type-check only applies to --order')
    if args.cache_type_checks and (not args.order or args.skip_type_check):
        parser.error('--cache-type-checks requires --order with type checking enabled')
    if args.wasm_spares < 0:
        parser.error('--wasm-spares must be nonnegative')
    readers = args.restore or [(args.producer, args.workers)]
    if args.wasm_spares and args.producer != 'wasm' and not any(backend == 'wasm' for backend, _ in readers):
        parser.error('--wasm-spares requires a Wasm producer or reader')
    if not 1 <= args.workers <= args.count or any(not 1 <= workers <= args.count for _, workers in readers):
        parser.error('worker counts must be between 1 and count')
    config = dict(
        count=args.count,
        width=args.width,
        prelude=args.prelude,
        order=args.order,
        skipTypeCheck=args.skip_type_check,
        cacheTypeChecks=args.cache_type_checks,
        wasmSpares=args.wasm_spares,
        warmup=args.warmup,
        codec=args.codec,
        recycle=args.recycle or None,
    )
    report = {'platform': platform.platform(), 'cpus': len(os.sched_getaffinity(0)), 'phases': []}
    # Only restore data from this invocation. Never accept a path to an external dump.
    with tempfile.TemporaryDirectory(dir=args.scratch) as directory:
        path = Path(directory) / 'pool.bin'
        for phase, backend, workers in [('park', args.producer, args.workers), *(('restore', *r) for r in readers)]:
            print(f'{phase} {backend} x {workers}', file=sys.stderr, flush=True)
            result = measure(path, config | dict(phase=phase, backend=backend, workers=workers))
            with path.open('rb') as source:
                digest = hashlib.file_digest(source, 'sha256').hexdigest()
            if phase == 'park':
                report['sha256'] = digest
            else:
                if digest != report['sha256']:
                    raise RuntimeError('checkpoint file changed')
                for key in (
                    'rawBytes',
                    'storedBytes',
                    'minRawBytes',
                    'maxRawBytes',
                    'minStoredBytes',
                    'maxStoredBytes',
                    'fileBytes',
                    'count',
                ):
                    if result[key] != report['phases'][0][key]:
                        raise RuntimeError(f'{key} changed after recovery')
            report['phases'].append(result)
            print(f'{result["workflowsPerSecond"]:.1f} workflows/s, {result["fileBytes"]} bytes', file=sys.stderr)
    print(json.dumps(report, indent=2))


def reader(value):
    """Parse one independent reader and its concurrency."""
    backend, _, workers = value.partition(':')
    if backend not in BACKENDS or not workers.isdecimal():
        raise argparse.ArgumentTypeError('expected native:N or wasm:N')
    return backend, int(workers)


def measure(path, config):
    """Exit the entire producer before launching a reader, sampling the process tree while it runs."""
    memory = []
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    with path.open('xb' if config['phase'] == 'park' else 'rb') as store:
        command = ['node', str(DRIVER), json.dumps(config | {'fd': store.fileno()})]
        with subprocess.Popen(command, pass_fds=(store.fileno(),), stdout=subprocess.PIPE) as proc:
            start = time.monotonic()
            while proc.poll() is None:
                sample = sample_memory(proc.pid)
                if sample:
                    memory.append((time.monotonic() - start, *sample))
                time.sleep(0.2)
            output, _ = proc.communicate()
            if proc.returncode:
                raise subprocess.CalledProcessError(proc.returncode, command)
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    result = json.loads(output)
    result['cpuSeconds'] = (after.ru_utime + after.ru_stime) - (before.ru_utime + before.ru_stime)
    result['memoryKiB'] = {
        'samples': len(memory),
        'pssAtQuarterIntervals': [memory[round((len(memory) - 1) * i / 4)][1] for i in range(1, 5)] if memory else [],
        'peakPss': max((row[1] for row in memory), default=None),
        'peakRss': max((row[2] for row in memory), default=None),
        'peakProcesses': max((row[3] for row in memory), default=None),
    }
    return result


def sample_memory(pid):
    """Sum proportional and resident memory for Node and its direct worker subprocesses."""
    root = Path('/proc') / str(pid)
    try:
        pids = {pid}
        for task in (root / 'task').iterdir():
            pids.update(map(int, (task / 'children').read_text().split()))
        pss = rss = 0
        for current in pids:
            for line in (Path('/proc') / str(current) / 'smaps_rollup').read_text().splitlines():
                if line.startswith('Pss:'):
                    pss += int(line.split()[1])
                elif line.startswith('Rss:'):
                    rss += int(line.split()[1])
        return (pss, rss, len(pids)) if rss else None
    except (FileNotFoundError, ProcessLookupError):
        return None  # A worker or thread exited while reading procfs.


if __name__ == '__main__':
    main()
