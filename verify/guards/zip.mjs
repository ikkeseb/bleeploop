// Walk the store-only ZIP writer's output independently of the app's reader. Check the
// directory offsets, the original bytes of every entry and independently computed CRCs.
// Run: node verify/guards/zip.mjs
import { crc32, makeZip } from '../../src/session/zip.ts';

let fails = 0,
  checks = 0;
function ok(name, cond, detail = '') {
  checks++;
  if (!cond) {
    fails++;
    console.log(`  FAIL  ${name}  ${detail}`);
  }
}
const enc = new TextEncoder();
const dec = new TextDecoder();

// ---- A. CRC-32 known vector: crc32("123456789") == 0xCBF43926 ----
ok('A.crc32 IEEE vector', crc32(enc.encode('123456789')) === 0xcbf43926, crc32(enc.encode('123456789')).toString(16));
ok('A.crc32 empty == 0', crc32(new Uint8Array(0)) === 0, String(crc32(new Uint8Array(0))));

// ---- B. archive structure: signatures + entry count ----
// Independent CRCs from Python's zlib.crc32. The binary entry spans multiple eight-byte blocks.
const files = [
  { name: 'a.txt', data: enc.encode('hello world'), crc: 0x0d4a1185 },
  { name: 'dir/b.bin', data: Uint8Array.from({ length: 256 }, (_, i) => i), crc: 0x29058c73 },
  { name: 'c.json', data: enc.encode(JSON.stringify({ x: 1 })), crc: 0x3beb595c },
];
const zip = makeZip(files, new Date(2026, 6, 7, 12, 34, 20));
const dv = new DataView(zip.buffer, zip.byteOffset, zip.byteLength);
ok('B.local file header sig @0', dv.getUint32(0, true) === 0x04034b50, dv.getUint32(0, true).toString(16));
// End-Of-Central-Directory is the last 22 bytes (no comment).
const eocdOff = zip.byteLength - 22;
ok('B.EOCD sig', dv.getUint32(eocdOff, true) === 0x06054b50, dv.getUint32(eocdOff, true).toString(16));
ok('B.EOCD total entries == 3', dv.getUint16(eocdOff + 10, true) === 3, String(dv.getUint16(eocdOff + 10, true)));
ok('B.EOCD disk entries == 3', dv.getUint16(eocdOff + 8, true) === 3, String(dv.getUint16(eocdOff + 8, true)));
const centralStart = dv.getUint32(eocdOff + 16, true);
ok('B.central dir sig at recorded offset', dv.getUint32(centralStart, true) === 0x02014b50, dv.getUint32(centralStart, true).toString(16));

// ---- C. local entries, including CRC on views at non-zero offsets ----
{
  let p = 0;
  for (let e = 0; e < files.length; e++) {
    ok(`C.entry${e} local sig`, dv.getUint32(p, true) === 0x04034b50, dv.getUint32(p, true).toString(16));
    const method = dv.getUint16(p + 8, true);
    const crcStored = dv.getUint32(p + 14, true) >>> 0;
    const compSize = dv.getUint32(p + 18, true);
    const uncompSize = dv.getUint32(p + 22, true);
    const nameLen = dv.getUint16(p + 26, true);
    const extraLen = dv.getUint16(p + 28, true);
    const nameStart = p + 30;
    const name = dec.decode(zip.subarray(nameStart, nameStart + nameLen));
    const dataStart = nameStart + nameLen + extraLen;
    const data = zip.subarray(dataStart, dataStart + compSize);
    ok(`C.entry${e} method store`, method === 0, String(method));
    ok(`C.entry${e} comp==uncomp`, compSize === uncompSize, `${compSize}/${uncompSize}`);
    ok(`C.entry${e} name`, name === files[e].name, name);
    ok(`C.entry${e} independent CRC`, crcStored === files[e].crc, crcStored.toString(16));
    ok(`C.entry${e} original payload`, Buffer.compare(data, files[e].data) === 0, name);
    ok(`C.entry${e} payload CRC`, crc32(data) === crcStored, name);
    ok(`C.entry${e} stored length`, uncompSize === data.length, `${uncompSize} vs ${data.length}`);
    p = dataStart + compSize;
  }
  // p now points at the first central directory header.
  ok('C.data ends at central dir', p === centralStart, `${p} vs ${centralStart}`);
}

// ---- D. degenerate archive (a zero-length entry) ----
{
  const zEmpty = makeZip([{ name: 'empty', data: new Uint8Array(0) }]);
  const dvE = new DataView(zEmpty.buffer, zEmpty.byteOffset, zEmpty.byteLength);
  ok('D.empty-file crc == 0', dvE.getUint32(14, true) >>> 0 === 0, dvE.getUint32(14, true).toString(16));
  ok('D.empty-file size == 0', dvE.getUint32(22, true) === 0, String(dvE.getUint32(22, true)));
}

console.log(`\n=== RESULT: ${checks - fails}/${checks} checks passed, ${fails} failed ===`);
if (fails) process.exit(1);
