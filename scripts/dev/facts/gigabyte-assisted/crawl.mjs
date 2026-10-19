#!/usr/bin/env node
// Assisted Gigabyte session (DEC-113): a plain, headed Chrome window that the user watches and that reads
// the motherboard list pages, then each in-scope board's specification page and support page (BIOS tab),
// saving the rendered HTML under target\facts\gigabyte\raw\. Developer tool: never ships, never runs in Perfy.
//
// Limits (the user's decision of 2026-10-06; see scripts/dev/facts/README.md, "Gigabyte (assisted session)"):
// installed Google Chrome through playwright-core, headed, persistent profile under target\facts\gigabyte\
// profile\; no stealth, no fingerprint, User-Agent, navigator or WebGL change, no automation-flag hiding, no
// proxy, no CAPTCHA service; interactive console only, a start confirmation, a pause on every challenge or
// error page, a stop after MAX_CONSECUTIVE_BLOCKED consecutive pages without data; www.gigabyte.com only;
// one page per MIN_INTERVAL_MS plus 0..JITTER_MS; a page cap per run; no page fetched twice; a log.
//
// Usage: node crawl.mjs --collect-lists | node crawl.mjs [--max-pages N] | node crawl.mjs --parse-only

import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  ORIGIN, MAX_CONSECUTIVE_BLOCKED, DEFAULT_PAGE_CAP, MAX_PAGE_CAP, MAX_JSON_BYTES, MAX_JSON_PER_PAGE,
  MIN_INTERVAL_MS, JITTER_MS, Pacer, allowedUrl, blockedReason, boardSlug, safeUrl, parseHtml, titleOf,
  bodyText, extractBoardLinks, extractSpec, extractBiosRows, extractBiosRowsFromJson, newestStable, specUrl,
  biosUrl, isCached, saveCached, knownBoards, validateTargets, writeTsv, listUrl, listKey, inferScope,
  parseScopeAnswer, writeTargets, boardSet, nextPageUrl, listPageUrl, listPageKey, listDonePath, markListDone,
  readCached, MAX_LIST_PAGES,
} from './lib.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = path.resolve(HERE, '..', '..', '..', '..');
export const DATA_DIR = path.join(REPO_ROOT, 'target', 'facts', 'gigabyte');
export const PROFILE_DIR = path.join(DATA_DIR, 'profile');
export const TARGETS_FILE = path.join(HERE, 'targets.json');

/** Environment variables that mark an unattended (CI or build) environment. */
export const CI_VARIABLES = ['CI', 'CONTINUOUS_INTEGRATION', 'BUILD_NUMBER', 'BUILD_ID', 'RUN_ID', 'GITHUB_ACTIONS',
  'TF_BUILD', 'GITLAB_CI', 'JENKINS_URL', 'TEAMCITY_VERSION', 'BUILDKITE', 'CIRCLECI', 'APPVEYOR', 'TRAVIS',
  'DRONE', 'CODEBUILD_BUILD_ID', 'BITBUCKET_BUILD_NUMBER', 'SYSTEM_TEAMFOUNDATIONCOLLECTIONURI'];

/** Why this process must not run a session, or null: it needs a person at an interactive console. */
export function unattendedReason({ stdinTty, stdoutTty, env }) {
  if (!stdinTty || !stdoutTty) return 'standard input and output must be an interactive console (no pipe, no redirect)';
  const ci = CI_VARIABLES.filter((v) => (env[v] ?? '') !== '');
  if (ci.length) return `a CI or build environment is set (${ci.join(', ')})`;
  return null;
}

/** True when this process runs elevated (High or System mandatory level); unknown counts as elevated. */
function elevated() {
  const whoami = path.join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'whoami.exe');
  const r = spawnSync(whoami, ['/groups', '/fo', 'csv', '/nh'], { encoding: 'utf8', windowsHide: true });
  if (r.status !== 0 || typeof r.stdout !== 'string') return true;
  return /S-1-16-(?:12288|16384)/.test(r.stdout);
}

