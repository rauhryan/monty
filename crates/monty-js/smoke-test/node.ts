import { deepStrictEqual } from 'node:assert'
import { compressSnapshot, decompressSnapshot } from '@pydantic/monty/zstd'
import { runSmokeTest } from './test.js'

const bytes = Uint8Array.of(0, 255, 42)
deepStrictEqual([...decompressSnapshot(compressSnapshot(bytes), bytes.length)], [...bytes])

await runSmokeTest({ expectWorkerPid: true })
