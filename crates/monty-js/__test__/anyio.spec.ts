/// <reference types="vite/client" />

import { test } from 'vitest'
import { MontyTypingError } from '@pydantic/monty'
import events from '../../monty/tests/fixtures/concurrency/anyio/events.json?raw'
import program from '../../monty/tests/fixtures/concurrency/anyio/public.py?raw'
import { t } from './assertions.js'
import { setupPool } from './helpers.js'

const { run } = setupPool()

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