const utc = () => new Date().toISOString().replace(/\.\d{3}Z$/, 'Z');

/** A logger that appends `<UTC>\t<event>\t<detail>` lines to `<dataDir>/crawl.log` and echoes to the console. */
export function fileLog(dataDir, echo = (line) => process.stdout.write(`${line}\n`)) {
  fs.mkdirSync(dataDir, { recursive: true });
  const file = path.join(dataDir, 'crawl.log');
  return (event, detail = '') => {
    const clean = String(detail).replace(/[\r\n\t]+/g, ' ');
    fs.appendFileSync(file, `${utc()}\t${event}\t${clean}\n`);
    echo(`[${event}] ${clean}`);
  };
}

async function settle(page) {
  await page.waitForLoadState('load', { timeout: 30000 }).catch(() => {});
  await page.waitForLoadState('networkidle', { timeout: 15000 }).catch(() => {});
}

/** The rendered DOM; retried while the page is still navigating, empty when it never settles. */
async function snapshot(page, origin) {
  let html = '';
  for (let i = 0; i < 5; i += 1) {
    try {
      html = await page.content();
      break;
    } catch {
      await page.waitForLoadState('load', { timeout: 5000 }).catch(() => {});
      await page.waitForTimeout(500);
    }
  }
  const root = parseHtml(html);
  const url = page.url();
  return { html, root, url, title: titleOf(root), text: bodyText(root), allowed: allowedUrl(url, origin) };
}

/**
 * Keeps the session's tab on `origin`: every document request of its main frame, redirect hops included, is
 * checked through the browser's own request interception (CDP Fetch, documents only, so the HTTP cache and the
 * page's subresources are untouched); one that leaves the origin fails before it is sent. Playwright's route()
 * is not used: it does not see redirect hops. Other tabs or windows are closed when they open. `onRefused(url)`
 * is called for each refusal (`null` for a closed tab).
 */
export async function installGuard(context, page, origin, onRefused) {
  const cdp = await context.newCDPSession(page);
  const mainFrameId = (await cdp.send('Page.getFrameTree')).frameTree.frame.id;
  cdp.on('Fetch.requestPaused', (e) => {
    if (e.frameId === mainFrameId && !allowedUrl(e.request.url, origin)) {
      onRefused(e.request.url);
      cdp.send('Fetch.failRequest', { requestId: e.requestId, errorReason: 'BlockedByClient' }).catch(() => {});
    } else {
      cdp.send('Fetch.continueRequest', { requestId: e.requestId }).catch(() => {});
    }
  });
  await cdp.send('Fetch.enable', { patterns: [{ urlPattern: '*', resourceType: 'Document', requestStage: 'Request' }] });
  context.on('page', (other) => {
    if (other === page) return;
    onRefused(null);
    other.close().catch(() => {});
  });
}

/**
 * Runs one session on an open browser context. `waitForEnter({ message, page })` pauses until the person
 * presses Enter and returns 'quit' to stop. Returns a summary; the cache and the log hold the details.
 */
