import { test } from 'vitest'

import { Monty, MontyCrashedError, MontyRuntimeError } from '@pydantic/monty/wasm'
import { t } from './assertions.js'

test('a hard allocator limit traps the component and the pool recovers', async () => {
  await using pool = await Monty.create({ maxProcesses: 1 })
  await using session = await pool.checkout({ limits: { maxMemory: 1024 } })
  // Component argument allocation precedes interpreter checkpoints; a trap has no allocator-specific exit code.
  const error = await t.throwsAsync(() => session.feedRun('# ' + 'a'.repeat(16 * 1024 * 1024)), {
    instanceOf: MontyCrashedError,
  })
  t.is(error.message, 'worker exited without a turn-ending event')
  await using next = await pool.checkout()
  t.is(await next.feedRun('3 + 3'), 6)
})

test('the Wasm export stack stays bounded even with a higher Python recursion limit', async () => {
  await using pool = await Monty.create()
  await using session = await pool.checkout({ limits: { maxRecursionDepth: 4000 } })
  // Each list and the innermost integer consume one level.
  const value = await session.feedRun('x = 1\nfor _ in range(511):\n    x = [x]\nx')
  t.true(Array.isArray(value))
  const error = await t.throwsAsync(() => session.feedRun('[x]'), { instanceOf: MontyRuntimeError })
  t.is(error.message, 'RecursionError: maximum recursion depth exceeded during host export')
  t.is(await session.feedRun('x = None\n40 + 2'), 42)
})
