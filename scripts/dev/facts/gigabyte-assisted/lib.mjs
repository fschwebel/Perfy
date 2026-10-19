// Policy, HTML parsing and extraction for the assisted Gigabyte session (DEC-113). Developer tool: never
// ships, never runs in Perfy. Everything here is pure (no browser, no network) so that the crawler and the
// offline parser share one code path and the tests can exercise it without a browser.

import fs from 'node:fs';
import path from 'node:path';

/** The only origin the session navigates to (hard allow-list; no option changes it). */
export const ORIGIN = 'https://www.gigabyte.com';
/** At least this long between two page navigations, plus a random 0..JITTER_MS. */
export const MIN_INTERVAL_MS = 1000;
export const JITTER_MS = 500;
/** The session stops after this many consecutive pages without data (blocked, error or empty). */
export const MAX_CONSECUTIVE_BLOCKED = 3;
export const DEFAULT_PAGE_CAP = 150;
export const MAX_PAGE_CAP = 400;
/** Limits on the JSON a page loaded itself that is kept next to its HTML. */
export const MAX_JSON_BYTES = 2 * 1024 * 1024;
export const MAX_JSON_PER_PAGE = 20;

export const SOCKETS = ['AM4', 'AM5', 'LGA1200', 'LGA1700', 'LGA1851'];
export const TSV_HEADER = [
  'vendor', 'model', 'smbios_product', 'chipset', 'socket', 'memory_type', 'dimm_slots', 'max_memory_gib',
  'bios_version', 'bios_date', 'source_url',
].join('\t');

// ---------------------------------------------------------------------------------------------------------
// URL policy

/**
 * The URL (fragment removed) when `text`, resolved against `base`, is on exactly `origin` (scheme, host and
 * port) and carries no credentials; otherwise null.
 */
export function allowedUrl(text, origin, base) {
  let url;
  try {
    url = base === undefined ? new URL(text) : new URL(text, base);
  } catch {
    return null;
  }
  if (url.origin !== origin || url.username !== '' || url.password !== '') return null;
  url.hash = '';
  return url;
}

const SLUG = /^[A-Za-z0-9][A-Za-z0-9-]{1,80}$/;

