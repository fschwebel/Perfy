// The crawl loop against the local fixture site, in the installed Google Chrome (headless here: the tests
// open their own browser; the session itself launches only a headed, persistent one). No network access.

import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';
import { crawl, collectLists, installGuard, unattendedReason } from '../crawl.mjs';
import { Pacer, buildTsv, isCached, knownBoards, readCached, listPageKey, MIN_INTERVAL_MS, TSV_HEADER } from '../lib.mjs';
import { startSite, startOffsite, listPage, CHALLENGE } from './site.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
let browser;
before(async () => { browser = await chromium.launch({ channel: 'chrome', headless: true }); });
after(async () => { await browser?.close(); });

const AM5 = ['A620', 'B650', 'B650E', 'X670', 'X670E', 'B840', 'B850', 'X870', 'X870E'];
const fast = () => new Pacer({ minIntervalMs: 50, jitterMs: 10 });

/** Runs one session on a fresh context; returns the summary, the prompts shown, the log and the data dir. */
async function session({ site, lists, dataDir, pageCap = 50, pacer = fast(), onPause = async () => 'go' }) {
  const dir = dataDir ?? fs.mkdtempSync(path.join(os.tmpdir(), 'perfy-test-gbassist-'));
  const context = await browser.newContext({ acceptDownloads: false });
  const page = await context.newPage();
  const prompts = [];
  const events = [];
  try {
    const summary = await crawl({
      context, page, origin: site.origin, targets: lists, dataDir: dir, pageCap, pacer,
      log: (event, detail) => events.push(`${event}\t${detail}`),
      waitForEnter: async ({ message }) => { prompts.push(message); return onPause({ message, page }); },
    });
    return { summary, prompts, events, dir };
  } finally {
    await context.close();
  }
}

const docs = (site, prefix) => site.requests.filter((r) => r.dest === 'document' && r.path.startsWith(prefix));