export async function crawl({
  context, page, origin = ORIGIN, targets, dataDir, pageCap = DEFAULT_PAGE_CAP, pacer = new Pacer(), waitForEnter,
  log = () => {},
}) {
  if (!Number.isInteger(pageCap) || pageCap < 1 || pageCap > MAX_PAGE_CAP) throw new Error(`page cap must be 1..${MAX_PAGE_CAP}`);
  const summary = { navigations: 0, saved: 0, withoutData: 0, refused: 0, stopReason: null };
  let consecutive = 0;

  await installGuard(context, page, origin, (url) => {
    summary.refused += 1;
    log('refused', url ? `navigation to ${safeUrl(url)}` : 'a new tab or window was opened; it is closed');
  });

  // JSON that the page itself loads from the origin, kept only when it holds BIOS releases.
  let collected = null;
  page.on('response', (r) => {
    if (!collected) return;
    const type = r.request().resourceType();
    if ((type !== 'xhr' && type !== 'fetch') || !allowedUrl(r.url(), origin)) return;
    if (!/json/i.test(r.headers()['content-type'] ?? '')) return;
    const bucket = collected;
    bucket.pending.push(r.body().then((b) => {
      if (b.length > MAX_JSON_BYTES || bucket.values.length >= MAX_JSON_PER_PAGE) return;
      const value = JSON.parse(b.toString('utf8'));
      if (extractBiosRowsFromJson([value]).length) bucket.values.push(value);
    }).catch(() => {}));
  });

  const checks = {
    list: (snap, t) => {
      const { boards, refused, outOfScope } = extractBoardLinks(snap.root, snap.url, origin, t.chipsets);
      return { ok: boardSet(snap.root, snap.url, origin).length > 0, what: 'board links', refused,
        detail: `${boards.length} in-scope board(s), ${outOfScope.length} out of scope, ${refused.length} off-origin link(s) refused` };
    },
    spec: (snap) => {
      const s = extractSpec(snap.root);
      return { ok: s.memoryType !== null, what: 'memory specification',
        detail: `${s.memoryType ?? '-'} ${s.dimmSlots ?? '-'} slot(s), up to ${s.maxMemoryGib ?? '-'} GiB` };
    },
    bios: (snap, _t, json) => {
      let rows = extractBiosRows(snap.root);
      if (rows.length === 0) rows = extractBiosRowsFromJson(json);
      const n = newestStable(rows);
      return { ok: rows.length > 0, what: 'BIOS releases',
        detail: `${rows.length} release(s), newest non-beta ${n ? `${n.version} ${n.date}` : '-'}` };
    },
  };

  /**
   * Visits one page. Returns `{ go, snap, ended }`: `go` false when the session must stop; `snap` the saved
   * page, null when it was not saved; `ended` why a later page of a list marks the end of that list (HTTP 404
   * or 410, or a page without board links), without a pause.
   */
  const visit = async (kind, key, url, target, { laterListPage = false } = {}) => {
    if (summary.navigations >= pageCap) { summary.stopReason = `page cap of ${pageCap} reached`; return { go: false }; }
    if (!allowedUrl(url, origin)) { summary.refused += 1; log('refused', safeUrl(url)); return { go: true, snap: null }; }
    await pacer.beforeNavigation();
    summary.navigations += 1;
    collected = { pending: [], values: [] };
    log('navigate', `${kind} ${key} ${safeUrl(url)}`);
    let status = null;
    let navError = null;
    try {
      const resp = await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 60000 });
      status = resp ? resp.status() : null;
    } catch (e) {
      navError = String(e.message ?? e).split('\n')[0].slice(0, 160);
    }
    await settle(page);
    const expected = (snap) => {
      if (!snap.allowed) return `the window left ${origin}`;
      if (kind !== 'list' && (boardSlug(snap.allowed) ?? '').toLowerCase() !== key.toLowerCase()) return 'the window shows another page';
      return null;
    };
    let snap = await snapshot(page, origin);
    let reason = navError ? `navigation failed: ${navError}` : (blockedReason({ status, title: snap.title, text: snap.text, url: snap.url, origin }) ?? expected(snap));
    const json = () => collected.values;
    let data = reason ? null : checks[kind](snap, target, json());
    if (!reason && !data.ok && kind === 'bios') {
      const tab = page.getByText(/^\s*BIOS\s*$/).first();
      if (await tab.isVisible().catch(() => false)) {
        await tab.click({ timeout: 3000 }).catch(() => {});
        await settle(page);
        snap = await snapshot(page, origin);
        reason = blockedReason({ title: snap.title, text: snap.text, url: snap.url, origin }) ?? expected(snap);
        data = reason ? null : checks[kind](snap, target, json());
      }
    }
    if (laterListPage && !navError && (status === 404 || status === 410 || (!reason && !data.ok))) {
      collected = null;
      return { go: true, snap: null, ended: status === 404 || status === 410 ? `HTTP ${status} after the last page` : 'no board links' };
    }
    if (reason || !data.ok) {
      let message;
      if (reason) {
        log('blocked', `${kind} ${key}: ${reason}`);
        message = `The page looks like a challenge or an error (${reason}). Pass the challenge or fix the page in the Chrome window`;
      } else {
        log('no-data', `${kind} ${key}: no ${data.what} found`);
        message = `No ${data.what} found on this page. Show them in the Chrome window if you can (for example open the right tab)`;
      }
      const answer = await waitForEnter({ message: `${message}, then press Enter (q then Enter stops the session).`, page });
      if (answer === 'quit') { summary.stopReason = 'stopped by the user'; return { go: false }; }
      log('resumed', `${kind} ${key}`);
      await settle(page);
      snap = await snapshot(page, origin);
      // After the person's go-ahead, a page of the expected address that shows the data is accepted even if
      // its text resembles a challenge (a footer mentioning a CAPTCHA, for example).
      const where = expected(snap);
      data = where ? null : checks[kind](snap, target, json());
      reason = where ?? (data.ok ? null : blockedReason({ title: snap.title, text: snap.text, url: snap.url, origin }));
    }
    await Promise.all(collected.pending);
    if (reason) {
      consecutive += 1;
      log('blocked', `${kind} ${key}: still ${reason}; not saved (${consecutive} in a row)`);
    } else {
      if (kind === 'list' && snap.allowed.href !== allowedUrl(url, origin).href) {
        log('list-url', `${target.socket} ${target.chipsets.join('/')} taken from the window: ${snap.allowed.href}`);
      }
      saveCached(dataDir, kind, key, snap.html, {
        kind, key, url: snap.allowed.href, fetched_utc: utc(), usable: data.ok, detail: data.detail,
        json: kind === 'bios' ? json() : [],
      });
      summary.saved += 1;
      if (data.refused?.length) {
        summary.refused += data.refused.length;
        log('refused', `${data.refused.length} link(s) off ${origin}, not followed: ${data.refused.slice(0, 5).join(' ')}`);
      }
      if (data.ok) {
        consecutive = 0;
        log('saved', `${kind} ${key}: ${data.detail}`);
      } else {
        consecutive += 1;
        summary.withoutData += 1;
        log('saved', `${kind} ${key}: no ${data.what} (${consecutive} in a row without data)`);
      }
    }
    collected = null;
    const saved = reason ? null : snap;
    if (consecutive >= MAX_CONSECUTIVE_BLOCKED) {
      summary.stopReason = `${consecutive} consecutive pages blocked or without data`;
      return { go: false, snap: saved };
    }
    return { go: true, snap: saved };
  };

  /**
   * Reads every page of one list: page 1 is the list address; the next page is the one the page's own links
   * name, else `page=n+1`. The walk ends at a page without board links, an HTTP 404, a page that repeats the
   * previous page's boards, or MAX_LIST_PAGES; it then leaves a done marker, so the list is not read again.
   * Cached pages are not fetched again (a stopped walk resumes). Returns false when the session must stop.
   */
  const walkList = async (t) => {
    if (fs.existsSync(listDonePath(dataDir, t.url))) return true;
    const label = `${t.socket} ${t.chipsets.join('/')}`;
    let prev = null;
    let url = t.url;
    let pages = 0;
    const finish = (why) => {
      const boards = knownBoards(dataDir, [t], origin).length;
      markListDone(dataDir, t.url, { pages, boards, end: why, utc: utc() });
      log('list', `${label}: ${pages} page(s), ${boards} in-scope board(s); end: ${why}`);
      return true;
    };
    for (let n = 1; n <= MAX_LIST_PAGES; n += 1) {
      const key = listPageKey(t.url, n);
      let root;
      let pageUrl;
      if (isCached(dataDir, 'list', key)) {
        const c = readCached(dataDir, 'list', key);
        root = parseHtml(c.html);
        pageUrl = c.meta.url;
      } else {
        const r = await visit('list', key, url, t, { laterListPage: n > 1 });
        if (!r.go) return false;
        if (r.ended) return finish(`page ${n}: ${r.ended}`);
        if (!r.snap) {
          log('list', `${label}: page ${n} was not read; the list continues on the next run`);
          return true;
        }
        root = r.snap.root;
        pageUrl = r.snap.allowed.href;
      }
      const set = boardSet(root, pageUrl, origin);
      if (set.length === 0) return finish(`page ${n} has no board links`);
      if (prev && set.join('\n') === prev.join('\n')) return finish(`page ${n} repeats page ${n - 1}`);
      pages = n;
      prev = set;
      url = nextPageUrl(root, pageUrl, origin, t.url, n) ?? listPageUrl(t.url, n + 1);
    }
    return finish(`the ${MAX_LIST_PAGES}-page cap`);
  };

  run: {
    for (const t of targets) {
      if (!(await walkList(t))) break run;
    }
    for (const b of knownBoards(dataDir, targets, origin)) {
      if (!isCached(dataDir, 'spec', b.slug) && !(await visit('spec', b.slug, specUrl(origin, b.slug), b)).go) break run;
      if (!isCached(dataDir, 'bios', b.slug) && !(await visit('bios', b.slug, biosUrl(origin, b.slug), b)).go) break run;
    }
  }
  log('end', `${summary.navigations} navigation(s), ${summary.saved} saved, ${summary.withoutData} without data, `
    + `${summary.refused} refused${summary.stopReason ? `; stopped: ${summary.stopReason}` : '; nothing left within the targets'}`);
  return summary;
}


