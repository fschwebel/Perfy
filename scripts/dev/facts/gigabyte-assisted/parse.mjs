#!/usr/bin/env node
// Offline parser of the assisted Gigabyte session (DEC-113): turns the cached pages under
// <data-dir>\raw\ into <data-dir>\gigabyte.tsv and <data-dir>\parse-report.txt. No browser, no network.
// Usage: node parse.mjs [--data-dir <dir>] [--targets <file>]
//        (defaults: target\facts\gigabyte of the repository, targets.json next to this script)

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { ORIGIN, validateTargets, writeTsv } from './lib.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
let dataDir = path.resolve(HERE, '..', '..', '..', '..', 'target', 'facts', 'gigabyte');
let targetsFile = path.join(HERE, 'targets.json');
const args = process.argv.slice(2);
for (let i = 0; i < args.length; i += 2) {
  if (args[i] === '--data-dir' && args[i + 1]) dataDir = path.resolve(args[i + 1]);
  else if (args[i] === '--targets' && args[i + 1]) targetsFile = path.resolve(args[i + 1]);
  else {
    process.stderr.write('Usage: node parse.mjs [--data-dir <dir>] [--targets <file>]\n');
    process.exit(2);
  }
}
const targets = validateTargets(JSON.parse(fs.readFileSync(targetsFile, 'utf8')), ORIGIN);
const r = writeTsv(dataDir, targets, ORIGIN);
process.stdout.write(`${r.rows} row(s), ${r.pending} board(s) pending, ${r.problems.length} problem(s): `
  + `${path.join(dataDir, 'gigabyte.tsv')}\n`);
for (const p of r.problems) process.stdout.write(`  ${p}\n`);
