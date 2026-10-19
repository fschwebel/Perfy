// Pure tests of the policy, the HTML parser and the extractors, and of the offline parser command on a cache
// built from the fixture pages. No browser, no network.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  ORIGIN, Pacer, allowedUrl, blockedReason, boardSlug, chipsetOfSlug, modelFromSlug, modelName, smbiosProduct,
  findDate, parseHtml, textOf, bodyText, titleOf, extractBoardLinks, extractBiosRows, extractBiosRowsFromJson,
  newestStable, extractSpec, validateTargets, saveCached, listUrl, listKey, inferScope, parseScopeAnswer, SCOPE,
  listPageUrl, listPageKey, nextPageUrl, boardSet,
} from '../lib.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const SITE = path.join(HERE, 'fixtures', 'site');
const fixture = (...p) => fs.readFileSync(path.join(SITE, ...p), 'utf8');
const AM5 = ['A620', 'B650', 'B650E', 'X670', 'X670E', 'B840', 'B850', 'X870', 'X870E'];

test('only the exact origin is allowed', () => {
  assert.equal(allowedUrl('https://www.gigabyte.com/Motherboard/AM5#x', ORIGIN).href, 'https://www.gigabyte.com/Motherboard/AM5');
  assert.equal(allowedUrl('/Motherboard/AM5', ORIGIN, 'https://www.gigabyte.com/x').href, 'https://www.gigabyte.com/Motherboard/AM5');
  for (const bad of ['http://www.gigabyte.com/', 'https://gigabyte.com/', 'https://download.gigabyte.com/a.zip',
    'https://www.gigabyte.com.example.net/', 'https://www.gigabyte.com:8443/', 'https://u:p@www.gigabyte.com/',
    'https://example.invalid/Motherboard/B650', 'javascript:alert(1)', 'not a url']) {
    assert.equal(allowedUrl(bad, ORIGIN), null, bad);
  }
});

test('board slugs and chipsets are read from product paths', () => {
  const u = (p) => new URL(p, ORIGIN);
  assert.equal(boardSlug(u('/Motherboard/B650-AORUS-ELITE-AX-rev-10')), 'B650-AORUS-ELITE-AX-rev-10');
  assert.equal(boardSlug(u('/Motherboard/B650-AORUS-ELITE-AX-rev-10/support')), 'B650-AORUS-ELITE-AX-rev-10');
  assert.equal(boardSlug(u('/Motherboard/X870E-AORUS-MASTER/sp')), 'X870E-AORUS-MASTER');
  assert.equal(boardSlug(u('/Graphics-Card/GV-N5090')), null);
  assert.equal(boardSlug(u('/Motherboard/a/b/c')), null);
  assert.equal(chipsetOfSlug('B650M-DS3H', AM5), 'B650');
  assert.equal(chipsetOfSlug('B650E-AORUS-MASTER', AM5), 'B650E');
  assert.equal(chipsetOfSlug('X870I-AORUS-PRO-ICE', AM5), 'X870');
  assert.equal(chipsetOfSlug('TRX50-AERO-D', AM5), null);
  assert.equal(chipsetOfSlug('X570-AORUS-MASTER', SCOPE.AM4), 'X570', 'X570 boards released from 2020 on are in scope');
  assert.equal(chipsetOfSlug('X570S-AORUS-MASTER', SCOPE.AM4), 'X570S');
  assert.equal(chipsetOfSlug('B450-AORUS-ELITE', SCOPE.AM4), null, 'B450 is out of scope');
});

test('model names keep the revision and the SMBIOS product drops it', () => {
  assert.equal(modelFromSlug('B650-AORUS-ELITE-AX-rev-10'), 'B650 AORUS ELITE AX (rev. 1.0)');
  assert.equal(modelFromSlug('B650M-GAMING-PLUS-rev-1x'), 'B650M GAMING PLUS (rev. 1.x)');
  assert.equal(modelFromSlug('X870E-AORUS-MASTER'), 'X870E AORUS MASTER');
  assert.equal(smbiosProduct('B650 AORUS ELITE AX (rev. 1.0)'), 'B650 AORUS ELITE AX');
  assert.equal(modelName(parseHtml('<h1>Specification</h1><title>X | Y</title>'), 'Z790-UD'), 'Z790 UD', 'unrelated headings fall back to the slug');
  assert.equal(modelName(parseHtml('<h1>Z790 UD AX</h1>'), 'Z790-UD-AX'), 'Z790 UD AX');
});

