# Fact fetchers (DEC-113)

OEM system BIOS facts (Dell, HP, Lenovo) and retail board facts (ASUS, MSI, Colorful, Maxsun, Supermicro, EVGA,
NZXT; Gigabyte through an assisted session); see the parts below.

## When the facts end

A BIOS release confirms that an installed BIOS is the newest one for 120 days after the vendor's as-of date; after
that day Perfy still names an older BIOS, but no longer says "current". Slot counts and maximum memory count for
2 years. Nothing in Perfy can refresh them, since it has no network access, so the dates are watched here:

- `cargo xtask facts --dates` lists every fact built into Perfy with an end date, first to end first: these facts per
  vendor, the microcode fixes, the minimum versions of the vendors' update tools, the processor line-up and the
  accepted versions of AMD's and NVIDIA's driver libraries. Each line gives the last day it counts, what Perfy does
  after it and how to refresh it.
- `cargo xtask msi` names those that end within 60 days of the build and refuses a package with one that has ended.
  60 days is three times the longest time between two packages since November 2026 (20 days, `docs/dev/releases.tsv`),
  so the builds of at least two packages name a fact before it ends. `--accept-ended "<part of its name>"` lets one
  through, for a vendor whose site can no longer be read.
- A fact that is only as of its source's own date, when that date was already more than 120 days old on the day of the
  reading, never confirms "current": it is a lower bound only and has no end. Both commands name it with the two days,
  and no package is refused for it. Today: Dell's catalog and the AMD microcode fix. Look for a newer source at each refresh.
- The list (`crates/perfy-analyze/src/advice/fact_dates.rs`) holds no date of its own: it reads the facts and the
  constants, and its tests fail when a dated fact, an `# as_of` line or a library window is missing from it.

## What `cargo xtask facts` does with the inputs

- A vendor whose input is absent, holds its header alone or has no usable row keeps its committed rows and its as-of
  date. A fetcher that finds nothing stops with an error and writes no table.
- The as-of date is the day the source was read (`as_of.txt` beside the table, or the day of the download for HP and
  Lenovo). Dell is the exception: its catalog states its own date, which `fetch-dell.ps1` writes, because Dell can leave
  a catalog unchanged for months, and a row is no newer than its catalog. `cargo xtask facts` then keeps the day of the
  download beside it, in a `# read_on` line.
- An empty memory type, slot count or maximum keeps the committed value of the same board: the same product and
  chipset and, for MSI, the same BIOS line. Nothing is kept when the input states one of the three with another value
  (a revised board). The vendor's as-of date then covers these values too, so read the specifications again (for MSI
  the user guides, `-Phase manuals`) at least every 2 years.
- It prints what an input loses against the committed file: rows that are gone, rows without a BIOS release that had
  one, and releases older than the committed ones. Explain each of them before the commit.

## The refresh of 2027-01-01