/** The product slug of a board URL path `/Motherboard/<slug>[/sp|/support|/overview|...]`, or null. */
export function boardSlug(url) {
  const m = /^\/Motherboard\/([^/?#]+)(?:\/(?:sp|support|overview|gallery|kf|news|award))?\/?$/i.exec(url.pathname);
  return m && SLUG.test(m[1]) ? m[1] : null;
}

/** The chipset of a slug among `chipsets` (`B650M-...` is a B650 board, `B650E-...` a B650E one), or null. */
export function chipsetOfSlug(slug, chipsets) {
  const up = slug.toUpperCase();
  for (const c of [...chipsets].sort((a, b) => b.length - a.length)) {
    if (new RegExp(`^${c}[MIN]?-`).test(up)) return c;
  }
  return null;
}

export const specUrl = (origin, slug) => `${origin}/Motherboard/${slug}/sp`;
export const supportUrl = (origin, slug) => `${origin}/Motherboard/${slug}/support`;
/** The support page opened on its BIOS section. */
export const biosUrl = (origin, slug) => `${supportUrl(origin, slug)}#support-dl-bios`;

// ---------------------------------------------------------------------------------------------------------
// Scope and targets

/**
 * The in-scope chipsets per socket (DEC-113: board models released from 2020 on): AM4 A520, B550, X570 and
 * X570S (X570 boards were still released in 2020-2021; B450, X470 and older are out), and every chipset of AM5,
 * LGA1200, LGA1700 and LGA1851.
 */
export const SCOPE = {
  AM4: ['A520', 'B550', 'X570', 'X570S'],
  AM5: ['A620', 'B650', 'B650E', 'X670', 'X670E', 'B840', 'B850', 'X870', 'X870E'],
  LGA1200: ['H410', 'B460', 'H470', 'Q470', 'Z490', 'W480', 'H510', 'B560', 'H570', 'Z590', 'W580'],
  LGA1700: ['H610', 'B660', 'H670', 'Q670', 'Z690', 'W680', 'B760', 'H770', 'Z790'],
  LGA1851: ['H810', 'B860', 'Z890', 'Q870', 'W880'],
};

/** The most pages read from one list (its pagination). */
export const MAX_LIST_PAGES = 30;

/**
 * The canonical form of a chipset-group list page, `<origin>/Motherboard/All-Series?fid=<n>[,<n>...]` (its page
 * 1), or null for any other URL (another path, another origin, a query other than `fid` and `page`). A `page`
 * parameter is dropped; `%2C` is read as a comma.
 */
export function listUrl(text, origin) {
  const url = allowedUrl(text, origin);
  if (!url || url.pathname !== '/Motherboard/All-Series') return null;
  const keys = [...url.searchParams.keys()];
  const count = (k) => keys.filter((x) => x === k).length;
  if (keys.some((k) => k !== 'fid' && k !== 'page') || count('fid') !== 1 || count('page') > 1) return null;
  const fid = url.searchParams.get('fid');
  const page = url.searchParams.get('page');
  if (!/^[0-9]{1,6}(?:,[0-9]{1,6}){0,19}$/.test(fid) || (page !== null && !/^[0-9]{1,3}$/.test(page))) return null;
  return `${origin}/Motherboard/All-Series?fid=${fid}`;
}

/** The cache key of a list: `all-series-fid-3065-3066`. */
export function listKey(url) {
  const m = /[?&]fid=([0-9,]+)/.exec(url);
  return `all-series-fid-${m ? m[1].split(',').join('-') : 'none'}`;
}

/** The address of page `n` of a list (page 1 is the list address itself). */
export const listPageUrl = (list, n) => (n === 1 ? list : `${list}&page=${n}`);

/** The cache key of page `n` of a list. */
export const listPageKey = (list, n) => `${listKey(list)}-p${n}`;

/**
 * The next page of a list as the page's own links name it: a `rel=next` link, a link labelled Next, a single
 * arrow character (text, aria-label or title), or the link numbered `n + 1`. Only a link to another page of the
 * same list counts. Null when there is none (the caller then tries `page=n+1`).
 */
export function nextPageUrl(root, pageUrl, origin, list, n) {
  const here = allowedUrl(pageUrl, origin)?.href;
  const same = (href) => {
    const u = allowedUrl(href, origin, pageUrl);
    return u && listUrl(u.href, origin) === list && u.href !== here ? u.href : null;
  };
  const links = findAll(root, (e) => (e.tag === 'a' || e.tag === 'link') && typeof e.attrs.href === 'string');
  const labels = (e) => `${e.attrs['aria-label'] ?? ''} ${e.attrs.title ?? ''}`;
  const tests = [
    (e) => /(^|\s)next(\s|$)/i.test(e.attrs.rel ?? ''),
    (e) => /^(?:next(?: page)?|›|»|>|→)$/i.test(textOf(e).trim()) || /\bnext\b/i.test(labels(e)),
    (e) => textOf(e).trim() === String(n + 1),
  ];
  for (const t of tests) {
    for (const e of links) {
      if (!t(e) || /disabled/i.test(e.attrs.class ?? '') || e.attrs['aria-disabled'] === 'true') continue;
      const u = same(e.attrs.href);
      if (u) return u;
    }
  }
  return null;
}

/** The sorted board slugs (in scope or not) linked from a list page: what "the same page again" compares. */
export function boardSet(root, pageUrl, origin) {
  const slugs = new Set();
  for (const a of findAll(root, (e) => e.tag === 'a' && typeof e.attrs.href === 'string')) {
    const u = allowedUrl(a.attrs.href, origin, pageUrl);
    const slug = u && boardSlug(u);
    if (slug && /^[A-Za-z]{1,5}[0-9]{2,4}[A-Za-z]*-/.test(slug)) slugs.add(slug.toLowerCase());
  }
  return [...slugs].sort();
}

/** Validates a parsed targets.json; returns the list entries (possibly none) or throws with every problem. */
export function validateTargets(json, origin) {
  const problems = [];
  if (!Array.isArray(json?.lists)) problems.push('targets: "lists" must be an array');
  const lists = Array.isArray(json?.lists) ? json.lists : [];
  const urls = new Set();
  for (const [i, t] of lists.entries()) {
    const where = `targets.lists[${i}]`;
    const url = typeof t?.url === 'string' ? listUrl(t.url, origin) : null;
    if (!url || url !== t.url) problems.push(`${where}: url is not ${origin}/Motherboard/All-Series?fid=<n>,<n>...`);
    else if (urls.has(url)) problems.push(`${where}: duplicate url`);
    else urls.add(url);
    const scope = SCOPE[t?.socket];
    if (!scope) problems.push(`${where}: socket not in ${SOCKETS.join(', ')}`);
    else if (!Array.isArray(t?.chipsets) || t.chipsets.length === 0 || !t.chipsets.every((c) => scope.includes(c))) {
      problems.push(`${where}: chipsets must be among the in-scope ${t.socket} chipsets ${scope.join(', ')}`);
    }
  }
  if (problems.length) throw new Error(problems.join('\n'));
  return lists;
}

/** Writes targets.json (atomically) with its note and the lists. */
export function writeTargets(file, note, lists) {
  writeAtomic(file, `${JSON.stringify({ note, lists }, null, 2)}\n`);
}

/**
 * The socket and in-scope chipsets of a list page, inferred from its board links: `{ socket, chipsets }` when
 * the in-scope boards belong to one socket, otherwise `{ socket: null, chipsets: [] }`.
 */
export function inferScope(root, pageUrl, origin) {
  const found = [];
  for (const [socket, chipsets] of Object.entries(SCOPE)) {
    const { boards } = extractBoardLinks(root, pageUrl, origin, chipsets);
    if (boards.length) found.push({ socket, chipsets: chipsets.filter((c) => boards.some((b) => b.chipset === c)) });
  }
  return found.length === 1 ? found[0] : { socket: null, chipsets: [] };
}

/**
 * Reads a typed answer `AM5 X870E X870` (commas, slashes or spaces; `LGA 1700` allowed) into
 * `{ socket, chipsets }`, or `{ error }` naming what is wrong (an unknown socket, an out-of-scope chipset).
 */
export function parseScopeAnswer(text) {
  const tokens = text.toUpperCase().replace(/\bLGA\s+([0-9]{4})\b/g, 'LGA$1').split(/[\s,;:/]+/).filter(Boolean);
  const [socket, ...rest] = tokens;
  if (!SCOPE[socket]) return { error: `the first word must be a socket: ${SOCKETS.join(', ')}` };
  const chipsets = [...new Set(rest)];
  if (chipsets.length === 0) return { error: 'name at least one chipset after the socket' };
  const out = chipsets.filter((c) => !SCOPE[socket].includes(c));
  if (out.length) return { error: `not in the ${socket} scope: ${out.join(', ')} (in scope: ${SCOPE[socket].join(', ')})` };
  return { socket, chipsets: SCOPE[socket].filter((c) => chipsets.includes(c)) };
}

// ---------------------------------------------------------------------------------------------------------
// Pacing

/**
 * Spaces page navigations: each one starts at least MIN_INTERVAL_MS plus a random 0..JITTER_MS after the
 * previous one. Clock, sleep and random source are injectable for tests.
 */
export class Pacer {
  constructor({
    minIntervalMs = MIN_INTERVAL_MS, jitterMs = JITTER_MS, now = () => Date.now(),
    sleep = (ms) => new Promise((r) => setTimeout(r, ms)), random = Math.random,
  } = {}) {
    Object.assign(this, { minIntervalMs, jitterMs, now, sleep, random });
    this.last = null;
  }

  /** The delay before the next navigation may start. */
  delay() {
    if (this.last === null) return 0;
    const gap = this.minIntervalMs + Math.floor(this.random() * (this.jitterMs + 1));
    return Math.max(0, this.last + gap - this.now());
  }

  async beforeNavigation() {
    const d = this.delay();
    if (d > 0) await this.sleep(d);
    this.last = this.now();
  }
}

// ---------------------------------------------------------------------------------------------------------
// Blocked-page detection

const TITLE_BLOCKED = /access denied|request unsuccessful|just a moment|checking your browser|verify (?:that )?you are (?:a )?human|are you a robot|captcha|pardon our interruption|unusual traffic|forbidden|service unavailable|bad gateway|gateway time-?out|not found|\b(?:403|404|429|500|502|503|504)\b|attention required|security check|error/i;
const TEXT_BLOCKED = /access denied|you don't have permission to access|request unsuccessful|checking your browser|verify (?:that )?you are (?:a )?human|are you a robot|captcha|pardon our interruption|unusual traffic|reference\s*#\s*[0-9a-f]+\.|errors\.edgesuite\.net|too many requests|page not found|press (?:&|and) hold/i;

/**
 * Why a loaded page looks like a challenge or an error, or null when it looks like content. `text` is the
 * page's visible text; challenge and error pages are short, so the text patterns apply to short pages only.
 */
export function blockedReason({ status, title = '', text = '', url, origin }) {
  if (url !== undefined && !allowedUrl(url, origin)) return `left the allowed origin (${safeUrl(url)})`;
  if (typeof status === 'number' && status >= 400) return `HTTP ${status}`;
  if (TITLE_BLOCKED.test(title)) return `title "${title.slice(0, 80)}"`;
  const t = text.trim();
  if (t.length < 4000) {
    const m = TEXT_BLOCKED.exec(t);
    if (m) return `text "${m[0]}"`;
  }
  if (t.length < 200) return 'nearly empty page';
  return null;
}

/** A URL for logs: origin and path only (no query, no fragment). */
export function safeUrl(text) {
  try {
    const u = new URL(text);
    return `${u.origin}${u.pathname}`;
  } catch {
    return '(invalid URL)';
  }
}

// ---------------------------------------------------------------------------------------------------------
// Minimal HTML parser (for the serialized, rendered DOM that Chrome writes, and for saved pages)

const VOID = new Set(['area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link', 'meta', 'param',
  'source', 'track', 'wbr']);
const RAW = new Set(['script', 'style', 'textarea', 'title', 'template', 'noscript']);
const SKIP_TEXT = new Set(['script', 'style', 'template', 'noscript', 'svg', 'head']);
const BLOCK = new Set(['address', 'article', 'aside', 'blockquote', 'br', 'dd', 'div', 'dl', 'dt', 'fieldset',
  'figcaption', 'figure', 'footer', 'form', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'header', 'hr', 'li', 'main',
  'nav', 'ol', 'p', 'pre', 'section', 'table', 'tbody', 'td', 'tfoot', 'th', 'thead', 'tr', 'ul', 'body']);
const CLOSES_SAME = new Set(['p', 'li', 'tr', 'td', 'th', 'option', 'dt', 'dd']);
const NAMED = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: ' ', trade: '', reg: '', copy: '',
  ndash: '-', mdash: '-', hellip: '...' };

export function decodeEntities(s) {
  return s.replace(/&(#x[0-9a-f]+|#[0-9]+|[a-z]+);/gi, (all, e) => {
    if (e[0] === '#') {
      const cp = e[1] === 'x' || e[1] === 'X' ? parseInt(e.slice(2), 16) : parseInt(e.slice(1), 10);
      return cp > 0 && cp <= 0x10ffff ? String.fromCodePoint(cp) : '';
    }
    const v = NAMED[e.toLowerCase()];
    return v === undefined ? all : v;
  });
}

const ATTR = /([^\s"'>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;

function parseAttrs(s) {
  const attrs = {};
  for (const m of s.matchAll(ATTR)) {
    const name = m[1].toLowerCase();
    if (!(name in attrs)) attrs[name] = decodeEntities(m[2] ?? m[3] ?? m[4] ?? '');
  }
  return attrs;
}

/** Parses HTML into `{ tag, attrs, children }` nodes; text nodes are `{ text }`. Tolerant, never throws. */
export function parseHtml(html) {
  const root = { tag: '#root', attrs: {}, children: [] };
  let lower = null;
  const stack = [root];
  const top = () => stack[stack.length - 1];
  let i = 0;
  const n = html.length;
  const pushText = (t) => { if (t) top().children.push({ text: decodeEntities(t) }); };
  while (i < n) {
    const lt = html.indexOf('<', i);
    if (lt < 0) { pushText(html.slice(i)); break; }
    pushText(html.slice(i, lt));
    if (html.startsWith('<!--', lt)) {
      const end = html.indexOf('-->', lt + 4);
      i = end < 0 ? n : end + 3;
      continue;
    }
    if (html[lt + 1] === '!' || html[lt + 1] === '?') {
      const end = html.indexOf('>', lt);
      i = end < 0 ? n : end + 1;
      continue;
    }
    const close = /^<\/([a-zA-Z][a-zA-Z0-9:-]*)\s*>/.exec(html.slice(lt, lt + 200));
    if (close) {
      const tag = close[1].toLowerCase();
      const at = stack.map((e) => e.tag).lastIndexOf(tag);
      if (at > 0) stack.length = at;
      i = lt + close[0].length;
      continue;
    }
    const open = /^<([a-zA-Z][a-zA-Z0-9:-]*)/.exec(html.slice(lt, lt + 100));
    if (!open) { pushText('<'); i = lt + 1; continue; }
    // Find the end of the start tag, skipping quoted attribute values.
    let j = lt + open[0].length;
    let quote = null;
    for (; j < n; j++) {
      const c = html[j];
      if (quote) { if (c === quote) quote = null; } else if (c === '"' || c === "'") quote = c; else if (c === '>') break;
    }
    const tag = open[1].toLowerCase();
    let inner = html.slice(lt + open[0].length, j);
    const selfClosing = inner.endsWith('/');
    if (selfClosing) inner = inner.slice(0, -1);
    const node = { tag, attrs: parseAttrs(inner), children: [] };
    i = j + 1;
    if (CLOSES_SAME.has(tag)) {
      const cur = top().tag;
      if (cur === tag || ((tag === 'td' || tag === 'th') && (cur === 'td' || cur === 'th'))) stack.pop();
      else if (tag === 'tr' && (cur === 'td' || cur === 'th')) {
        const at = stack.map((e) => e.tag).lastIndexOf('tr');
        if (at > 0) stack.length = at;
      }
    }
    top().children.push(node);
    if (VOID.has(tag) || selfClosing) continue;
    if (RAW.has(tag)) {
      lower ??= html.toLowerCase();
      const end = lower.indexOf(`</${tag}`, i);
      const stop = end < 0 ? n : end;
      node.children.push({ text: tag === 'title' || tag === 'textarea' ? decodeEntities(html.slice(i, stop)) : html.slice(i, stop) });
      const gt = end < 0 ? n : html.indexOf('>', end);
      i = gt < 0 ? n : gt + 1;
      continue;
    }
    stack.push(node);
  }
  return root;
}

/** Every element below `node` (depth first, document order) for which `pred` holds. */
export function findAll(node, pred, out = []) {
  for (const c of node.children ?? []) {
    if (c.tag) {
      if (pred(c)) out.push(c);
      findAll(c, pred, out);
    }
  }
  return out;
}

/** The visible text of a node, with line breaks around block elements and spaces collapsed per line. */
export function textOf(node) {
  const parts = [];
  const walk = (x) => {
    if (x.text !== undefined) { parts.push(x.text); return; }
    if (SKIP_TEXT.has(x.tag) || x.attrs?.hidden !== undefined) return;
    const block = BLOCK.has(x.tag);
    if (block) parts.push('\n');
    if (x.tag === 'td' || x.tag === 'th') parts.push(' ');
    for (const c of x.children) walk(c);
    if (block) parts.push('\n');
  };
  walk(node);
  return parts.join('').replace(/[  -​\t ]+/g, ' ').split('\n').map((l) => l.trim())
    .filter((l) => l !== '').join('\n');
}

const tagText = (root, tag) => findAll(root, (e) => e.tag === tag).map(textOf);

/** The document title. */
export function titleOf(root) {
  const t = findAll(root, (e) => e.tag === 'title')[0];
  return t ? (t.children[0]?.text ?? '').replace(/\s+/g, ' ').trim() : '';
}

/** The text of `<body>` (or of the whole document when there is none). */
export function bodyText(root) {
  const body = findAll(root, (e) => e.tag === 'body')[0];
  return textOf(body ?? root);
}

// ---------------------------------------------------------------------------------------------------------
// List pages

/**
 * The in-scope boards linked from a list page: `{ slug, chipset }` in document order, without duplicates,
 * plus the links refused because they leave the origin and the board links outside the chipset scope.
 */
export function extractBoardLinks(root, pageUrl, origin, chipsets) {
  const boards = [];
  const seen = new Set();
  const refused = [];
  const outOfScope = new Set();
  for (const a of findAll(root, (e) => e.tag === 'a' && typeof e.attrs.href === 'string')) {
    const href = a.attrs.href.trim();
    if (href === '' || href.startsWith('#') || /^(?:javascript|mailto|tel):/i.test(href)) continue;
    const url = allowedUrl(href, origin, pageUrl);
    if (!url) {
      let abs = null;
      try { abs = new URL(href, pageUrl); } catch { /* not a URL */ }
      if (abs && /^https?:$/.test(abs.protocol)) refused.push(safeUrl(abs.href));
      continue;
    }
    const slug = boardSlug(url);
    if (!slug) continue;
    const chipset = chipsetOfSlug(slug, chipsets);
    if (!chipset) {
      if (/^[A-Za-z]{1,4}[0-9]{2,4}[A-Za-z]*-/.test(slug)) outOfScope.add(slug);
      continue;
    }
    if (seen.has(slug.toLowerCase())) continue;
    seen.add(slug.toLowerCase());
    boards.push({ slug, chipset });
  }
  return { boards, refused, outOfScope: [...outOfScope] };
}

// ---------------------------------------------------------------------------------------------------------
// Model names

/** `B650-AORUS-ELITE-AX-rev-10` -> `B650 AORUS ELITE AX (rev. 1.0)`; `rev-1x` -> `(rev. 1.x)`. */
export function modelFromSlug(slug) {
  const m = /^(.*?)-rev-([0-9])([0-9x])$/i.exec(slug);
  const base = (m ? m[1] : slug).split('-').filter(Boolean).join(' ');
  return m ? `${base} (rev. ${m[2]}.${m[3].toLowerCase()})` : base;
}

const norm = (s) => s.toUpperCase().replace(/[^A-Z0-9]/g, '');

/** The model name: a heading or title part of the page that spells the slug, else the slug-derived name. */
export function modelName(root, slug) {
  const want = modelFromSlug(slug);
  const candidates = [...tagText(root, 'h1'), ...tagText(root, 'h2'), ...titleOf(root).split('|')]
    .map((s) => s.replace(/[™®]/g, '').replace(/\s+/g, ' ').trim());
  return candidates.find((c) => c !== '' && norm(c) === norm(want) && /^[\x20-\x7e]+$/.test(c)) ?? want;
}

/** The SMBIOS baseboard product of a Gigabyte model: the name without its revision. */
export const smbiosProduct = (model) => model.replace(/\s*\(rev\.[^)]*\)\s*$/i, '').trim();

// ---------------------------------------------------------------------------------------------------------
// Dates and BIOS releases

const MONTHS = ['jan', 'feb', 'mar', 'apr', 'may', 'jun', 'jul', 'aug', 'sep', 'oct', 'nov', 'dec'];

function iso(y, m, d) {
  const date = new Date(Date.UTC(y, m - 1, d));
  if (y < 2000 || date.getUTCFullYear() !== y || date.getUTCMonth() !== m - 1 || date.getUTCDate() !== d) return null;
  return `${String(y).padStart(4, '0')}-${String(m).padStart(2, '0')}-${String(d).padStart(2, '0')}`;
}

const DATE_RES = [
  [/\b(20[0-9]{2})[/.-]([0-9]{1,2})[/.-]([0-9]{1,2})\b/, (m) => iso(+m[1], +m[2], +m[3])],
  [/\b(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+([0-9]{1,2}),?\s+(20[0-9]{2})\b/i,
    (m) => iso(+m[3], MONTHS.indexOf(m[1].toLowerCase()) + 1, +m[2])],
  [/\b([0-9]{1,2})\s+(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?,?\s+(20[0-9]{2})\b/i,
    (m) => iso(+m[3], MONTHS.indexOf(m[2].toLowerCase()) + 1, +m[1])],
];

/** The first unambiguous date in `text` as ISO `yyyy-mm-dd`, with its index, or null. */
export function findDate(text) {
  let best = null;
  for (const [re, conv] of DATE_RES) {
    const m = re.exec(text);
    if (m && (best === null || m.index < best.index)) {
      const value = conv(m);
      if (value) best = { value, index: m.index };
    }
  }
  return best;
}

/** Gigabyte BIOS versions: F1, F10, F31d, FA, FB2 and the like. */
const VERSION = /\bF(?:[0-9]{1,3}[a-z]{0,2}|[A-Z][0-9]{0,2}[a-z]?)\b/;
const BETA = /\bbeta\b/i;

function biosRowOf(text) {
  const date = findDate(text);
  const version = VERSION.exec(text);
  if (!date || !version) return null;
  return { version: version[0], date: date.value, beta: BETA.test(text) };
}

/**
 * BIOS releases on a support page: the smallest elements whose text holds a BIOS version and a date (a
 * table row of the BIOS tab). Rows are de-duplicated by version and date (pages often render a list twice).
 */
export function extractBiosRows(root) {
  const rows = [];
  const visit = (node) => {
    let found = false;
    for (const c of node.children ?? []) if (c.tag && !SKIP_TEXT.has(c.tag) && visit(c)) found = true;
    if (found || node.tag === '#root' || node.tag === 'body' || node.tag === 'html') return found;
    const text = textOf(node);
    if (text.length > 3000) return false;
    const row = biosRowOf(text.replace(/\n/g, ' '));
    if (row) { rows.push(row); return true; }
    return false;
  };
  visit(root);
  return dedupeRows(rows);
}

function dedupeRows(rows) {
  const out = [];
  const seen = new Map();
  for (const r of rows) {
    const key = `${r.version}\t${r.date}`;
    if (seen.has(key)) { if (r.beta) seen.get(key).beta = true; continue; }
    const copy = { ...r };
    seen.set(key, copy);
    out.push(copy);
  }
  return out;
}

/**
 * BIOS releases in the JSON a page loaded itself: objects with a version-like field matching a Gigabyte
 * BIOS version and a date-like field holding a date. A truthy beta-like field or "beta" in any string field
 * marks a beta.
 */
export function extractBiosRowsFromJson(values) {
  const rows = [];
  const walk = (v, depth) => {
    if (depth > 12 || v === null || typeof v !== 'object') return;
    if (Array.isArray(v)) { for (const x of v) walk(x, depth + 1); return; }
    let version = null;
    let date = null;
    let beta = false;
    for (const [k, x] of Object.entries(v)) {
      if (typeof x === 'string') {
        if (!version && /ver/i.test(k)) {
          const m = new RegExp(`^\\s*(${VERSION.source.slice(2, -2)})\\s*$`).exec(x);
          if (m) version = m[1];
        }
        if (!date && /date|release|time/i.test(k)) date = findDate(x)?.value ?? null;
        if (BETA.test(x)) beta = true;
      } else if (typeof x === 'boolean' && /beta/i.test(k) && x) beta = true;
    }
    if (version && date) rows.push({ version, date, beta });
    for (const x of Object.values(v)) walk(x, depth + 1);
  };
  for (const v of values) walk(v, 0);
  return dedupeRows(rows);
}

/** The newest non-beta release (latest date; the first listed among equal dates), or null. */
export function newestStable(rows) {
  let best = null;
  for (const r of rows) if (!r.beta && (best === null || r.date > best.date)) best = r;
  return best;
}

// ---------------------------------------------------------------------------------------------------------
// Specification pages

/** Memory facts of a specification page: `{ memoryType, dimmSlots, maxMemoryGib }`, each null when absent. */
export function extractSpec(root) {
  const text = bodyText(root).replace(/\n/g, ' ');
  const dimm = /\b([1-8])\s*x\s*(DDR[45])\s*(?:SO-?)?DIMM/i.exec(text);
  let maxMemoryGib = null;
  if (dimm) {
    const after = text.slice(dimm.index, dimm.index + 400);
    const max = /up to\s*([0-9]+(?:\.[0-9]+)?)\s*(GB|TB)\b/i.exec(after);
    if (max) {
      const v = Number(max[1]) * (max[2].toUpperCase() === 'TB' ? 1024 : 1);
      if (Number.isInteger(v) && v > 0 && v <= 65536) maxMemoryGib = v;
    }
  }
  return {
    memoryType: dimm ? dimm[2].toUpperCase() : null,
    dimmSlots: dimm ? Number(dimm[1]) : null,
    maxMemoryGib,
  };
}

// ---------------------------------------------------------------------------------------------------------
// Cache layout: <dataDir>/raw/{list,spec,bios}/<key>.html with a <key>.meta.json sidecar

export function cachePaths(dataDir, kind, key) {
  const dir = path.join(dataDir, 'raw', kind);
  return { dir, html: path.join(dir, `${key}.html`), meta: path.join(dir, `${key}.meta.json`) };
}

export function isCached(dataDir, kind, key) {
  const p = cachePaths(dataDir, kind, key);
  return fs.existsSync(p.html) && fs.existsSync(p.meta);
}

function writeAtomic(file, data) {
  const tmp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, data);
  fs.renameSync(tmp, file);
}

/** Saves a page: the meta sidecar is written last, so a page counts as cached only once both exist. */
export function saveCached(dataDir, kind, key, html, meta) {
  const p = cachePaths(dataDir, kind, key);
  fs.mkdirSync(p.dir, { recursive: true });
  writeAtomic(p.html, html);
  writeAtomic(p.meta, `${JSON.stringify(meta, null, 1)}\n`);
}

/** A list whose pages were read to the end has a marker `raw/list/<list key>.done.json`. */
export const listDonePath = (dataDir, list) => path.join(dataDir, 'raw', 'list', `${listKey(list)}.done.json`);

export function markListDone(dataDir, list, info) {
  fs.mkdirSync(path.dirname(listDonePath(dataDir, list)), { recursive: true });
  writeAtomic(listDonePath(dataDir, list), `${JSON.stringify(info)}\n`);
}

export function readCached(dataDir, kind, key) {
  const p = cachePaths(dataDir, kind, key);
  return { html: fs.readFileSync(p.html, 'utf8'), meta: JSON.parse(fs.readFileSync(p.meta, 'utf8')) };
}

// ---------------------------------------------------------------------------------------------------------
// Offline parse: cache -> TSV

/** The boards of every cached list page, de-duplicated by slug (first list wins), in a stable order. */
export function knownBoards(dataDir, targets, origin) {
  const boards = [];
  const seen = new Set();
  for (const t of targets) {
    for (let n = 1; n <= MAX_LIST_PAGES; n += 1) {
      const key = listPageKey(t.url, n);
      if (!isCached(dataDir, 'list', key)) continue;
      const { html, meta } = readCached(dataDir, 'list', key);
      const { boards: found } = extractBoardLinks(parseHtml(html), meta.url, origin, t.chipsets);
      for (const b of found) {
        if (seen.has(b.slug.toLowerCase())) continue;
        seen.add(b.slug.toLowerCase());
        boards.push({ ...b, socket: t.socket });
      }
    }
  }
  const order = (b) => `${SOCKETS.indexOf(b.socket)}\t${b.chipset}\t${b.slug.toUpperCase()}`;
  return boards.sort((a, b) => (order(a) < order(b) ? -1 : order(a) > order(b) ? 1 : 0));
}

const field = (v) => (v === null || v === undefined || v === '' ? '-'
  : String(v).replace(/[\t\r\n]+/g, ' ').replace(/[^\x20-\x7e]/g, '').trim() || '-');

/**
 * Builds the TSV from the cache. Returns `{ tsv, rows, pending, problems }`: boards with both pages cached
 * become rows (missing facts as `-`, each named in `problems`); boards still missing a page are `pending`.
 */
export function buildTsv(dataDir, targets, origin) {
  const lines = [TSV_HEADER];
  const problems = [];
  let rows = 0;
  let pending = 0;
  for (const b of knownBoards(dataDir, targets, origin)) {
    if (!isCached(dataDir, 'spec', b.slug) || !isCached(dataDir, 'bios', b.slug)) { pending += 1; continue; }
    const spec = readCached(dataDir, 'spec', b.slug);
    const bios = readCached(dataDir, 'bios', b.slug);
    const specRoot = parseHtml(spec.html);
    const biosRoot = parseHtml(bios.html);
    const facts = extractSpec(specRoot);
    let releases = extractBiosRows(biosRoot);
    if (releases.length === 0) releases = extractBiosRowsFromJson(bios.meta.json ?? []);
    const newest = newestStable(releases);
    const model = modelName(specRoot, b.slug);
    if (!facts.memoryType) problems.push(`${b.slug}: no memory specification found`);
    if (facts.memoryType && facts.maxMemoryGib === null) problems.push(`${b.slug}: no maximum memory found`);
    if (!newest) problems.push(`${b.slug}: no non-beta BIOS release found (${releases.length} release(s) listed)`);
    const source = allowedUrl(bios.meta.url ?? '', origin)?.href ?? supportUrl(origin, b.slug);
    lines.push(['Gigabyte', model, smbiosProduct(model), b.chipset, b.socket, facts.memoryType, facts.dimmSlots,
      facts.maxMemoryGib, newest?.version, newest?.date, source].map(field).join('\t'));
    rows += 1;
  }
  return { tsv: `${lines.join('\n')}\n`, rows, pending, problems };
}

/** Writes `<dataDir>/gigabyte.tsv` and `<dataDir>/parse-report.txt`; returns the build result. */
export function writeTsv(dataDir, targets, origin) {
  const result = buildTsv(dataDir, targets, origin);
  fs.mkdirSync(dataDir, { recursive: true });
  writeAtomic(path.join(dataDir, 'gigabyte.tsv'), result.tsv);
  const report = [`rows\t${result.rows}`, `pending boards\t${result.pending}`, ...result.problems.map((p) => `problem\t${p}`)];
  writeAtomic(path.join(dataDir, 'parse-report.txt'), `${report.join('\n')}\n`);
  return result;
}
