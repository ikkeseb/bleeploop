// scripts/win-journey/start/make.mjs: start.cmd with the texts of another language, the logic untouched.
//
//   node scripts/win-journey/start/make.mjs <texts.json> <folder>
//
// The table holds every key of start.cmd's `$text`, and `file`: the name the file gets.

import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

/** Write the start file into `folder`; returns its path. */
export function makeStart({ file, ...texts }, folder) {
  let left = Object.keys(texts);
  const source = readFileSync(join(dirname(fileURLToPath(import.meta.url)), 'start.cmd'), 'utf8').replace(/\r\n/g, '\n');
  const made = source.replace(/(?<=^\$text = @\{\n)[^]*?(?=^\}$)/m, (table) =>
    table.replace(/^( {2}(\w+) = )'.*'$/gm, (_, head, key) => {
      if (typeof texts[key] !== 'string') throw Error(`no text for "${key}"`);
      left = left.filter((k) => k !== key);
      return `${head}'${texts[key].replace(/['\u2018-\u201b]/g, '$&$&')}'`;
    }),
  );
  if (left.length) throw Error(`start.cmd has no text "${left.join('", "')}"`);
  const path = join(folder, file);
  writeFileSync(path, made.replace(/\n/g, '\r\n'));
  return path;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [texts, folder] = process.argv.slice(2);
  console.log(makeStart(JSON.parse(readFileSync(texts, 'utf8')), folder));
}