test('dates are read in unambiguous forms only', () => {
  assert.equal(findDate('released 2024/09/27').value, '2024-09-27');
  assert.equal(findDate('2024-9-7').value, '2024-09-07');
  assert.equal(findDate('Mar 3, 2025').value, '2025-03-03');
  assert.equal(findDate('3 March 2025').value, '2025-03-03');
  assert.equal(findDate('09/27/2024'), null);
  assert.equal(findDate('2024/02/30'), null);
});

test('the HTML parser tolerates quoted angle brackets, comments and unclosed cells', () => {
  const root = parseHtml('<!-- <p>hidden</p> --><div title="a > b">one<script>var s = "</div>";</script><table><tr><td>a<td>b<tr><td>c</table></div>');
  assert.equal(textOf(root), 'one\na\nb\nc');
  assert.equal(titleOf(parseHtml('<head><title>A &amp; B</title></head>')), 'A & B');
});

test('the list page yields the in-scope boards once, and refuses off-origin links', () => {
  const html = fixture('lists', 'fid-9001.html').replaceAll('{{OFFSITE}}', 'http://localhost:1');
  const r = extractBoardLinks(parseHtml(html), `${ORIGIN}/Motherboard/AM5`, ORIGIN, AM5);
  assert.deepEqual(r.boards, [
    { slug: 'B650-AORUS-ELITE-AX-rev-10', chipset: 'B650' },
    { slug: 'X870E-AORUS-MASTER', chipset: 'X870E' },
    { slug: 'B650M-GAMING-PLUS-rev-1x', chipset: 'B650' },
  ]);
  assert.deepEqual(r.outOfScope, ['TRX50-AERO-D-rev-10']);
  assert.deepEqual(r.refused, ['https://example.invalid/Motherboard/B650-OFFSITE', 'http://localhost:1/Motherboard/B650-ELSEWHERE']);
});

test('the BIOS table yields every release with the beta marked, and the newest stable one is chosen', () => {
  const rows = extractBiosRows(parseHtml(fixture('Motherboard', 'B650-AORUS-ELITE-AX-rev-10', 'support.html')));
  assert.deepEqual(rows, [
    { version: 'F33b', date: '2025-03-14', beta: true },
    { version: 'F32', date: '2025-01-20', beta: false },
    { version: 'F31', date: '2024-11-05', beta: false },
  ]);
  assert.deepEqual(newestStable(rows), { version: 'F32', date: '2025-01-20', beta: false });
});

test('a list of beta releases only has no newest stable release', () => {
  const rows = extractBiosRows(parseHtml(fixture('Motherboard', 'B650M-GAMING-PLUS-rev-1x', 'support.html')));
  assert.deepEqual(rows, [{ version: 'F2a', date: '2025-03-03', beta: true }]);
  assert.equal(newestStable(rows), null);
});

test('BIOS releases are read from the JSON a page loaded', () => {
  const json = JSON.parse(fixture('api', 'bios-X870E-AORUS-MASTER.json'));
  const rows = extractBiosRowsFromJson([json, { user: { name: 'not a release' } }]);
  assert.deepEqual(rows.map((r) => `${r.version} ${r.date} ${r.beta}`), ['F7a 2025-05-02 true', 'F6 2025-04-11 false', 'F5 2025-02-27 false']);
  assert.equal(newestStable(rows).version, 'F6');
});

test('memory facts are read from both specification layouts', () => {
  assert.deepEqual(extractSpec(parseHtml(fixture('Motherboard', 'B650-AORUS-ELITE-AX-rev-10', 'sp.html'))),
    { memoryType: 'DDR5', dimmSlots: 4, maxMemoryGib: 192 });
  assert.deepEqual(extractSpec(parseHtml(fixture('Motherboard', 'X870E-AORUS-MASTER', 'sp.html'))),
    { memoryType: 'DDR5', dimmSlots: 4, maxMemoryGib: 256 });
  assert.deepEqual(extractSpec(parseHtml('<body>Overview of the product, no specification here.</body>')),
    { memoryType: null, dimmSlots: null, maxMemoryGib: null });
});