/**
 * `--collect-lists`: records the chipset-group list pages that the person opens in the window. The tool
 * navigates nowhere itself; it reads the window only when the person presses Enter. A page is recorded only
 * when its address is `<origin>/Motherboard/All-Series?fid=...` and it does not look blocked; the socket and
 * chipsets are inferred from its in-scope board links and confirmed by the person, or typed by the person.
 * `ask(message)` returns the typed line. targets.json is written after each recorded page.
 */
export async function collectLists({ page, origin = ORIGIN, targetsFile, ask, log = () => {} }) {
  const json = fs.existsSync(targetsFile) ? JSON.parse(fs.readFileSync(targetsFile, 'utf8')) : { lists: [] };
  let lists = validateTargets(json, origin);
  const note = typeof json.note === 'string' ? json.note : '';
  for (;;) {
    const line = (await ask('Open the next chipset-group list page in the Chrome window (Motherboard, "By AMD Series" '
      + `or "By Intel Series"), then press Enter. Type d then Enter when done (${lists.length} list page(s) recorded).`)).trim().toLowerCase();
    if (line === 'd' || line === 'q') break;
    await settle(page);
    const snap = await snapshot(page, origin);
    const url = listUrl(snap.url, origin);
    if (!url) {
      log('refused', `not a list page: ${safeUrl(snap.url)} (expected ${origin}/Motherboard/All-Series?fid=...)`);
      continue;
    }
    const reason = blockedReason({ title: snap.title, text: snap.text, url: snap.url, origin });
    if (reason) { log('blocked', `${url}: ${reason}; pass the challenge, then press Enter again`); continue; }
    if (lists.some((t) => t.url === url)) { log('skip', `${url} is already recorded`); continue; }
    const guess = inferScope(snap.root, snap.url, origin);
    let question = guess.socket
      ? `This page lists ${guess.socket} boards of the in-scope chipsets ${guess.chipsets.join(' ')}. Press Enter to record that, `
        + 'or type the socket and the in-scope chipsets the page shows (for example AM5 X870E X870), or s to skip.'
      : 'No in-scope board was recognised on this page. Type the socket and the in-scope chipsets the page shows '
        + '(for example AM4 B550 A520; B450 is out of scope), or s to skip.';
    let entry = null;
    for (;;) {
      const answer = (await ask(question)).trim();
      if (answer.toLowerCase() === 's') break;
      if (answer === '' && guess.socket) { entry = { url, socket: guess.socket, chipsets: guess.chipsets }; break; }
      const r = parseScopeAnswer(answer);
      if (!r.error) { entry = { url, socket: r.socket, chipsets: r.chipsets }; break; }
      question = `${r.error}. Type the socket and the chipsets again, or s to skip.`;
    }
    if (!entry) { log('skip', url); continue; }
    lists = [...lists, entry];
    writeTargets(targetsFile, note, lists);
    log('recorded', `${entry.socket} ${entry.chipsets.join(' ')} ${url}`);
  }
  return lists;
}