| Vendor | As of | Rows, before and after | BIOS releases | Lost, older or odd |
|---|---|---|---|---|
| Dell | 2026-06-12 | 610, 610 | none newer | Every row is unchanged: the catalog on Dell's server still states 2026-06-12 as its date (`Manifest/@dateTime`; newest BIOS 2026-05-08). The committed as-of date, 2026-10-06, was the day of the download, so Perfy would have said "current" for 116 days longer than the catalog allows. |
| HP | 2027-01-01 | 322, 330 | 249 newer, 71 unchanged | Nothing lost. 8F81 and 8F92, which listed a date in the future in October, have a release again. |
| Lenovo | 2027-01-01 | 1,323, 1,329 | 376 newer, 928 as old as before | Nothing lost. 18 ThinkStation types list an older release than in November, because Lenovo's catalog no longer lists the newer one: P5 (30G9, 30GA, 30GB, 30GF), P8 (30HF, 30HH, 30HJ, 30HM), P2 and P3 Tower Gen 2 (30JQ, 30JR, 30HS, 30HT, 30HX, 30J0) and P3 Ultra SFF Gen 2 (30J3 to 30J6). The table follows the catalog. |
| ASUS | 2027-01-01 | 661, 661 | 452 newer, 209 unchanged | Nothing lost. 7 boards got a slot count and a maximum. The page of ROG STRIX B650E-E GAMING WIFI, an AM5 board, names the Intel chipset Z690: the script now keeps the chipset of the name when the page names one of another socket. |
| Colorful | 2027-01-01 | 280, 289 | 48 newer, 1 new, 231 unchanged | Nothing lost. 9 AM5 boards added. The maximum of 21 AM5 boards rose from 192 to 256 GiB. |
| Maxsun | 2027-01-01 | 231, 240 | 35 newer, 8 new, 178 unchanged | No board lost, 9 added. www.maxsun.com answered HTTP 429 (too many requests) to the first page of its store catalogue, twice, so the store was left out (`-SkipStore`): every BIOS release comes from www.maxsun.com.cn, and what only the store states stays as committed. 10 boards lose their BIOS release. The download pages of 6 AM4 boards are gone: MS-Challenger A520M, A520M-K and A520M-K WIFI, MS-iCraft B550M, MS-Terminator B550M 2.5G and B550M V2. 4 boards have revisions with different releases: MS-B760M GAMING WIFI ACE D4, MS-B760M GAMING WIFI GANK, MS-Challenger B650M WIFI ICE and MS-Terminator B760M D4 WIFI6E. 5 boards lose their slot count or maximum, because a revision of the same name states none. |
| Supermicro | 2027-01-01 | 38, 38 | 13 newer, 25 unchanged | Nothing lost. The sitemap and the product selector no longer list six boards whose pages still exist (C9B860-MW, C9Q870-M, C9Z790-CG, C9Z790-CGW, C9Z890-MW, CARAM5-M): the script now asks for them by name. |
| EVGA | 2026-10-06, kept | 12, 12 | not read | www.evga.com answers the address of `data.json` with its home page and HTTP 200, and that page says that EVGA is closed until 2027-01-03. The script now refuses a page in place of the data. Start it again with `-Refresh` from 2027-01-04 on. |
| NZXT | 2026-10-06, kept | 11, 11 | not read | The help center's API answers every request with HTTP 404. The script wrote an empty table without an error; it now stops. |
| MSI | 2027-01-01 | 348, 352 | 105 newer, 243 unchanged | Nothing lost, 4 boards added. Only the BIOS releases were read (`-Phase bios`, about 3 hours); the memory type, slots and maximum of 215 boards stay as committed. MSI removed the first BIOS versions of 6 MS codes (7D36, 7D69, 7D70, 7D77, 7E32, 7F04; 9 boards), so only the wider search found them. |

A package with an ended fact needs an explicit acceptance: from 2027-02-04 on, one for each vendor marked "kept" above
that has not been read again (EVGA and NZXT), for example `cargo xtask msi --accept-ended NZXT`. Dell's facts need
none: its catalog was 203 days old when it was read, so they are a lower bound only until Dell publishes a newer one.

## Facts entered by hand