test('challenge and error pages are recognised, content pages are not', () => {
  const challenge = parseHtml(fixture('challenge.html'));
  assert.match(blockedReason({ status: 200, title: titleOf(challenge), text: bodyText(challenge), url: `${ORIGIN}/`, origin: ORIGIN }), /Access Denied/);
  assert.equal(blockedReason({ status: 403, title: 'x', text: 'y'.repeat(300), url: `${ORIGIN}/`, origin: ORIGIN }), 'HTTP 403');
  assert.match(blockedReason({ status: 200, title: 'Just a moment...', text: '', url: `${ORIGIN}/`, origin: ORIGIN }), /Just a moment/);
  assert.match(blockedReason({ status: 200, title: 'Products', text: 'Please verify you are a human: press & hold', url: `${ORIGIN}/`, origin: ORIGIN }), /verify you are a human/);
  assert.match(blockedReason({ status: 200, title: 'ok', text: 'z'.repeat(300), url: 'https://example.invalid/', origin: ORIGIN }), /left the allowed origin/);
  assert.equal(blockedReason({ status: 200, title: 'ok', text: 'z'.repeat(50), url: `${ORIGIN}/`, origin: ORIGIN }), 'nearly empty page');
  const content = parseHtml(fixture('Motherboard', 'B650-AORUS-ELITE-AX-rev-10', 'support.html'));
  assert.equal(blockedReason({ status: 200, title: titleOf(content), text: bodyText(content), url: `${ORIGIN}/Motherboard/B650-AORUS-ELITE-AX-rev-10/support`, origin: ORIGIN }), null);
});

test('the pacer waits at least the minimum interval plus the drawn jitter', async () => {
  let now = 10000;
  const slept = [];
  const pacer = new Pacer({ now: () => now, sleep: async (ms) => { slept.push(ms); now += ms; }, random: () => 0.999 });
  await pacer.beforeNavigation();
  assert.deepEqual(slept, [], 'the first navigation does not wait');
  now += 200;
  await pacer.beforeNavigation();
  assert.deepEqual(slept, [1300], '1000 ms + 500 ms jitter - 200 ms already elapsed');
  now += 5000;
  assert.equal(pacer.delay(), 0);
});

test('the committed targets are valid list pages', () => {
  const lists = validateTargets(JSON.parse(fs.readFileSync(path.join(HERE, '..', 'targets.json'), 'utf8')), ORIGIN);
  assert.deepEqual(lists[0], { url: `${ORIGIN}/Motherboard/All-Series?fid=3065,3066`, socket: 'AM5', chipsets: ['X870', 'X870E'] });
});

test('targets must be list pages of the origin with in-scope chipsets of their socket', () => {
  const t = (url, socket, chipsets) => () => validateTargets({ lists: [{ url, socket, chipsets }] }, ORIGIN);
  const list = `${ORIGIN}/Motherboard/All-Series?fid=1,2`;
  assert.equal(t(list, 'AM5', ['B650'])().length, 1);
  assert.deepEqual(validateTargets({ lists: [] }, ORIGIN), []);
  assert.throws(t('https://example.invalid/Motherboard/All-Series?fid=1', 'AM5', ['B650']), /url is not/);
  assert.throws(t(`${ORIGIN}/Motherboard/AM5`, 'AM5', ['B650']), /url is not/);
  assert.throws(t(list, 'AM4', ['B450']), /in-scope AM4 chipsets/);
  assert.throws(t(list, 'AM5', ['B550']), /in-scope AM5 chipsets/);
  assert.throws(t(list, 'TR5', ['TRX50']), /socket not in/);
  assert.throws(() => validateTargets({ lists: [{ url: list, socket: 'AM5', chipsets: ['B650'] }, { url: list, socket: 'AM5', chipsets: ['X870'] }] }, ORIGIN), /duplicate url/);
});

