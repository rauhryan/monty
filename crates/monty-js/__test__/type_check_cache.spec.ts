import { expect, test } from 'vitest'

import { ExternalModule, Monty, MontyRuntimeError, MontyTypingError, NOT_HANDLED } from '@pydantic/monty'
import { setupPool } from './helpers.js'

// Reuse one live worker, including after a failed feed.
const { pool, run } = setupPool({ maxProcesses: 1, cacheTypeChecks: true })
const checked = { typeCheck: true, importPrelude: false }

test('a repeated program runs with fresh inputs and retains its types across a dump', async () => {
  const config = { ...checked, typeCheckStubs: 'value: int' }
  const code = 'x: int = value + 1\nx'
  expect(await run(code, { ...config, inputs: { value: 0 } })).toBe(1)
  let dump: Uint8Array
  {
    await using session = await pool().checkout(config)
    expect(await session.feedRun(code, { inputs: { value: 41 } })).toBe(42)
    dump = await session.dump()
  }
  {
    await using restored = await pool().checkout()
    await restored.loadSession(dump)
    expect(await restored.feedRun('x + 1')).toBe(43)
    await expect(restored.feedRun('y: str = x')).rejects.toBeInstanceOf(MontyTypingError)
  }
  await expect(run(code, { ...config, typeCheckStubs: 'value: str', inputs: { value: 41 } })).rejects.toBeInstanceOf(
    MontyTypingError,
  )
})

test('the prelude and host module declarations are part of the check', async () => {
  const code = 'math.sqrt(4)'
  expect(await run(code, { ...checked, importPrelude: true })).toBe(2)
  await expect(run(code, checked)).rejects.toBeInstanceOf(MontyTypingError)

  const useModule = (stubs: string) =>
    run('import tools\ntools.answer + 1', {
      ...checked,
      externalModules: { tools: new ExternalModule({ answer: 41 }, { stubs }) },
    })
  expect(await useModule('answer: int')).toBe(42)
  await expect(useModule('answer: str')).rejects.toBeInstanceOf(MontyTypingError)
})

test('file imports are resolved again and runtime consistency checks still run on a hit', async () => {
  const code = 'import served\nserved.answer + 1'
  const contents = 'answer: int = 41\n'
  const read = (source: () => string) =>
    run(code, { ...checked, os: (_name, args) => (args[0] === '/served.py' ? source() : NOT_HANDLED) })
  expect(await read(() => contents)).toBe(42)
  let reads = 0
  await expect(read(() => (++reads === 1 ? contents : 'answer = 0\n'))).rejects.toBeInstanceOf(MontyRuntimeError)
  expect(reads).toBe(2)
  await expect(read(() => "answer: str = 'changed'\n")).rejects.toBeInstanceOf(MontyTypingError)
  await expect(run(code, checked)).rejects.toBeInstanceOf(MontyTypingError)
})

test('an invalid cache option is rejected before it reaches a worker', async () => {
  // @ts-expect-error Untyped JavaScript may pass a non-cloneable value.
  await expect(Monty.create({ cacheTypeChecks: () => true })).rejects.toThrow('cacheTypeChecks must be a boolean')
})

test('a runtime failure on a repeated check rolls back the pending bindings', async () => {
  const config = { ...checked, typeCheckStubs: 'divisor: int' }
  const code = 'quotient: int = 42 // divisor\nquotient'
  expect(await run(code, { ...config, inputs: { divisor: 1 } })).toBe(42)
  await using session = await pool().checkout(config)
  await expect(session.feedRun(code, { inputs: { divisor: 0 } })).rejects.toBeInstanceOf(MontyRuntimeError)
  await expect(session.feedRun('quotient')).rejects.toBeInstanceOf(MontyTypingError)
})

test('a repeated program still uses the current session’s suspension limit', async () => {
  const code = 'fetch() + fetch()'
  const config = { ...checked, typeCheckStubs: 'def fetch() -> int: ...' }
  let calls = 0
  const externalLookup = { fetch: () => ++calls }
  expect(await run(code, { ...config, externalLookup })).toBe(3)
  calls = 0
  await expect(run(code, { ...config, externalLookup, limits: { maxSuspensions: 1 } })).rejects.toThrow(
    /suspension limit 1 exceeded/,
  )
  expect(calls).toBe(1)
})
