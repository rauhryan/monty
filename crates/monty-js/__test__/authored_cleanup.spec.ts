/// <reference types="vite/client" />

import { test } from 'vitest'
import {
  FunctionSnapshot,
  FutureSnapshot,
  MontyComplete,
  MontyRuntimeError,
  MontyTypingError,
  NOT_HANDLED,
} from '@pydantic/monty'
import acknowledgement from '../../monty/tests/fixtures/concurrency/authored_cleanup/acknowledgement.py?raw'
import helper from '../../monty/tests/fixtures/concurrency/authored_cleanup/cleanup.py?raw'
import driver from '../../monty/tests/fixtures/concurrency/authored_cleanup/driver.py?raw'
import invalid from '../../monty/tests/fixtures/concurrency/authored_cleanup/invalid.py?raw'
import startup from '../../monty/tests/fixtures/concurrency/authored_cleanup/startup.py?raw'
import cases from '../../../tools/concurrency/cases.json?raw'
import { t } from './assertions.js'
import { isWasm } from './env.js'
import { setupPool } from './helpers.js'

const { run, pool } = setupPool()
const os = (name: string, args: unknown[]) =>
  name === 'Path.read_text' && args[0] === '/cleanup.py' ? helper : NOT_HANDLED

test('the imported library checks both cleanup and child callback signatures', async () => {
  const error = await t.throwsAsync(() => run(invalid, { typeCheck: true, typeCheckFormat: 'concise', os }), {
    instanceOf: MontyTypingError,
  })
  const diagnostics = error.display().trim().split('\n')
  t.is(diagnostics.length, 2)
  t.regex(diagnostics[0], /invalid-argument-type.*Cleanup\.defer/)
  t.regex(diagnostics[1], /invalid-argument-type.*Workers\.start/)
})

for (const scenario of ['success', 'setup_failure', 'child_failure']) {
  test(`typed child startup and cleanup on ${scenario}`, async () => {
    const { batches, result } = JSON.parse(cases)[`authored_cleanup/${scenario}`]
    const calls: string[] = []
    const output = await run(startup, {
      typeCheck: true,
      os,
      externalLookup: {
        exchange: async (label: string) => {
          const reply = batches[calls.length][label]
          calls.push(label)
          return reply
        },
      },
    })
    t.deepEqual(calls, batches.flatMap(Object.keys))
    t.deepEqual(JSON.parse(String(output)), result)
  })
}

test('the child must acknowledge startup exactly once', async () => {
  t.deepEqual(await run(acknowledgement, { typeCheck: true, os }), [
    'child exited before startup',
    'duplicate startup acknowledgement',
    'stopped before startup',
  ])
})

// Check the library body, too. Checking an import only verifies the calling code.
test('a cleanup failure propagates when the body succeeds', async () => {
  const code = `${helper}
async def fail() -> None:
    raise ValueError('callback-failed')

async def main() -> None:
    async with Cleanup() as scope:
        scope.defer('success', fail)

asyncio.run(main())`
  await t.throwsAsync(() => run(code, { typeCheck: true }), {
    instanceOf: MontyRuntimeError,
    message: 'ValueError: callback-failed',
  })
})

async function drive(mode: 'success' | 'failure' | 'cancel', restore: boolean) {
  let session = await pool().checkout({ typeCheck: true, typeCheckStubs: 'async def exchange(label: str) -> str: ...' })
  try {
    let step = await session.feedStart(driver, { os })
    while (step instanceof FunctionSnapshot && step.isOsFunction) step = await step.resumeAuto()
    const labels = [
      'child',
      'inner-success',
      'inner-always',
      'parent-work',
      mode === 'failure' ? 'outer-failure' : 'outer-success',
      'outer-always',
    ]
    for (const label of labels) {
      if (!(step instanceof FunctionSnapshot)) return t.fail(`expected exchange at ${label}`)
      t.is(step.functionName, 'exchange')
      t.deepEqual(step.args, [label])
      const { callId } = step
      step = await step.resumeFuture()
      if (!(step instanceof FutureSnapshot)) return t.fail(`expected wait at ${label}`)
      t.deepEqual(step.pendingCallIds, [callId])
      if (mode === 'cancel' && label === 'outer-success') {
        step = await step.cancel('FIRST')
        if (!(step instanceof FutureSnapshot)) return t.fail('cancellation interrupted protected cleanup')
        t.deepEqual(step.pendingCallIds, [callId])
      }
      if (restore) {
        const bytes = await step.dump()
        await session.close()
        session = await pool().checkout()
        step = await session.loadSnapshot(bytes)
        if (!(step instanceof FutureSnapshot)) return t.fail(`expected restored wait at ${label}`)
        t.deepEqual(step.pendingCallIds, [callId])
      }
      const reply = [{ callId, value: label === 'child' ? mode : 'ok' }]
      if (mode === 'failure' && label === 'outer-always') {
        await t.throwsAsync(step.resume(reply), { instanceOf: MontyRuntimeError, message: 'ValueError: body-original' })
        return
      }
      step =
        mode === 'cancel' && label === 'outer-always' ? await step.cancel('SECOND', reply) : await step.resume(reply)
    }
    if (!(step instanceof MontyComplete)) return t.fail('expected completion after outer cleanup')
    if (mode === 'cancel') {
      const outcome = step.output as Map<string, unknown>
      t.is(outcome.get('status'), 'cancelled')
      t.is(outcome.get('reason'), 'FIRST')
      t.regex(String(outcome.get('error')), /asyncio\.CancelledError: FIRST$/)
    } else {
      t.is(step.output, 'done')
    }
  } finally {
    await session.close()
  }
}

for (const restore of [false, true]) {
  const path = restore ? 'restoring each wait' : 'uninterrupted'
  test(`typed cleanup on success, ${path}`, () => drive('success', restore))
  test(`typed cleanup preserves the original failure, ${path}`, () => drive('failure', restore))
  test.skipIf(!isWasm)(`typed cleanup finishes under repeated cancellation, ${path}`, () => drive('cancel', restore))
}