test('list page addresses are recognised in canonical form only', () => {
  assert.equal(listUrl(`${ORIGIN}/Motherboard/All-Series?fid=3065,3066`, ORIGIN), `${ORIGIN}/Motherboard/All-Series?fid=3065,3066`);
  assert.equal(listUrl(`${ORIGIN}/Motherboard/All-Series?fid=3065%2C3066#top`, ORIGIN), `${ORIGIN}/Motherboard/All-Series?fid=3065,3066`);
  for (const bad of [`${ORIGIN}/Motherboard/All-Series`, `${ORIGIN}/Motherboard/All-Series?fid=1&x=2`,
    `${ORIGIN}/Motherboard/AM4`, 'https://gigabyte.com/Motherboard/All-Series?fid=1', `${ORIGIN}/Motherboard/All-Series?fid=abc`]) {
    assert.equal(listUrl(bad, ORIGIN), null, bad);
  }
  assert.equal(listKey(`${ORIGIN}/Motherboard/All-Series?fid=3065,3066`), 'all-series-fid-3065-3066');
});

test('a page parameter is dropped from a list address, and page n is the list address plus page=n', () => {
  const list = `${ORIGIN}/Motherboard/All-Series?fid=3065,3066`;
  assert.equal(listUrl(`${list}&page=2`, ORIGIN), list);
  assert.equal(listUrl(`${ORIGIN}/Motherboard/All-Series?page=3&fid=3065,3066`, ORIGIN), list);
  assert.equal(listUrl(`${list}&page=2&page=3`, ORIGIN), null);
  assert.equal(listUrl(`${list}&page=x`, ORIGIN), null);
  assert.throws(() => validateTargets({ lists: [{ url: `${list}&page=2`, socket: 'AM5', chipsets: ['X870'] }] }, ORIGIN), /url is not/);
  assert.equal(listPageUrl(list, 1), list);
  assert.equal(listPageUrl(list, 3), `${list}&page=3`);
  assert.equal(listPageKey(list, 3), 'all-series-fid-3065-3066-p3');
});

test('the next list page is the one the page links to: rel=next, a Next label or arrow, or the next number', () => {
  const list = `${ORIGIN}/Motherboard/All-Series?fid=1`;
  const next = (html, n = 1, at = list) => nextPageUrl(parseHtml(html), at, ORIGIN, list, n);
  assert.equal(next(`<link rel="next" href="${list}&page=2">`), `${list}&page=2`);
  assert.equal(next('<a href="?fid=1&page=2">Next</a>'), `${list}&page=2`);
  assert.equal(next('<a aria-label="Next page" href="?fid=1&page=2"><svg></svg></a>'), `${list}&page=2`);
  assert.equal(next('<a href="?fid=1&page=4">›</a>', 3, `${list}&page=3`), `${list}&page=4`);
  assert.equal(next('<a href="?fid=1">1</a><a href="?fid=1&page=3">3</a>', 2, `${list}&page=2`), `${list}&page=3`);
  assert.equal(next('<a class="disabled" href="?fid=1&page=2">Next</a>'), null, 'a disabled link');
  assert.equal(next('<a href="?fid=2&page=2">Next</a>'), null, 'another list');
  assert.equal(next('<a href="https://example.invalid/Motherboard/All-Series?fid=1&page=2">Next</a>'), null, 'another origin');
  assert.equal(next('<a href="?fid=1">Next</a>'), null, 'the page itself');
  assert.equal(next('<p>No pagination</p>'), null);
});

test('the board set of a list page holds every board link, in scope or not, once', () => {
  const html = fixture('lists', 'fid-9003.html');
  assert.deepEqual(boardSet(parseHtml(html), `${ORIGIN}/x`, ORIGIN), ['a520m-k-v2-rev-1x', 'b450-aorus-elite-v2-rev-10', 'b550-aorus-elite-v2-rev-10', 'x570-aorus-master-rev-10']);
  assert.deepEqual(boardSet(parseHtml('<a href="/Motherboard/All-Series?fid=1">x</a>'), `${ORIGIN}/x`, ORIGIN), []);
});

