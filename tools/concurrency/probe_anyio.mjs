// Use the public JS sessions for both workers. No guest path reaches the host filesystem.
import { readFileSync } from 'node:fs'

const { Monty, MontyRuntimeError, NOT_HANDLED } =
  process.argv[2] === 'wasm'
    ? await import('../../crates/monty-js/dist/worker/index.node.js')
    : await import('../../crates/monty-js/dist/index.js')
const { files, cases } = JSON.parse(readFileSync(0, 'utf8'))
const sources = new Map()
for (const [name, source] of Object.entries(files)) {
  sources.set('/' + name, source)
  sources.set('/' + name.replace(/^anyio\//, 'upstream/'), source)
}

const results = {}
const pool = await Monty.create()
try {
  for (const [name, code] of Object.entries(cases)) {
    const session = await pool.checkout()
    const reads = []
    try {
      const output = await session.feedRun(code, {
        os(operation, args) {
          if (operation !== 'Path.read_text') return NOT_HANDLED
          reads.push(args[0])
          return sources.get(args[0]) ?? NOT_HANDLED
        },
      })
      results[name] = { reads, output }
    } catch (error) {
      if (!(error instanceof MontyRuntimeError)) throw error
      results[name] = { reads, error: error.message, traceback: error.display() }
    } finally {
      await session.close()
    }
  }
} finally {
  await pool.close()
}
console.log(JSON.stringify(results))