A few facts have no fetcher: they are written in `crates/perfy-analyze/src/advice/`. To refresh one, start from the
vendor's **newest** advisory for the product and go back from there, then write its number, its value and its date; a
search that stops at the first advisory found leaves an old minimum in place (HP Support Assistant kept 9.11, of 2022,
until 2027-01-01). The as-of date is the day on which the vendor's newest advisory was read and nothing later was found.
When that cannot be said (the source is not the vendor's, or a later fix is known without its version), the as-of date
is the source's own date and `Fact::read_on` holds the day of the reading; a later fix without its version is named in
the fact (`MicrocodeFix::later`).

| Fact | Where | Value | Source, and the day it was read |
|---|---|---|---|
| Dell Command \| Update, first fixed version | `oemtool.rs` | 5.7.1 | DSA-2026-309 of 2026-08-18, read 2026-10-06. On 2027-01-01 the advisory page answered HTTP 403 and only search-engine excerpts name it as the newest, so the day is unchanged. |
| HP Support Assistant, first fixed version | `oemtool.rs` | 9.55.10.0 | CVE-2026-19915 (<https://cveawg.mitre.org/api/cve/CVE-2026-19915>), published 2026-09-22, updated 2026-09-29, which names HP's bulletin HPSBGN04141; read 2027-01-01. HPSBGN04131 (CVE-2026-15431, 2026-09-03) came before it, with 9.53.2.0. |
| Intel 13th and 14th generation desktop, first fixed microcode | `cpus.rs` | 0x12F | "Intel Core 13th and 14th Gen Vmin Shift Instability Update - New Microcode Update (0x12F)", community.intel.com, 2025-05-01; read 2027-01-01, nothing later. |
| AMD Ryzen 9000 desktop (family 1Ah, model 44h, stepping 0), first fixed microcode | `facts.rs` | 0x0B404035 | Linux kernel patch "x86/CPU/AMD: Add additional fixed RDSEED microcode revisions", 2025-11-13 (<https://lkml.iu.edu/hypermail/linux/kernel/2511.1/05352.html>), for AMD-SB-7055; read 2027-01-01. It also contains the fix of AMD-SB-7033. AMD-SB-7073 (August 2026, ComboAM5PI 1.2.0.3l and 1.3.0.1d) came later: amd.com did not answer, and the excerpts give no revision. |
| Processor line-up around the 9950X3D | `facts.rs` | - | AMD's product pages, 2026-12-31. |

## OEM system BIOS fact fetchers

Developer tools that read the official Dell, HP and Lenovo update catalogs and write one TSV per vendor
(`vendor`, `key`, `model`, `bios_version`, `bios_date`, `source_url`), the input of `cargo xtask facts`, which
builds `crates/perfy-analyze/data/oem.tsv` (DEC-113). They never run in Perfy itself, which has no network access.

Status: 2027-01-01, HP (330) and Lenovo (1,329) rows built, and Dell's (610) from a catalog of 2026-06-12. Lenovo's
scope goes back to 2017 since 2026-11-12 (item 224). The Dell and Lenovo catalogs are fetched with
the robots.txt override approved in DEC-113 (see below). Gigabyte boards: assisted browser session written
and tested on local fixtures, not yet run against the site (see "Gigabyte (assisted session)"); checked against the
code 2026-12-31 (0.3.485).

### Use

PowerShell 7, non-elevated, from the repository root. Output, cache and logs go to `-OutDir`, by default
`target\facts\oem\<vendor>\` (gitignored): `raw\` (the downloaded catalogs, reused on the next run),
`<vendor>.tsv` and `progress.txt`.

| Script | Source | Refresh | Rebuild from the cache |
|---|---|---|---|
| `fetch-hp.ps1` | `hpia.hpcloud.hp.com/ref/platformList.cab` (Authenticode, signer `CN=HP Inc.`), `ftp.hp.com/pub/pcbios/<ID>/<ID>.xml`, signed HPIA reference CABs as fallback | `-Refresh` (about 11 minutes) | no switch |
| `fetch-lenovo.ps1` | `download.lenovo.com/cdrt/td/catalogv2.xml` (enveloped XML signature, `CN=Lenovo, O=Lenovo`, chain built against the Windows store) | `-Refresh -OverrideRobotsTxt` | no switch |
| `fetch-dell.ps1` | `downloads.dell.com/catalog/CatalogPC.cab` (Authenticode, signer containing `Dell`) | `-RobotsOverride` | `-Offline` |

Each script waits at least one second between requests, sends a generic User-Agent and no cookies, stops on
HTTP 403 or 429 (HP after one 120 s back-off), verifies the catalog signature before reading it, expands CABs with
System32 `expand.exe` and parses XML with DTDs prohibited and no resolver.

### robots.txt

`downloads.dell.com` and `download.lenovo.com` publish `Disallow: /` for every user agent, which covers both
catalogs. `fetch-dell.ps1` and `fetch-lenovo.ps1 -Refresh` therefore stop unless the override switch is given; the
override is the owner's decision, not an agent's. It was approved on 2026-10-06 (DEC-113) for exactly these
two files, the signed catalogs the vendors' own update tools download: one request each, at most once per release
refresh, with a generic User-Agent, the signature checked and the hash recorded; nothing else on those hosts is
fetched. The first Lenovo download happened on 2026-10-06 before robots.txt had been read; it was confirmed
afterwards. A second Lenovo download was approved on 2026-11-12 (item 224, one run of
`fetch-lenovo.ps1 -Refresh -OverrideRobotsTxt`: robots.txt, then the catalog; signature valid, signer
`CN=Lenovo, O=Lenovo`, SHA-256 `38AB0F58DE5950D85B29B5F50CA1DBC451B3AB819D6D1CCD26586ACE185C2FB2`). On
2026-11-12 an agent also read three other files on `download.lenovo.com` without prior approval (`20M8_Win10.xml`,
`r0ruj33w_2_.xml`, `r0ruj33w.html`); this was reported to the user. The refresh of 2027-01-01 (item 724)
downloaded each catalog once, after robots.txt: Dell SHA-256
`FCE9A017027A2AA845D59701D82F4B60B30C42D8D0862244E8C788A2F6DCF587`, Lenovo SHA-256
`E9FBB97AF435A27DB6B4626944E0DB3F81048269C0C84436AF4E8A0AC85F42B0`, both signatures valid. `hpia.hpcloud.hp.com` and
`ftp.hp.com` publish no robots.txt.

### Scope and keys

Dell and HP systems released from 2020 on; Lenovo models released from 2017 on (decided 2026-11-12, item
224, so that 2017-2019 ThinkPads such as the L380 Yoga get a BIOS fact). The catalogs carry no launch date, so each
script uses a documented heuristic, described in its header: Dell keeps a system ID whose earliest listed BIOS is
from 2020 on; HP keeps a platform whose oldest listed Windows build is 17763 or later (or whose ID is 0x8700 or
above) and whose earliest listed BIOS is from 2019-10-01 on (a few late-2019 models pass). Lenovo keeps a model
whose earliest SCCM driver pack is from 2017 on and that lists a pack for Windows 11 or for Windows 10 2004 or
later, or no Windows 10 pack for `*` or 1803 or earlier (the earlier 2020 rule, kept as a superset). Lenovo's
pack dates and oldest listed Windows 10 release do not separate 2016 from 2017 platforms (the catalog drops
superseded packs); how long packs were published does: the 2016 ThinkPads stop at Windows 10 1903 or 1909, the
2017 and later ones reach 2004 or later. Residuals: the 2016 ThinkPad T460p and ThinkPad 13 (20GJ, 20GK) pass;
some 2017-2019 ThinkCentre and ThinkStation desktops whose packs stop at 1909 or earlier (M710 and M910 families,
M715, P320, P330 first generation) and models with only a generic `*` pack are left out.

| Vendor | Key | Inventory key |
|---|---|---|
| Dell | system ID, 4 hexadecimal digits | `system.sku` (SMBIOS type 1 SKU) |
| HP | platform ID, 4 hexadecimal digits | `board.product` (SMBIOS type 2 product) |
| Lenovo | machine type, 4 characters | first 4 characters of `system.product` (SMBIOS type 1 product name) |

Lenovo machine types that the catalog lists under two models with different BIOS images get `-` as BIOS
version, date and URL: no single release applies to them.

### Tests

`scripts\dev\tests\OemFetchers.Tests.ps1` runs `fetch-dell.ps1` on a local catalog fixture (`-CatalogXml`), with
no network access, in Windows PowerShell 5.1 and PowerShell 7 as part of `cargo xtask check`: the rows, the as-of date
taken from the catalog, and the refusal of a catalog without a date.

## Gigabyte (assisted session)

`www.gigabyte.com` answers HTTP 403 to scripted clients, so the Gigabyte board facts (DEC-113: board models released
from 2020 on, for AM4 with A520, B550, X570 and X570S, AM5, LGA1200, LGA1700, LGA1851) are read in an assisted browser
session that the user watches.

Authorization, recorded 2026-10-06 (DEC-113): the project owner has stated that this access is authorized, and
the assisted browser session runs within the limits below. The limits are part of that decision; a change to any
of them is the owner's decision, not an agent's.

### Limits (enforced by `gigabyte-assisted/crawl.mjs`)

- Plain, headed automation with `playwright-core` 1.63.0 of the installed Google Chrome (`channel:
  'chrome'`, `headless: false`, no option to change either), with a persistent profile in the gitignored
  `target\facts\gigabyte\profile\`. No stealth plugin; no fingerprint, User-Agent, navigator or WebGL change; no
  hiding of the automation flags; no proxy; no CAPTCHA-solving service. The user passes any challenge in the window.
- Interactive only: it refuses to start when standard input or output is not a console (pipe, redirect), when a
  CI or build variable is set (`CI`, `GITHUB_ACTIONS`, `TF_BUILD`, `BUILD_ID` and others) or when the process is
  elevated. It prints what it will do and waits for Enter before opening Chrome.
- It pauses (waits for Enter; `q` then Enter stops) only on a page that looks like a challenge or an error (HTTP
  status 400 or above, a denial or challenge title or text, a nearly empty page, a page outside the origin) or
  that shows no data. After Enter it reads the window again. It stops after 3 consecutive pages that stay blocked
  or show no data.
- List pagination is walked by the tool, page by page, under the same pacing, origin guard, cache, page cap and
  block detection: the next page is the one the page's own links name (`rel=next`, a Next label or arrow, the next
  page number), else `<list url>&page=<n+1>`. A list ends at a later page that answers HTTP 404 or 410 or has no
  board link (no pause), at a page that repeats the previous page's boards, or after 30 pages. The log prints, per
  list, the pages read, the in-scope boards and why it ended.
- `https://www.gigabyte.com` only (scheme, host and port compared exactly; no option changes it): off-origin links
  on list pages are never followed, and any document request of the session's tab that leaves the origin, redirects
  included, is failed by the browser before it is sent (CDP `Fetch`, documents only). New tabs or windows are
  closed. Subresources of the pages (images, scripts, challenge frames) load as in any browser.
- At most one page navigation per second plus a random 0-500 ms; at most 150 pages per run by default
  (`--max-pages`, at most 400).
- `--collect-lists` mode: the tool navigates nowhere. The user opens each chipset-group list page in the window;
  on Enter the tool reads the window and records its address only when it is
  `https://www.gigabyte.com/Motherboard/All-Series?fid=<n>[,<n>...]` and does not look blocked (anything else is
  refused; a `page` parameter is dropped, so page 1 is recorded), with the socket and chipsets the user confirms or
  types (only in-scope chipsets of that socket are accepted). The same origin guard applies to the user's
  navigations in that tab.
- Resumable cache: each page is saved as rendered HTML in `target\facts\gigabyte\raw\{list,spec,bios}\` with a
  `.meta.json` sidecar (final URL, UTC time, and on BIOS pages only the JSON responses of the page itself that hold
  BIOS releases); a cached page is never fetched again. List pages are `all-series-fid-<n>-<n>-p<page>`; a list
  read to its end gets a `.done.json` marker and is not read again, and a list stopped earlier (page cap, block,
  `q`) continues at its first uncached page. Pages that stay blocked are not saved. Log:
  `target\facts\gigabyte\crawl.log` (UTC, event, origin and path only).

### Navigation

Gigabyte groups its board lists by chipset ("By AMD Series": AMD X870E / X870, AMD B850 / B840, AMD X670 / B650,
...; "By Intel Series"), each at `/Motherboard/All-Series?fid=<n>,<n>` (the fid values are the site's chipset
filters; the guessed per-socket URLs such as `/Motherboard/AM4` were 404). `gigabyte-assisted/targets.json` lists
these pages as `{url, socket, chipsets}`, several per socket; it is seeded with AMD X870E / X870
(`All-Series?fid=3065,3066`) and filled by `--collect-lists`. Scope: board models released from 2020 on, so AM4
A520, B550, X570 and X570S (B450, X470 and older are out), every AM5, LGA1200, LGA1700 and LGA1851 chipset. In
collect mode the socket and chipsets are proposed from the page's in-scope board links (`B650M-...` is a B650 board)
and the user confirms with Enter or types them.

The crawl reads every page of every recorded list (see Limits), keeps the boards whose slug starts with one of that page's chipsets,
and visits a board listed on several pages once. For each board it reads `/Motherboard/<slug>/sp` (memory type,
slot count, maximum memory) and `/Motherboard/<slug>/support#support-dl-bios` (BIOS releases; if the table is
missing it clicks the "BIOS" tab once, then pauses).

### Run steps (the user, in a normal non-administrator console)

1. Once, and after each change of `package-lock.json`: `cd scripts\dev\facts\gigabyte-assisted`, then
   `npm ci --ignore-scripts`.
2. `node crawl.mjs --collect-lists`, then Enter: Chrome opens on an empty tab. Type
   `https://www.gigabyte.com/Motherboard/All-Series?fid=3065,3066` in its address bar (other sites are refused in
   that tab). For each chipset group under Motherboard, "By AMD Series" and "By Intel Series": open the group's
   list in the window, press Enter in the console, then press Enter again to accept the proposed socket and
   chipsets, or type them (`AM4 B550 A520`, `LGA1700 Z790 B760`), or `s` to skip an out-of-scope group (such as
   one with B450 or X470 boards only). Type `d` then Enter when every group is recorded; targets.json is saved after each one.
3. `node crawl.mjs` (or `node crawl.mjs --max-pages 400`). Read the plan it prints, press Enter.
4. Chrome opens; the tool pages through each list itself. At each pause, look at the window: pass a challenge or
   open the BIOS tab, then press Enter in the console. Type `q` then Enter to stop at any pause;
   Ctrl+C also closes Chrome.
5. Repeat step 3 until the log ends with "nothing left within the targets"; each run continues where the cache
   stops. Exit code 4 means the session stopped on 3 consecutive blocked or empty pages: wait before the next run.
6. `node crawl.mjs --parse-only` (or `node parse.mjs`) rebuilds `target\facts\gigabyte\gigabyte.tsv` and
   `parse-report.txt` from the cache without a browser. Pages the parser cannot read stay in the cache, so a parser
   fix needs no new fetch.

### Output

`gigabyte.tsv`, tab-separated, one row per board revision whose two pages are cached, sorted by socket, chipset
and model, `-` for a fact that was not found (named in `parse-report.txt`):

`vendor`, `model` (with the revision, `B650 AORUS ELITE AX (rev. 1.0)`), `smbios_product` (the model without the
revision, as in SMBIOS type 2), `chipset`, `socket`, `memory_type` (`DDR4` or `DDR5`), `dimm_slots`,
`max_memory_gib`, `bios_version`, `bios_date` (ISO; the newest release not marked beta) and `source_url` (the
support page). `cargo xtask facts` reads it with the other vendors' TSVs (`-` = absent) and needs its as-of date:
`target\facts\gigabyte\as_of.txt` (`yyyy-mm-dd`, the UTC date of the session) or `--as-of Gigabyte=<date>`.

### Tests

`npm test` in `gigabyte-assisted\` (Node test runner, about 60 s): the policy, the targets format and scope, the HTML
parser and the extractors on synthetic fixtures (`test\fixtures\site\`), the offline parser command, and the crawl
loop in the installed Chrome (headless, opened by the test itself) against a local site on `127.0.0.1` with a random
port: list page, a list paginated over 3 pages (rel=next, page number, then page=4 answering 404), a page that
repeats the previous one, a list resumed after the page cap without refetching, BIOS table with a newer beta row,
BIOS list rendered from JSON the page loaded, out-of-scope and off-origin links, an off-origin redirect, a board
listed on two list pages, list collection with simulated input (inferred, confirmed, typed and out-of-scope
answers, a page-2 address recorded as page 1, a non-list page, an off-origin navigation), a denial page that
pauses and is accepted once passed, 3 consecutive denials that stop the session, the page cap, the cache, the
pacing and the refusal of a piped run. No test reaches `www.gigabyte.com`. The
tests are not part of `cargo xtask check`.

## Retail board fact fetchers

One script per board vendor writes a TSV (`vendor`, `model`, `smbios_product`, `chipset`, `socket`, `memory_type`,
`dimm_slots`, `max_memory_gib`, `bios_version`, `bios_date`, `source_url`; the newer fetchers add `smbios_verified`)
and an `as_of.txt` (the UTC date the newest releases were observed), the input of `cargo xtask facts`, which builds
`crates/perfy-analyze/data/boards.tsv` (DEC-113). Scope: retail desktop boards for AM4 (A520, B550, X570), AM5,
LGA1200, LGA1700 and LGA1851, with the workstation, business and embedded chipsets of those sockets (W480, W480E,
Q470, Q470E, W580, Q570, W680, Q670, Q670E, R680E, Q870, W880).

`smbios_verified` is `yes` when `smbios_product` was read in the vendor's firmware or update tool and `no` for a
naming convention, the model name or an empty product (`cargo xtask facts` then stores the model name). An unverified
product is stored and matched only by an equal inventory `board.product`; its facts carry a caveat in Perfy.

Status, 2027-01-01 (boards in `boards.tsv`; AM4 / AM5 / LGA1200 / LGA1700 / LGA1851; BIOS / slots / maximum; the
as-of dates are in "The refresh of 2027-01-01"):

| Vendor | Script | Boards | Coverage | Product |
|---|---|---|---|---|
| ASUS | `fetch-asus.ps1` | 661 (70 / 176 / 122 / 228 / 65) | 99.4 % / 85.9 % / 85.3 % | verified convention |
| MSI | `fetch-msi.ps1` | 352 (32 / 119 / 66 / 84 / 51) | 99.7 % / 61.1 % / 61.1 % | verified convention |
| Colorful | `fetch-colorful.ps1` | 289 (16 / 54 / 67 / 126 / 26) | 99.3 % / 99.7 % / 99.7 % | unverified |
| Maxsun | `fetch-maxsun.ps1` | 240 (13 / 37 / 38 / 112 / 40), from 278 rows | 82.1 % / 63.8 % / 48.3 % | 7 verified, the rest unverified |
| Supermicro | `fetch-supermicro.ps1` | 38 (0 / 2 / 14 / 12 / 10), from 41 rows | 100 % / 100 % / 100 % | unverified |
| EVGA | `fetch-evga.ps1` | 12 (2 / 0 / 6 / 4 / 0) | 100 % / 75.0 % / 75.0 % | 10 verified |
| NZXT | `fetch-nzxt.ps1` | 11 (1 / 3 / 2 / 3 / 2) | 63.6 % / 100 % / 90.9 % | unverified (model name) |
| Gigabyte | assisted session (above) | 0: not run yet | - | - |

Blocked vendors, no fetcher:

- Biostar: `www.biostar.com.tw` (except its robots.txt) and `www.biostar-usa.com` answer every request with a Cloudflare
  managed challenge (HTTP 403, `Cf-Mitigated: challenge`) that needs JavaScript and cookies. Not circumvented; no
  data.
- ASRock: every host answers with an Imperva bot-protection challenge. Pending sample pages to decide on
  another route.
- Gigabyte: `www.gigabyte.com` answers HTTP 403 to automated clients; read by the assisted session above.

| Script | Source | Refresh | Rebuild from the cache |
|---|---|---|---|
| `fetch-asus.ps1` | `odinapi.asus.com` board list and tech specs (the APIs behind www.asus.com), `rog.asus.com` spec pages, `www.asus.com/support/webapi/ProductV2/GetPDBIOS` (the support page's BIOS list; `IsRelease=0` = beta, excluded) | `-Refresh` (board and BIOS lists re-fetched, spec pages kept; about 15 minutes) | `-ParseOnly` |
| `fetch-msi.ps1` | `download-2.msi.com` only (www.msi.com answers HTTP 403): the release note and ROM entry in the first 4 KiB of each BIOS archive, and the user guides (text of the first 40 pages, with Git's `pdftotext`) | `-Refresh` (about 6 hours), or `-Refresh -Phase bios` for the BIOS releases alone (about 3 hours), then `-Phase parse` | `-Phase parse` |
| `fetch-colorful.ps1` | the JSON endpoints behind `www.colorfulgroup.com/en` and `www.colorful.cn` (`GetProductPageList`, `GetAttrbuteValue`, `GetProductDownload`), EN and CN merged; the BIOS archives sit behind a Referer check and are never fetched. Also writes `colorful-bios-history.tsv` (every release with its earliest date) | `-Refresh` (lists and downloads; specifications kept) | `-ParseOnly` |
| `fetch-maxsun.ps1` | `www.maxsun.com.cn` download lists and pages (BIOS tables; GB18030) and product pages, the `www.maxsun.com` store catalogue (`products.json`) and product pages | `-Refresh` (lists and download pages; spec pages kept); `-SkipStore` leaves the store out when it refuses the requests | `-ParseOnly` (with `-SkipStore` after such a run) |
| `fetch-supermicro.ps1` | `www.supermicro.com` sitemap, product selector, ten boards asked for by name, product pages, BIOS download entries (build date in the file name) and the BIOS RSS feed (publication date of BIOS+BMC bundles) | `-Refresh` (lists and download entries; product pages kept) | `-ParseOnly` |
| `fetch-nzxt.ps1` | `support.nzxt.com` help-center API (article search, Downloads and Specs articles), `nzxt.com` product pages | `-Refresh` (search and articles; product pages kept) | `-ParseOnly` |
| `fetch-evga.ps1` | `www.evga.com` support `data.json`, the manual index and the `update.bat` of each newest BIOS package (the zip is not kept); memory from a fixed table taken from the manuals | `-Refresh` (data.json and manual index) | `-ParseOnly` |

All fetch with PowerShell 7 (`-SkipHttpErrorCheck`); the offline rebuild also runs in Windows PowerShell 5.1. They
run non-elevated, from the repository root. Output, cache and logs go to `-OutDir`, by default
`target\facts\boards\<vendor>\` (gitignored). Each waits at least 1.1 s between requests, sends a generic
User-Agent (`Mozilla/5.0 (Windows NT 10.0; Win64; x64)`; Supermicro `Mozilla/5.0 (compatible; facts-fetcher/1.0)`,
since its CDN answered 403 to the other on 2026-10-06), no cookies and no Referer, and stops on HTTP 403 or 429 (MSI:
after one 120 s back-off); a re-run resumes from the cache. robots.txt (2026-10-06): www.asus.com allows every path
used; `odinapi.asus.com`, `download-2.msi.com`, the Colorful hosts and `www.evga.com` publish none; the Maxsun and
NZXT files disallow no path used; Supermicro's disallows `/wftp/`, `/wdl/`, `/wdlt/` and `/Bios/`, never fetched.

MSI removes old BIOS files from its server, and the plain search of `fetch-msi.ps1` starts from a board's first
versions. Every MS code of a committed board that it does not find gets the wider search by itself, which starts from
later versions; `-Deep` and a run of all phases do the same for every code without a release. `-Phase parse` names the
codes of committed boards that still have none.

Vendor conventions (what the inventory's `board.manufacturer` and `board.product` show; *unverified* = not read in
SMBIOS):

| Vendor | `board.manufacturer` | `board.product` | BIOS version and date |
|---|---|---|---|
| ASUS | `ASUSTeK COMPUTER INC.` | the model name, as the BIOS list writes it (`ROG CROSSHAIR X870E APEX`) | `1681`; the date is the support page's release date (later than the build date SMBIOS reports) |
| MSI | `Micro-Star International Co., Ltd.` | `<model> (MS-xxxx)` (`MPG X870E CARBON WIFI (MS-7E49)`); one MS code can carry several boards, one per BIOS line (1.x, 2.x) | `1.A90`; the date is the ROM build date, as SMBIOS reports it; versions with one extra digit (1A91) are sub-releases (beta or hotfix), excluded |
| Colorful | `COLORFUL` *(unverified)* | the official model string with its revision (`CVN B760M FROZEN WIFI V20`; V14 AMD, V20/V21 Intel) *(unverified)* | `1012`; the earliest date either site gives the release |
| Maxsun | `MAXSUN` (read in an official BIOS image) | 7 products read in official BIOS images (`MS-Challenger B650M`, `MS-METERSTONE H610M 2.5G`, `SK-LCB B760M`, `MS-TZZ H510M`, ...); LGA1700, AM5 and LGA1851 boards outside the Milestone series: `MS-<model>` without the revision *(unverified convention)*; older boards: empty (they report pinyin codes), stored as the model name *(unverified)* | `B2.7G`; the BIOS table's date; versions with `&` or `+` (`E1.2G&A9`) are dropped by `cargo xtask facts` |
| Supermicro | `Supermicro` *(unverified)* | the board model without `MBD-` and `-O`/`-B` (`X13SAE-F`) *(unverified)* | `5.3`; the build date in the file name, or the RSS publication date of a BIOS+BMC bundle |
| EVGA | `EVGA` *(unverified: update.bat checks no manufacturer)* | the `MB_Model` string EVGA's update.bat passes to its board check before flashing (`Z690 DARK KINGPIN`); the X570 boards: empty (their packages were not read) | `2.13`; the date of data.json |
| NZXT | `NZXT` *(unverified; the boards are built by ASRock)* | empty: stored as the model name (`N7 B550`) *(unverified)* | listed as `3.90`; the firmware shows `P3.90` (ASRock Instant Flash naming, per NZXT's articles), which Perfy ignores when comparing; the article's build date |

Tests, with no network access, in both shells as part of `cargo xtask check`:
`scripts\dev\tests\BoardFetchers.Tests.ps1` rebuilds the ASUS and MSI TSVs from cache fixtures (beta and sub-release
exclusion, ROM date, two boards on one MS code, the wider search of a committed board); `ColorfulFetcher`,
`MaxsunFetcher`, `SupermicroFetcher`, `NzxtFetcher` and `EvgaFetcher.Tests.ps1` rebuild each vendor's TSV from a small
synthetic cache (beta exclusion, newest release, the product rule and `smbios_verified`, `as_of.txt`), and check that
a source without any board (NZXT) or a web page in place of EVGA's `data.json` ends in an error.

Known gaps (2027-01-01): ASUS states no slot count or maximum memory for about 100 older boards; MSI user guides
were found for about 61 % of the rows; MSI release notes carry typos copied as published (`MEG X670 ACE` for the
X670E board, `MAG Z490 TOMAHAWKI`), which Perfy's match by MS code and BIOS line tolerates for the BIOS fact.
Colorful's 3 X570 boards are outside its script's scope (not fetched yet). Maxsun: 18 boards have no download
page (no BIOS), revisions sharing one product are merged and lose a differing BIOS release (278 rows, 240 boards), and
`maxsun-notes.tsv` lists the boards without a spec page or a parsable memory spec. Supermicro: 3 boards without a
chipset (SoC, or none stated) are dropped. NZXT: 4 articles give no build date, so no BIOS fact. EVGA: the X570
boards have no memory facts or product yet.

Refresh, then rebuild the committed file:

```
pwsh -NoProfile -File scripts\dev\facts\fetch-asus.ps1 -Refresh
pwsh -NoProfile -File scripts\dev\facts\fetch-msi.ps1 -Refresh
pwsh -NoProfile -File scripts\dev\facts\fetch-colorful.ps1 -Refresh
pwsh -NoProfile -File scripts\dev\facts\fetch-maxsun.ps1 -Refresh
pwsh -NoProfile -File scripts\dev\facts\fetch-supermicro.ps1 -Refresh
pwsh -NoProfile -File scripts\dev\facts\fetch-nzxt.ps1 -Refresh
pwsh -NoProfile -File scripts\dev\facts\fetch-evga.ps1 -Refresh
cargo xtask facts
```