test('the scope of a list page is inferred from its in-scope board links', () => {
  const page = (f) => parseHtml(fixture('lists', f).replaceAll('{{OFFSITE}}', 'http://localhost:1'));
  assert.deepEqual(inferScope(page('fid-9001.html'), `${ORIGIN}/x`, ORIGIN), { socket: 'AM5', chipsets: ['B650', 'X870E'] });
  assert.deepEqual(inferScope(page('fid-9003.html'), `${ORIGIN}/x`, ORIGIN), { socket: 'AM4', chipsets: ['A520', 'B550', 'X570'] });
  assert.deepEqual(inferScope(parseHtml('<a href="/Motherboard/B650-X">a</a><a href="/Motherboard/Z790-Y">b</a>'), `${ORIGIN}/x`, ORIGIN),
    { socket: null, chipsets: [] }, 'boards of two sockets: no guess');
});

test('a typed scope names a socket and in-scope chipsets of that socket', () => {
  assert.deepEqual(parseScopeAnswer('AM5 X870E X870'), { socket: 'AM5', chipsets: ['X870', 'X870E'] });
  assert.deepEqual(parseScopeAnswer('lga 1700: z790, b760'), { socket: 'LGA1700', chipsets: ['B760', 'Z790'] });
  assert.match(parseScopeAnswer('AM4 B450 B550').error, /not in the AM4 scope: B450/);
  assert.deepEqual(parseScopeAnswer('AM4 X570 B550'), { socket: 'AM4', chipsets: ['B550', 'X570'] });
  assert.match(parseScopeAnswer('AM5').error, /at least one chipset/);
  assert.match(parseScopeAnswer('X870E').error, /first word must be a socket/);
  assert.deepEqual(SCOPE.AM4, ['A520', 'B550', 'X570', 'X570S']);
});

test('the offline parser builds the TSV from a cache of saved pages', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'perfy-test-gbparse-'));
  const meta = (kind, key, url) => ({ kind, key, url, fetched_utc: '2026-10-06T00:00:00Z', usable: true, json: [] });
  const listPageUrl = `${ORIGIN}/Motherboard/All-Series?fid=9001`;
  const targetsFile = path.join(dir, 'targets.json');
  fs.writeFileSync(targetsFile, JSON.stringify({ lists: [{ url: listPageUrl, socket: 'AM5', chipsets: ['B650', 'X870E'] }] }));
  saveCached(dir, 'list', listPageKey(listPageUrl, 1), fixture('lists', 'fid-9001.html').replaceAll('{{OFFSITE}}', 'http://localhost:1'),
    meta('list', listPageKey(listPageUrl, 1), listPageUrl));
  for (const slug of ['B650-AORUS-ELITE-AX-rev-10', 'B650M-GAMING-PLUS-rev-1x']) {
    saveCached(dir, 'spec', slug, fixture('Motherboard', slug, 'sp.html'), meta('spec', slug, `${ORIGIN}/Motherboard/${slug}/sp`));
    saveCached(dir, 'bios', slug, fixture('Motherboard', slug, 'support.html'), meta('bios', slug, `${ORIGIN}/Motherboard/${slug}/support`));
  }
  // The X870E support page as saved before its script ran: the releases come from the JSON it loaded.
  const x = 'X870E-AORUS-MASTER';
  saveCached(dir, 'spec', x, fixture('Motherboard', x, 'sp.html'), meta('spec', x, `${ORIGIN}/Motherboard/${x}/sp`));
  saveCached(dir, 'bios', x, fixture('Motherboard', x, 'support.html'),
    { ...meta('bios', x, `${ORIGIN}/Motherboard/${x}/support`), json: [JSON.parse(fixture('api', `bios-${x}.json`))] });
  const r = spawnSync(process.execPath, [path.join(HERE, '..', 'parse.mjs'), '--data-dir', dir, '--targets', targetsFile], { encoding: 'utf8' });
  assert.equal(r.status, 0, r.stderr);
  assert.match(r.stdout, /^3 row\(s\), 0 board\(s\) pending, 1 problem\(s\)/);
  assert.match(r.stdout, /B650M-GAMING-PLUS-rev-1x: no non-beta BIOS release found \(1 release\(s\) listed\)/);
  const expected = fs.readFileSync(path.join(HERE, 'fixtures', 'expected-local.tsv'), 'utf8').replaceAll('{{ORIGIN}}', ORIGIN);
  assert.equal(fs.readFileSync(path.join(dir, 'gigabyte.tsv'), 'utf8'), expected);
});