test('a session reads the list, then each in-scope board, and writes the expected TSV', async () => {
  const offsite = await startOffsite();
  const site = await startSite({ offsite });
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9001`, chipsets: AM5 }];
    const { summary, prompts, events, dir } = await session({ site, lists });
    assert.equal(summary.stopReason, null);
    assert.equal(summary.navigations, 8, 'list page 1, page 2 (404: the end), and two pages for each of three boards');
    assert.equal(prompts.length, 0, 'no pause without a challenge or an error');
    assert.ok(events.includes('list\tAM5 A620/B650/B650E/X670/X670E/B840/B850/X870/X870E: 1 page(s), 3 in-scope board(s); end: page 2: HTTP 404 after the last page'), events.join(' | '));
    const tsv = fs.readFileSync(path.join(HERE, 'fixtures', 'expected-local.tsv'), 'utf8').replaceAll('{{ORIGIN}}', site.origin);
    assert.equal(buildTsv(dir, lists, site.origin).tsv, tsv);
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('off-origin links are refused and never requested', async () => {
  const offsite = await startOffsite();
  const site = await startSite({ offsite });
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9001`, chipsets: AM5 }];
    const { summary, events } = await session({ site, lists });
    assert.deepEqual(offsite.requests, []);
    assert.equal(summary.refused, 2);
    assert.ok(events.some((e) => e.startsWith('refused\t2 link(s)') && e.includes('example.invalid')));
    assert.equal(docs(site, '/Motherboard/TRX50').length, 0, 'out-of-scope boards are not visited');
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('a cached page is never fetched again', async () => {
  const offsite = await startOffsite();
  const site = await startSite({ offsite });
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9001`, chipsets: AM5 }];
    const first = await session({ site, lists });
    const before2 = site.requests.length;
    const second = await session({ site, lists, dataDir: first.dir });
    assert.equal(second.summary.navigations, 0);
    assert.equal(site.requests.length, before2);
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('navigations are spaced by at least the minimum interval', async () => {
  const offsite = await startOffsite();
  const site = await startSite({ offsite });
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9001`, chipsets: AM5 }];
    await session({ site, lists, pageCap: 4, pacer: new Pacer() });
    const times = docs(site, '/Motherboard/').map((r) => r.t);
    assert.equal(times.length, 4);
    for (let i = 1; i < times.length; i += 1) assert.ok(times[i] - times[i - 1] >= MIN_INTERVAL_MS - 5, `gap ${times[i] - times[i - 1]} ms`);
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('the page cap ends the session', async () => {
  const offsite = await startOffsite();
  const site = await startSite({ offsite });
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9001`, chipsets: AM5 }];
    const { summary } = await session({ site, lists, pageCap: 2 });
    assert.equal(summary.navigations, 2);
    assert.equal(summary.stopReason, 'page cap of 2 reached');
    assert.equal(docs(site, '/Motherboard/').length, 2);
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('a challenge page pauses the session and is saved once the person has passed it', async () => {
  const offsite = await startOffsite();
  const slug = 'B650-FLAKY-rev-10';
  const site = await startSite({
    offsite,
    overrides: {
      '/Motherboard/All-Series?fid=9101': () => ({ body: listPage([slug]) }),
      [`/Motherboard/${slug}/sp`]: (n) => (n === 1 ? { status: 403, body: CHALLENGE }
        : { body: fs.readFileSync(path.join(HERE, 'fixtures', 'site', 'Motherboard', 'B650-AORUS-ELITE-AX-rev-10', 'sp.html'), 'utf8') }),
    },
  });
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9101`, chipsets: AM5 }];
    const { summary, prompts, dir } = await session({
      site, lists, pageCap: 3,
      // The person passes the challenge: the page reloads with its content.
      onPause: async ({ message, page }) => { if (/challenge/.test(message)) await page.reload(); return 'go'; },
    });
    assert.equal(prompts.length, 1);
    assert.match(prompts[0], /challenge or an error \(HTTP 403\)/);
    assert.ok(isCached(dir, 'spec', slug));
    assert.equal(summary.navigations, 3, 'the reload was the person\'s, not a new navigation of the session');
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('a content page whose text resembles a challenge pauses, then is saved on the person\'s go-ahead', async () => {
  const offsite = await startOffsite();
  const slug = 'B650-FOOTER-rev-10';
  const spec = fs.readFileSync(path.join(HERE, 'fixtures', 'site', 'Motherboard', 'B650-AORUS-ELITE-AX-rev-10', 'sp.html'), 'utf8')
    .replace('</body>', '<footer>This site is protected by reCAPTCHA.</footer></body>');
  const site = await startSite({
    offsite,
    overrides: { '/Motherboard/All-Series?fid=9102': () => ({ body: listPage([slug]) }), [`/Motherboard/${slug}/sp`]: () => ({ body: spec }) },
  });
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9102`, chipsets: AM5 }];
    const { prompts, dir } = await session({ site, lists, pageCap: 3 });
    assert.match(prompts[0], /challenge or an error \(text "CAPTCHA"\)/);
    assert.ok(isCached(dir, 'spec', slug));
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('three consecutive blocked pages stop the session', async () => {
  const offsite = await startOffsite();
  const slugs = ['B650-BLOCKED-1', 'B650-BLOCKED-2', 'B650-BLOCKED-3', 'B650-BLOCKED-4'];
  const overrides = { '/Motherboard/All-Series?fid=9103': () => ({ body: listPage(slugs) }) };
  for (const s of slugs) overrides[`/Motherboard/${s}/sp`] = () => ({ status: 403, body: CHALLENGE });
  const site = await startSite({ offsite, overrides });
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9103`, chipsets: AM5 }];
    const { summary, prompts, dir } = await session({ site, lists });
    assert.equal(summary.stopReason, '3 consecutive pages blocked or without data');
    assert.equal(prompts.length, 3, 'one pause per blocked page');
    assert.equal(docs(site, '/Motherboard/B650-BLOCKED').length, 3, 'nothing is requested after the third blocked page');
    assert.equal(isCached(dir, 'spec', 'B650-BLOCKED-1'), false, 'blocked pages are not cached');
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('a redirect off the origin is aborted and counts as blocked', async () => {
  const offsite = await startOffsite();
  const slug = 'B650-REDIRECTED';
  const site = await startSite({
    offsite,
    overrides: {
      '/Motherboard/All-Series?fid=9104': () => ({ body: listPage([slug]) }),
      [`/Motherboard/${slug}/sp`]: () => ({ status: 302, location: `${offsite.origin}/landing` }),
    },
  });
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9104`, chipsets: AM5 }];
    const { summary, prompts, events } = await session({ site, lists, pageCap: 3 });
    assert.deepEqual(offsite.requests, []);
    assert.equal(summary.refused, 1);
    assert.ok(events.some((e) => e.startsWith('refused\tnavigation to http://localhost:')));
    assert.match(prompts[0], /challenge or an error/);
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('q at a pause stops the session without saving the page', async () => {
  const offsite = await startOffsite();
  const slug = 'B650-QUIT';
  const site = await startSite({
    offsite,
    overrides: {
      '/Motherboard/All-Series?fid=9105': () => ({ body: listPage([slug]) }),
      [`/Motherboard/${slug}/sp`]: () => ({ status: 403, body: CHALLENGE }),
    },
  });
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9105`, chipsets: AM5 }];
    const { summary, prompts, dir } = await session({ site, lists, onPause: async () => 'quit' });
    assert.equal(summary.stopReason, 'stopped by the user');
    assert.equal(prompts.length, 1);
    assert.equal(isCached(dir, 'spec', slug), false);
  } finally {
    await site.close();
    await offsite.close();
  }
});