/**
 * Reads lines from the console. Ctrl+C, which the console interface captures, calls `prompt.interrupt` (by
 * default an exit with code 130).
 */
function consolePrompt() {
  const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
  const prompt = {
    interrupt: () => process.exit(130),
    ask: (message) => new Promise((resolve) => { rl.question(`\n>>> ${message}\n`, resolve); }),
    close: () => rl.close(),
  };
  rl.on('SIGINT', () => prompt.interrupt());
  return prompt;
}

const isQuit = (line) => line.trim().toLowerCase() === 'q';

function pendingCounts(dataDir, targets, origin) {
  const lists = targets.filter((t) => !fs.existsSync(listDonePath(dataDir, t.url))).length;
  const boards = knownBoards(dataDir, targets, origin);
  const pages = boards.reduce((n, b) => n + (isCached(dataDir, 'spec', b.slug) ? 0 : 1) + (isCached(dataDir, 'bios', b.slug) ? 0 : 1), 0);
  return { lists, boards: boards.length, pages };
}

function usage(code) {
  process.stdout.write('Usage: node crawl.mjs --collect-lists    record the list pages you open (interactive console only)\n'
    + '       node crawl.mjs [--max-pages N]   assisted session (interactive console only)\n'
    + '       node crawl.mjs --parse-only        rebuild gigabyte.tsv from the cache, no browser\n');
  return code;
}

