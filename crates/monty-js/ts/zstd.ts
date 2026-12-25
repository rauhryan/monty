import { zstdCompressSync, zstdDecompressSync } from 'node:zlib'

/** Encodes an idle session or suspended snapshot dump as a standard Zstandard frame for storage. */
export function compressSnapshot(bytes: Uint8Array): Uint8Array {
  return zstdCompressSync(bytes)
}

/**
 * Decodes one Zstandard frame with a declared content size, up to maxOutputLength bytes.
 * Verify the stored frame's provenance and integrity before decompressing it.
 */
export function decompressSnapshot(bytes: Uint8Array, maxOutputLength: number): Uint8Array {
  if (!Number.isSafeInteger(maxOutputLength) || maxOutputLength <= 0) {
    throw new RangeError('maxOutputLength must be a positive safe integer')
  }
  const expected = frameContentSize(bytes)
  const dump = zstdDecompressSync(bytes, { maxOutputLength })
  if (dump.length !== expected) throw new Error('Zstandard output does not match the declared content size')
  return dump
}

// Some Node versions accept incomplete frames or ignore trailing bytes. Check the
// frame boundaries and declared size (RFC 8878 §3.1.1) without allocating from it.
function frameContentSize(bytes: Uint8Array): number {
  const frame = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  if (frame.length < 5 || frame.readUInt32LE(0) !== 0xfd2fb528) throw new Error('expected a Zstandard frame')

  const descriptor = frame[4]
  const singleSegment = (descriptor & 0x20) !== 0
  const sizeBytes = [singleSegment ? 1 : 0, 2, 4, 8][descriptor >>> 6]
  if (!sizeBytes) throw new Error('Zstandard frame must declare its content size')

  const dictionaryIdBytes = [0, 1, 2, 4][descriptor & 3]
  const offset = 5 + (singleSegment ? 0 : 1) + dictionaryIdBytes
  // Walk the three-byte block headers. A run-length block stores one byte
  // regardless of its regenerated size. Leave decoding and checksum validation to zlib.
  let end = offset + sizeBytes
  while (true) {
    if (end + 3 > frame.length) throw new Error('truncated Zstandard frame')
    const header = frame.readUIntLE(end, 3)
    const type = (header >>> 1) & 3
    if (type === 3) throw new Error('reserved Zstandard block type')
    end += 3 + (type === 1 ? 1 : header >>> 3)
    if (header & 1) break
  }
  if (descriptor & 4) end += 4 // Optional content checksum.
  if (end !== frame.length) throw new Error('expected exactly one complete Zstandard frame')

  if (sizeBytes === 8) return Number(frame.readBigUInt64LE(offset))
  return frame.readUIntLE(offset, sizeBytes) + (sizeBytes === 2 ? 256 : 0)
}
