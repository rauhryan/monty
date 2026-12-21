/// <reference types="vite/client" />

import { test } from 'vitest'
import { FunctionSnapshot, FutureSnapshot, MontyComplete, MontyRuntimeError, MontyTypingError } from '@pydantic/monty'
import events from '../../monty/tests/fixtures/concurrency/anyio/events.json?raw'
import forcedClose from '../../monty/tests/fixtures/concurrency/anyio/forced_close.py?raw'
import cases from '../../../tools/concurrency/cases.json?raw'
import program from '../../monty/tests/fixtures/concurrency/anyio/public.py?raw'
import { t } from './assertions.js'
import { setupPool } from './helpers.js'

const { run, pool } = setupPool()

test('typed AnyIO groups drain children and shields defer guest cancellation', async () => {
  const trace: (string | { monty: string })[] = JSON.parse(events)
  const result = await run(program, { typeCheck: true })
  t.deepEqual(
    result,
    trace.map((event) => (typeof event === 'string' ? event : event.monty)),
  )
})

test('the supplied AnyIO types reject invalid calls before execution', async () => {
  const error = await t.throwsAsync(
    run(
      `from anyio import CancelScope, create_task_group, get_cancelled_exc_class

async def child(label: str) -> None:
    pass

async def main() -> None:
    async with create_task_group() as group:
        group.start_soon(child, 1)
    CancelScope(shield='yes')
    create_task_group(1)
    get_cancelled_exc_class(1)`,
      { typeCheck: true, typeCheckFormat: 'concise' },
    ),
    { instanceOf: MontyTypingError },
  )
  const diagnostics = error.display().trim().split('\n')
  t.is(diagnostics.length, 4)
  t.regex(diagnostics[0], /invalid-argument-type.*Expected `str`/)
  t.regex(diagnostics[1], /invalid-argument-type.*Expected `bool`/)
  t.regex(diagnostics[2], /too-many-positional-arguments.*create_task_group/)
  t.regex(diagnostics[3], /too-many-positional-arguments.*get_cancelled_exc_class/)
})

test('typed forced close resumes once per host reply and keeps the imported checkpoint types', async () => {
  const expected = JSON.parse(cases)['anyio/forced_close']
  let session = await pool().checkout({ typeCheck: true })
  try {
    let step = await session.feedStart(forcedClose)
    for (const label of ['before', 'release', 'after']) {
      if (!(step instanceof FunctionSnapshot)) return t.fail(`expected exchange at ${label}`)
      t.is(step.functionName, 'exchange')
      t.deepEqual(step.args, [label])
      const { callId } = step
      step = await step.resumeFuture()
      if (!(step instanceof FutureSnapshot)) return t.fail(`expected a pending ${label}`)
      const bytes = await step.dump()
      await session.close()
      session = await pool().checkout()
      step = await session.loadSnapshot(bytes)
      if (!(step instanceof FutureSnapshot)) return t.fail(`expected a restored ${label}`)
      t.deepEqual(step.pendingCallIds, [callId])
      step = await step.resume([{ callId, value: 'ok' }])
    }
    if (!(step instanceof MontyComplete)) return t.fail('expected forced close to finish')
    t.deepEqual(JSON.parse(String(step.output)), expected.result)
    t.is(await session.feedRun('import anyio.lowlevel as ll\nll.checkpoint is checkpoint'), true)
    await t.throwsAsync(() => session.feedRun('async def bad() -> None:\n    await checkpoint(1)'), {
      instanceOf: MontyTypingError,
    })
  } finally {
    await session.close()
  }
})

test('forced close requires an asynchronous close method and checkpoints take no arguments', async () => {
  const error = await t.throwsAsync(
    run(
      `from anyio import aclose_forcefully
from anyio.lowlevel import checkpoint, cancel_shielded_checkpoint

class Sync:
    def aclose(self) -> None:
        pass

async def invalid() -> None:
    await aclose_forcefully(42)
    await aclose_forcefully(Sync())
    await checkpoint(1)
    await cancel_shielded_checkpoint(shield=True)`,
      { typeCheck: true, typeCheckFormat: 'concise' },
    ),
    { instanceOf: MontyTypingError },
  )
  const diagnostics = error.display().trim().split('\n')
  t.is(diagnostics.length, 4)
  t.regex(diagnostics[0], /invalid-argument-type.*aclose_forcefully.*Literal\[42\]/)
  t.regex(diagnostics[1], /invalid-argument-type.*aclose_forcefully.*Sync/)
  t.regex(diagnostics[2], /too-many-positional-arguments.*checkpoint/)
  t.regex(diagnostics[3], /unknown-argument.*shield.*cancel_shielded_checkpoint/)
})

test('an unsupported AnyIO child never falls back to package files on the host', async () => {
  const requests: string[] = []
  const os = (name: string) => {
    requests.push(name)
    return 'available = True'
  }
  await t.throwsAsync(() => run('import anyio._core', { os }), {
    instanceOf: MontyRuntimeError,
    message: "ModuleNotFoundError: No module named 'anyio._core'; 'anyio' is not a package",
  })
  await t.throwsAsync(() => run('import anyio._core', { os, typeCheck: true }), { instanceOf: MontyTypingError })
  await t.throwsAsync(() => run('from anyio.lowlevel import checkpoint_if_cancelled', { os, typeCheck: true }), {
    instanceOf: MontyTypingError,
  })
  t.deepEqual(requests, [])
})