async function openChrome() {
  const { chromium } = await import('playwright-core');
  fs.mkdirSync(PROFILE_DIR, { recursive: true });
  return chromium.launchPersistentContext(PROFILE_DIR, {
    channel: 'chrome', headless: false, viewport: null, acceptDownloads: false,
  });
}

export async function main(argv) {
  let pageCap = DEFAULT_PAGE_CAP;
  let mode = 'crawl';
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === '--parse-only') mode = 'parse';
    else if (a === '--collect-lists') mode = 'collect';
    else if (a === '--max-pages' && /^[0-9]{1,4}$/.test(argv[i + 1] ?? '')) pageCap = Number(argv[(i += 1)]);
    else if (a === '--help' || a === '-h') return usage(0);
    else { process.stderr.write(`unknown or incomplete argument: ${a}\n`); return usage(2); }
  }
  if (pageCap < 1 || pageCap > MAX_PAGE_CAP) { process.stderr.write(`--max-pages must be 1..${MAX_PAGE_CAP}\n`); return 2; }
  const targets = validateTargets(JSON.parse(fs.readFileSync(TARGETS_FILE, 'utf8')), ORIGIN);

  if (mode === 'parse') {
    const r = writeTsv(DATA_DIR, targets, ORIGIN);
    process.stdout.write(`${r.rows} row(s), ${r.pending} board(s) pending, ${r.problems.length} problem(s): `
      + `${path.join(DATA_DIR, 'gigabyte.tsv')} and parse-report.txt\n`);
    return 0;
  }

  const refusal = unattendedReason({ stdinTty: process.stdin.isTTY === true, stdoutTty: process.stdout.isTTY === true, env: process.env })
    ?? (elevated() ? 'the process is elevated; run it from a normal (non-administrator) console' : null);
  if (refusal) {
    process.stderr.write(`Refusing to start: ${refusal}. This session needs a person watching the Chrome window.\n`);
    return 3;
  }
  if (mode === 'crawl' && targets.length === 0) {
    process.stderr.write('No list page is recorded in targets.json: run node crawl.mjs --collect-lists first.\n');
    return 2;
  }

  let plan;
  if (mode === 'collect') {
    plan = [
      'Assisted Gigabyte session, list collection (DEC-113)',
      `  Opens your installed Google Chrome, visible, with the profile ${PROFILE_DIR}, on an empty tab.`,
      '  The tool navigates nowhere: you open each chipset-group list page (Motherboard, "By AMD Series" or',
      `  "By Intel Series"; address ${ORIGIN}/Motherboard/All-Series?fid=...), press Enter, and confirm or type`,
      `  its socket and in-scope chipsets. ${targets.length} list page(s) already in ${TARGETS_FILE}.`,
      `  The tab stays on ${ORIGIN}: other sites are refused. Type d then Enter when done.`,
      '',
    ];
  } else {
    const p = pendingCounts(DATA_DIR, targets, ORIGIN);
    plan = [
      'Assisted Gigabyte session (DEC-113)',
      `  Opens your installed Google Chrome, visible, with the profile ${PROFILE_DIR}`,
      `  Visits ${ORIGIN} only: ${p.lists} list(s) not yet read (each page of each list, up to ${MAX_LIST_PAGES} per list), then the`,
      `  specification and BIOS support pages of each in-scope board (${p.boards} known so far, ${p.pages} page(s) not yet cached).`,
      `  At most ${pageCap} page(s) this run, one per ${MIN_INTERVAL_MS} ms plus 0-${JITTER_MS} ms; cached pages are never fetched again.`,
      '  It pauses on any challenge or error page: pass challenges yourself in the window. Lists are paged by the tool.',
      `  It stops after ${MAX_CONSECUTIVE_BLOCKED} consecutive pages that stay blocked or show no data.`,
      `  Cache: ${path.join(DATA_DIR, 'raw')}  Log: ${path.join(DATA_DIR, 'crawl.log')}`,
      '',
    ];
  }
  process.stdout.write(plan.join('\n'));
  const prompt = consolePrompt();
  if (isQuit(await prompt.ask('Press Enter to open Chrome and start, or q then Enter to quit.'))) { prompt.close(); return 0; }

  const context = await openChrome();
  const close = async () => { await context.close().catch(() => {}); prompt.close(); };
  prompt.interrupt = () => { close().then(() => process.exit(130)); };
  process.once('SIGINT', prompt.interrupt);
  const log = fileLog(DATA_DIR);
  log('start', mode === 'collect' ? 'collect lists' : `page cap ${pageCap}`);
  try {
    const page = context.pages()[0] ?? await context.newPage();
    if (mode === 'collect') {
      await installGuard(context, page, ORIGIN, (url) => {
        log('refused', url ? `navigation to ${safeUrl(url)}` : 'a new tab or window was opened; it is closed');
      });
      const lists = await collectLists({ page, targetsFile: TARGETS_FILE, ask: prompt.ask, log });
      log('end', `${lists.length} list page(s) in ${TARGETS_FILE}`);
      return 0;
    }
    const summary = await crawl({
      context, page, targets, dataDir: DATA_DIR, pageCap, log,
      waitForEnter: async ({ message }) => (isQuit(await prompt.ask(message)) ? 'quit' : 'go'),
    });
    const r = writeTsv(DATA_DIR, targets, ORIGIN);
    log('tsv', `${r.rows} row(s), ${r.pending} board(s) pending, ${r.problems.length} problem(s)`);
    return summary.stopReason && /blocked|without data/.test(summary.stopReason) ? 4 : 0;
  } finally {
    await close();
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2)).then((code) => { process.exitCode = code; }, (e) => {
    process.stderr.write(`${e.stack ?? e}\n`);
    process.exitCode = 1;
  });
}
