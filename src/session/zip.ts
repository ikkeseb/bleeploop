// src/session/zip.ts
// Minimal store-only (no compression) ZIP container writer. PURE — no Web Audio / DOM / Tauri imports,
// so a Node verify guard can import it directly (verify/guards/zip.mjs) and it builds/verifies on the
// Mac half. Exists to bundle the WAV-export deliverable into ONE file: the stems + master + session.json land
// and move together, the native save writes one file (`src-tauri/src/export_save.rs`), and the browser
// rig's <a download> stays one gesture. Store method (0) avoids a DEFLATE
// dependency; WAV/JSON are already effectively incompressible-enough for a v0 export.

import { wavLayout, writeWav, type WavSource } from './wav.ts';

export type WavEntry = { name: string; wav: WavSource };
export type ZipInput = ZipEntry | WavEntry;

/** Precomputed CRC-32 (IEEE 802.3, polynomial 0xEDB88320) lookup table. */
const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

/** CRC-32 of a byte array (unsigned 32-bit). */
export function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff;
  for (let i = 0; i < bytes.length; i++) c = CRC_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

export interface ZipEntry {
  /** File name inside the archive (forward slashes for any folders; ASCII names only for v0). */
  name: string;
  data: Uint8Array;
}

/**
 * Build a valid store-only (uncompressed) ZIP archive from `entries`. `date` stamps the DOS
 * modified-time field (defaults to now). Returns the complete archive bytes: a Local File Header +
 * name + data per entry, then the Central Directory, then the End Of Central Directory record.
 */
export function makeZip(entries: ZipInput[], date = new Date()): Uint8Array<ArrayBuffer> {
  const enc = new TextEncoder();
  // DOS time/date: 2-second resolution; year is offset from 1980.
  const dosTime =
    ((date.getHours() & 0x1f) << 11) | ((date.getMinutes() & 0x3f) << 5) | ((date.getSeconds() >> 1) & 0x1f);
  const yr = date.getFullYear() - 1980;
  const dosDate = (((yr < 0 ? 0 : yr) & 0x7f) << 9) | (((date.getMonth() + 1) & 0xf) << 5) | (date.getDate() & 0x1f);

  // Store-only: sizes are known before encoding. Reserve one archive, including both copies of
  // each name, so a full jam never needs a second set of WAV buffers alongside it.
  const files = entries.map((entry) => ({
    entry, name: enc.encode(entry.name),
    size: 'wav' in entry ? wavLayout(entry.wav).byteLength : entry.data.length,
  }));
  const centralStart = files.reduce((n, f) => n + 30 + f.name.length + f.size, 0);
  const centralSize = files.reduce((n, f) => n + 46 + f.name.length, 0);
  const out = new Uint8Array(centralStart + centralSize + 22);
  let offset = 0;
  let central = centralStart;
  for (const { entry, name, size } of files) {
    const start = offset + 30 + name.length;
    const payload = out.subarray(start, start + size);
    if ('wav' in entry) writeWav(payload, entry.wav);
    else payload.set(entry.data);

    // Flags, compression method (store), extra fields, comments and attributes all stay zero.
    const local = new DataView(out.buffer, offset, 30);
    local.setUint32(0, 0x04034b50, true);
    local.setUint16(4, 20, true); // version needed to extract (2.0)
    local.setUint16(10, dosTime, true);
    local.setUint16(12, dosDate, true);
    local.setUint32(14, crc32(payload), true);
    local.setUint32(18, size, true); // compressed size == uncompressed size
    local.setUint32(22, size, true);
    local.setUint16(26, name.length, true);
    out.set(name, offset + 30);

    const directory = new DataView(out.buffer, central, 46);
    directory.setUint32(0, 0x02014b50, true);
    directory.setUint16(4, 20, true); // version made by
    // Version needed through extra field length are identical in both headers.
    out.copyWithin(central + 6, offset + 4, offset + 30);
    directory.setUint32(42, offset, true);
    out.set(name, central + 46);
    offset = start + size;
    central += 46 + name.length;
  }

  const eocd = new DataView(out.buffer, central, 22);
  eocd.setUint32(0, 0x06054b50, true); // end of central directory signature
  eocd.setUint16(8, files.length, true);
  eocd.setUint16(10, files.length, true);
  eocd.setUint32(12, centralSize, true);
  eocd.setUint32(16, centralStart, true);
  return out;
}
