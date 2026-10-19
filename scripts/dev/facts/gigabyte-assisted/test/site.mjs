// Local test site for the assisted Gigabyte session: serves test/fixtures/site on 127.0.0.1 with a random port,
// records every request, and lets a test override paths (challenges, redirects, generated list pages).
// `{{OFFSITE}}` in a fixture becomes the origin of a second server that stands for any other site.

import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const SITE_DIR = path.join(path.dirname(fileURLToPath(import.meta.url)), 'fixtures', 'site');
export const CHALLENGE = fs.readFileSync(path.join(SITE_DIR, 'challenge.html'), 'utf8');

const TYPES = { '.html': 'text/html; charset=utf-8', '.json': 'application/json' };

function listen(handler) {
  const requests = [];
  const server = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    requests.push({ path: url.pathname, dest: req.headers['sec-fetch-dest'] ?? '', t: Date.now() });
    handler(url, req, res);
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      resolve({ port, requests, close: () => new Promise((r) => { server.closeAllConnections(); server.close(r); }) });
    });
  });
}

/** A server that only records requests ("any other site"). Its origin uses the name localhost. */
export async function startOffsite() {
  const s = await listen((_url, _req, res) => { res.writeHead(200, { 'content-type': 'text/html' }); res.end('<html><body>elsewhere</body></html>'); });
  return { ...s, origin: `http://localhost:${s.port}` };
}

/**
 * The fixture site. `overrides[path]` is a function `(count) => ({ status, body, type, location }) | null`
 * (keyed by path and query; count = how many times it was requested, from 1); null falls back to the fixture
 * files. A chipset-group list page `/Motherboard/All-Series?fid=a,b` is the fixture `lists/fid-a-b.html`.
 */
export async function startSite({ offsite, overrides = {} }) {
  const counts = new Map();
  const s = await listen((url, _req, res) => {
    const p = decodeURIComponent(url.pathname) + decodeURIComponent(url.search);
    counts.set(p, (counts.get(p) ?? 0) + 1);
    const o = overrides[p]?.(counts.get(p));
    if (o) {
      const headers = { 'content-type': o.type ?? TYPES['.html'] };
      if (o.location) headers.location = o.location;
      res.writeHead(o.status ?? 200, headers);
      res.end(o.body ?? '');
      return;
    }
    if (p.includes('..')) { res.writeHead(400); res.end(); return; }
    const fid = /^\/Motherboard\/All-Series\?fid=([0-9,]+)$/.exec(p);
    const base = fid ? path.join(SITE_DIR, 'lists', `fid-${fid[1].split(',').join('-')}`)
      : path.join(SITE_DIR, ...decodeURIComponent(url.pathname).split('/').filter(Boolean));
    const file = [`${base}.html`, base].find((f) => fs.existsSync(f) && fs.statSync(f).isFile());
    if (!file) { res.writeHead(404, { 'content-type': TYPES['.html'] }); res.end('<html><head><title>404 Not Found</title></head><body>Not found</body></html>'); return; }
    const body = fs.readFileSync(file, 'utf8').replaceAll('{{OFFSITE}}', offsite.origin);
    res.writeHead(200, { 'content-type': TYPES[path.extname(file)] ?? TYPES['.html'] });
    res.end(body);
  });
  return { ...s, origin: `http://127.0.0.1:${s.port}` };
}

/** A list page linking the given board slugs, with optional extra HTML (pagination links). */
export function listPage(slugs, extra = '') {
  const links = slugs.map((s) => `<div class="product-card"><a href="/Motherboard/${s}">${s}</a></div>`).join('\n');
  return `<!DOCTYPE html><html><head><title>Boards | Motherboard (fixture)</title></head><body>${links}${extra}
<footer>${'Generated list page of the local test site, long enough to read as content. '.repeat(5)}</footer></body></html>`;
}