/** Three list pages: page 1 names page 2 with rel=next, page 2 names page 3 by its number, page 3 names none. */
function pagedSite(fid, offsite, { repeat = false } = {}) {
  const base = `/Motherboard/All-Series?fid=${fid}`;
  return startSite({
    offsite,
    overrides: {
      [base]: () => ({ body: listPage(['B650-PAGE-ONE'], `<nav class="pagination"><a rel="next" href="${base}&page=2">Next</a></nav>`) }),
      [`${base}&page=2`]: () => ({ body: listPage(repeat ? ['B650-PAGE-ONE'] : ['B650-PAGE-TWO'], `<nav class="pagination"><a href="${base}">1</a><a href="${base}&page=3">3</a></nav>`) }),
      [`${base}&page=3`]: () => ({ body: listPage(['B650-PAGE-THREE', 'X870E-PAGE-THREE']) }),
    },
  });
}

test('a paginated list is read page by page, by its links and then by page=n+1, until a 404', async () => {
  const offsite = await startOffsite();
  const site = await pagedSite(9301, offsite);
  try {
    const url = `${site.origin}/Motherboard/All-Series?fid=9301`;
    const lists = [{ socket: 'AM5', url, chipsets: AM5 }];
    const { summary, prompts, events, dir } = await session({ site, lists, pageCap: 4 });
    assert.deepEqual(site.requests.filter((r) => r.dest === 'document').map((r) => r.path), Array(4).fill('/Motherboard/All-Series'));
    assert.equal(summary.stopReason, 'page cap of 4 reached', 'the boards come after the list');
    assert.equal(prompts.length, 0);
    assert.deepEqual(knownBoards(dir, lists, site.origin).map((b) => b.slug), ['B650-PAGE-ONE', 'B650-PAGE-THREE', 'B650-PAGE-TWO', 'X870E-PAGE-THREE']);
    assert.ok(events.includes('list\tAM5 A620/B650/B650E/X670/X670E/B840/B850/X870/X870E: 3 page(s), 4 in-scope board(s); end: page 4: HTTP 404 after the last page'), events.join(' | '));
    assert.equal(readCached(dir, 'list', listPageKey(url, 3)).meta.url, `${url}&page=3`);
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('a list page that repeats the previous page ends the list', async () => {
  const offsite = await startOffsite();
  const site = await pagedSite(9302, offsite, { repeat: true });
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9302`, chipsets: AM5 }];
    const { events } = await session({ site, lists, pageCap: 2 });
    assert.ok(events.some((e) => e.endsWith('1 page(s), 1 in-scope board(s); end: page 2 repeats page 1')), events.join(' | '));
    assert.equal(docs(site, '/Motherboard/All-Series').length, 2);
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('a list stopped by the page cap resumes at its next page without fetching the cached ones', async () => {
  const offsite = await startOffsite();
  const site = await pagedSite(9303, offsite);
  try {
    const lists = [{ socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9303`, chipsets: AM5 }];
    const first = await session({ site, lists, pageCap: 2 });
    assert.equal(first.summary.stopReason, 'page cap of 2 reached');
    const second = await session({ site, lists, pageCap: 2, dataDir: first.dir });
    assert.equal(second.summary.navigations, 2, 'page 3, then page 4 (404)');
    const paths = site.requests.filter((r) => r.dest === 'document').map((r) => r.path);
    assert.equal(paths.length, 4, 'pages 1 and 2 were not fetched again');
    assert.ok(second.events.some((e) => e.includes('3 page(s), 4 in-scope board(s)')), second.events.join(' | '));
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('the session refuses to run without an interactive console or in CI', () => {
  assert.match(unattendedReason({ stdinTty: false, stdoutTty: true, env: {} }), /interactive console/);
  assert.match(unattendedReason({ stdinTty: true, stdoutTty: false, env: {} }), /interactive console/);
  assert.match(unattendedReason({ stdinTty: true, stdoutTty: true, env: { CI: 'true' } }), /CI or build environment is set \(CI\)/);
  assert.equal(unattendedReason({ stdinTty: true, stdoutTty: true, env: { CI: '' } }), null);
});

test('the command line refuses a piped run before opening a browser', () => {
  const r = spawnSync(process.execPath, [path.join(HERE, '..', 'crawl.mjs'), '--max-pages', '1'], {
    input: '\n', encoding: 'utf8', env: { ...process.env, CI: '' },
  });
  assert.equal(r.status, 3);
  assert.match(r.stderr, /Refusing to start: standard input and output must be an interactive console/);
  assert.doesNotMatch(r.stdout, /Press Enter/);
});

test('the command line rejects a page cap above the maximum', () => {
  const r = spawnSync(process.execPath, [path.join(HERE, '..', 'crawl.mjs'), '--max-pages', '5000'], { encoding: 'utf8' });
  assert.equal(r.status, 2);
});

test('the expected TSV starts with the board header', () => {
  const tsv = fs.readFileSync(path.join(HERE, 'fixtures', 'expected-local.tsv'), 'utf8');
  assert.equal(tsv.split('\n')[0], TSV_HEADER);
});

test('a board listed on several list pages is visited once', async () => {
  const offsite = await startOffsite();
  const site = await startSite({ offsite });
  try {
    const lists = [
      { socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9001`, chipsets: ['B650', 'X870E'] },
      { socket: 'AM5', url: `${site.origin}/Motherboard/All-Series?fid=9002`, chipsets: ['X870', 'X870E'] },
    ];
    const { summary } = await session({ site, lists });
    assert.equal(summary.navigations, 10, 'two list pages, the 404 after each, and two pages for each of three boards');
    assert.equal(docs(site, '/Motherboard/X870E-AORUS-MASTER/sp').length, 1);
  } finally {
    await site.close();
    await offsite.close();
  }
});

test('--collect-lists records the list pages the person opens, with a confirmed or typed scope', async () => {
  const offsite = await startOffsite();
  const page2 = fs.readFileSync(path.join(HERE, 'fixtures', 'site', 'lists', 'fid-9002.html'), 'utf8');
  const site = await startSite({ offsite, overrides: { '/Motherboard/All-Series?fid=9002&page=2': () => ({ body: page2 }) } });
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'perfy-test-gbcollect-'));
  const targetsFile = path.join(dir, 'targets.json');
  fs.writeFileSync(targetsFile, JSON.stringify({ note: 'test', lists: [] }));
  const context = await browser.newContext({ acceptDownloads: false });
  const page = await context.newPage();
  const events = [];
  const log = (event, detail) => events.push(`${event}\t${detail}`);
  await installGuard(context, page, site.origin, (url) => log('refused', `navigation to ${url}`));
  // Each step stands for the person: optionally navigate the window, then type a line.
  const steps = [
    { go: '/Motherboard/All-Series?fid=9001', say: '' }, // AM5 page: B650 and X870E inferred
    { say: '' }, //                                         accepted as proposed
    { go: '/Motherboard/X870E-AORUS-MASTER/sp', say: '' }, // not a list page: refused
    { go: '/Motherboard/All-Series?fid=9001', say: '' }, // already recorded: skipped
    { go: '/Motherboard/All-Series?fid=9003', say: '' }, // AM4 page: A520 and B550 inferred
    { say: 'AM4 B450' }, //                                 out of scope: asked again
    { say: 'am4 b550, a520' }, //                           typed scope accepted
    { go: '/Motherboard/All-Series?fid=9002&page=2', say: '' }, // page 2 of a list: recorded as page 1
    { say: '' }, //                                         X870E inferred, accepted
    { goOff: true, say: '' }, //                            another site: the navigation is refused
    { say: 'd' },
  ];
  const prompts = [];
  try {
    const lists = await collectLists({
      page, origin: site.origin, targetsFile, log,
      ask: async (message) => {
        prompts.push(message);
        const step = steps.shift();
        if (step.go) await page.goto(`${site.origin}${step.go}`);
        if (step.goOff) await page.goto(`${offsite.origin}/elsewhere`).catch(() => {});
        return step.say;
      },
    });
    const expected = [
      { url: `${site.origin}/Motherboard/All-Series?fid=9001`, socket: 'AM5', chipsets: ['B650', 'X870E'] },
      { url: `${site.origin}/Motherboard/All-Series?fid=9003`, socket: 'AM4', chipsets: ['A520', 'B550'] },
      { url: `${site.origin}/Motherboard/All-Series?fid=9002`, socket: 'AM5', chipsets: ['X870E'] },
    ];
    assert.deepEqual(lists, expected);
    assert.deepEqual(JSON.parse(fs.readFileSync(targetsFile, 'utf8')), { note: 'test', lists: expected });
    assert.equal(steps.length, 0);
    assert.match(prompts[1], /lists AM5 boards of the in-scope chipsets B650 X870E/);
    assert.match(prompts[5], /lists AM4 boards of the in-scope chipsets A520 B550 X570/);
    assert.match(prompts[6], /not in the AM4 scope: B450/);
    assert.ok(events.some((e) => e.startsWith('refused\tnot a list page: ') && e.includes('/Motherboard/X870E-AORUS-MASTER/sp')));
    assert.ok(events.some((e) => e.startsWith('skip\t') && e.includes('fid=9001 is already recorded')));
    assert.ok(events.some((e) => e.startsWith('refused\tnavigation to http://localhost:')));
    assert.deepEqual(offsite.requests, []);
    assert.equal(docs(site, '/Motherboard/').length, 5, 'only the pages the person opened were requested');
  } finally {
    await context.close();
    await site.close();
    await offsite.close();
  }
});
