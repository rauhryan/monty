import { constants, zstdCompressSync, zstdDecompressSync } from 'node:zlib'
import { expect, test } from 'vitest'

import { FunctionSnapshot, MontyComplete } from '@pydantic/monty'
import { compressSnapshot, decompressSnapshot } from '@pydantic/monty/zstd'
import { setupPool } from './helpers.js'

const { pool } = setupPool()

test('standard Zstandard frames preserve the exact bytes of a sliced view', () => {
  const bytes = Uint8Array.of(9, 0, 255, 1, 7).subarray(1, 4)
  expect([...zstdDecompressSync(compressSnapshot(bytes))]).toEqual([...bytes])

  const frame = zstdCompressSync(bytes)
  const padded = Buffer.concat([Buffer.of(0), frame, Buffer.of(0)])
  expect([...decompressSnapshot(padded.subarray(1, -1), bytes.length)]).toEqual([...bytes])
})

test('decompression requires a positive safe integer byte limit', () => {
  const frame = compressSnapshot(Uint8Array.of(42))
  // @ts-expect-error JavaScript callers can omit the required limit.
  expect(() => decompressSnapshot(frame)).toThrow(RangeError)
  for (const limit of [0, -1, 1.5, NaN, Infinity, Number.MAX_SAFE_INTEGER + 1]) {
    expect(() => decompressSnapshot(frame, limit)).toThrow(RangeError)
  }
})

test('content size covers each header width and frames with a window descriptor', () => {
  for (const length of [0, 255, 256, 65_791, 65_792, 4 * 1024 * 1024]) {
    const bytes = Buffer.alloc(length, 42)
    expect(bytes.equals(decompressSnapshot(compressSnapshot(bytes), length + 1))).toBe(true)
  }
  // A single raw byte (42) with the optional eight-byte encoding of its content size.
  const wide = Buffer.from('28b52ffde001000000000000000900002a', 'hex')
  expect([...decompressSnapshot(wide, 1)]).toEqual([42])
})

test('decompression requires a frame with a declared content size', () => {
  const frame = zstdCompressSync(Buffer.of(42), { params: { [constants.ZSTD_c_contentSizeFlag]: 0 } })
  expect(() => decompressSnapshot(frame, 1)).toThrow(/declare its content size/)
})

test('decompression accepts the exact limit and rejects larger output or invalid frames', () => {
  const bytes = Buffer.alloc(1024 * 1024, 42)
  const frame = compressSnapshot(bytes)
  expect(bytes.equals(decompressSnapshot(frame, bytes.length))).toBe(true)
  expect(() => decompressSnapshot(frame, bytes.length - 1)).toThrow(
    expect.objectContaining({ code: 'ERR_BUFFER_TOO_LARGE' }),
  )
  expect(() => decompressSnapshot(Uint8Array.of(1, 2, 3), bytes.length)).toThrow()
  expect(() => decompressSnapshot(frame.subarray(0, -1), bytes.length)).toThrow()
})

test('decompression requires one complete frame including its optional checksum', () => {
  const bytes = Buffer.of(1, 2, 3)
  const frame = zstdCompressSync(bytes, { params: { [constants.ZSTD_c_checksumFlag]: 1 } })
  expect(bytes.equals(decompressSnapshot(frame, bytes.length))).toBe(true)
  for (let length = 0; length < frame.length; length++) {
    expect(() => decompressSnapshot(frame.subarray(0, length), bytes.length)).toThrow()
  }
  for (const suffix of [Buffer.of(42), compressSnapshot(Buffer.alloc(0)), frame]) {
    expect(() => decompressSnapshot(Buffer.concat([frame, suffix]), 1024)).toThrow()
  }
})

test('an idle session restores from compressed storage', async () => {
  let dump: Uint8Array
  {
    await using session = await pool().checkout()
    await session.feedRun('x = 40')
    dump = await session.dump()
  }
  const stored = compressSnapshot(dump)
  await using restored = await pool().checkout()
  await restored.loadSession(decompressSnapshot(stored, dump.length))
  expect(await restored.feedRun('x + 2')).toBe(42)
})

test('a suspended call resumes from compressed storage', async () => {
  let dump: Uint8Array
  {
    await using session = await pool().checkout()
    const snapshot = await session.feedStart('fetch() + 2')
    if (!(snapshot instanceof FunctionSnapshot)) throw new Error('expected a function call')
    dump = await snapshot.dump()
  }
  const stored = compressSnapshot(dump)
  await using restored = await pool().checkout()
  const snapshot = await restored.loadSnapshot(decompressSnapshot(stored, dump.length))
  if (!(snapshot instanceof FunctionSnapshot)) throw new Error('expected a function call')
  const result = await snapshot.resume(40)
  if (!(result instanceof MontyComplete)) throw new Error('expected completion')
  expect(result.output).toBe(42)
})
