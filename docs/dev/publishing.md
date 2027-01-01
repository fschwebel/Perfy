# Publishing to GitHub

How Perfy reaches the public GitHub remote: commits on the local branch `github-snapshot`, made by
`cargo xtask snapshot` and pushed by the user. Up to the starting point, one aggregated commit per publication; from
it on, `cargo xtask snapshot --replay` republishes each new main commit as one public commit (section 5). The
history before the starting point stays private; the public history is rewritten only when required (section 1).

Status: v2, revised 2026-11-10 (process: DEC-156; replay: decisions of 2026-11-09), checked against the code
2026-12-31 (0.3.485)

## 1. Rules

- **One branch, one commit per publication.** `github-snapshot` holds the public history; the remote's `main` is
  that branch. From the starting point on, the publication is the replay of section 5 (one public commit per main
  commit); the aggregated snapshot of sections 2 and 3 stays available.
- **Parent and tree.** Each new snapshot commit has the previous snapshot commit as its only parent and the tree of
  the main commit being published: normally the release's package commit (the commit `docs/dev/releases.tsv`
  records for the version), after the release's live audit. Nothing of the private history is linked: no merge, no
  other parent.
- **Force-pushed only when required.** A push normally only adds commits on top of the previous ones, so existing
  clones keep working. When the public history must change (for example to remove a personal detail), the branch
  is rebuilt with every other file, message, identity and date unchanged, and the owner force-pushes it with a
  lease (`--force-with-lease=main:<expected tip>`); agents never push. Each rewrite is listed in section 4 (the
  first: 2026-11-13).
- **Message.** `Perfy <version> (<UTC date>)`, a blank line and one short paragraph. The version is the newest
  released entry of the published tree's `CHANGELOG.md` unless `--version` names another one.
- **Identity.** Author and committer are copied from the previous snapshot commit, a privacy address. The address
  is never written into the repository, a document, a log or a commit message, and the command never prints it.
  Both e-mails must be GitHub noreply addresses (ending in `@users.noreply.github.com`,
  [conventions.md](conventions.md#1-commits)); the command refuses any other, which an amend of an unpushed
  snapshot (git then sets the committer to the local identity) or a move of the branch would bring.
- **Checks.** Before the commit, the published tree passes `cargo xtask leakcheck` and `cargo xtask licence`. The
  command runs both scans itself, on the published tree's files (not on the working tree or the index). Leakcheck
  looks for this machine's identifiers and for the private terms listed outside the repository in
  `%LOCALAPPDATA%\Perfy-dev\private-terms.txt` (one term per line, `#` comments; no file means no terms): personal
  activity such as game titles and executables or personal programs. A line `doc: <term>` holds a document term
  (item 415), such as the model name of a part of the development PC, which code and test data may hold and
  documents never state ([AGENTS.md](../../AGENTS.md) section 8): it applies only to documents and to commit
  messages, never to code, test data, goldens or build artefacts. Documents are the `.md` and `.txt` files outside
  the folders of test data and goldens (`tests`, `test`, `fixtures`, `golden`, `goldens`, `expected`), text files
  below a `src` folder excepted; a README always is one (`leak::is_document`). It names the category found, never
  the value.
  One exact exception (item 439): the git user name is the account name of the project's page, which the window's
  "Open the issue form" button and `perfy report --hardware` name in the address of the issue form. An occurrence of
  the git user name is accepted only when `github.com/` comes immediately before it and `/Perfy` immediately after it
  (any letter case, ASCII or UTF-16LE text); anywhere else it still fails, and so does every other identifier
  (`leak::GIT_NAME_BEFORE`, `leak::GIT_NAME_AFTER`; tests in `xtask/src/leak.rs`). The address appears in code,
  README and documents only through this exception, and one constant holds it
  (`perfy_win::helper::HARDWARE_SUPPORT_FORM`).
  Commit messages are published with the commits: `cargo xtask leakcheck --message <file>` applies the same check to
  a message before its commit; the commit-msg hook `scripts/dev/git-hooks/commit-msg` runs it on every commit.
- **Third-party notices.** `THIRD-PARTY-NOTICES.txt` at the repository root names every third-party work in the
  installer package, the files that hold it, its licence and the address of its source, and reproduces its copyright
  lines and its licence text, those of the fonts included (DEC-59; SG6-12 in
  [gate-checklists.md](../security/gate-checklists.md)). PresentMon and the PawnIO modules are listed with the name of
  the licence file the package installs next to them. The package installs the file in `C:\Program Files\Perfy`
  with every choice of features, and About opens the same text. `cargo xtask licence --notices` writes the file
  (`xtask/src/notices.rs`) from the crates' sources, the Rust toolchain's own notices, the fonts' licence files and
  the pins of the bundled files. Run it after a change of a dependency, a font, a bundled file or the Rust toolchain,
  read the difference, and commit the file with the change. The gate's licence step builds the same text, offline,
  and refuses a file that differs from it; `cargo xtask msi` refuses it too.
- **Who does what.** One publication per release, after its live audit. The user pushes; agents never push and
  never contact the remote.

## 2. Steps

1. The release's package commit is on main and its live audit is done.
2. `cargo xtask snapshot --dry-run [--commit <rev>] [--version <x.y.z>]` prints what it would commit: the tree, the
   previous snapshot and the subject. It changes nothing.
3. `cargo xtask snapshot [--commit <rev>] [--version <x.y.z>]` creates the snapshot commit and moves
   `github-snapshot` to it, then prints the push command.
4. The user reviews it (`git show --stat --format=fuller github-snapshot`: the files, the author and the
   committer) and pushes: `git push github github-snapshot:main`.
5. The publication gets its row in section 4 (date and release; no commit hash, no remote URL).

## 3. What `cargo xtask snapshot` does

`cargo xtask snapshot [--commit <rev>] [--version <x.y.z>] [--dry-run]` (`xtask/src/snapshot.rs`, standard library
only, no network access):

1. Refuses unless the working tree is clean (`git status` lists no change and no untracked file).
2. Resolves the published commit (`HEAD`, or `--commit <rev>`) and its tree.
3. Reads the previous snapshot, `refs/heads/github-snapshot`; refuses if it does not exist (the first publication
   is made by hand) or if it already has the published tree.
4. Runs the leak check and the licence scan on the files of the published tree; refuses on any problem.
5. Reads the version (`--version`, else the newest released `CHANGELOG.md` entry of the published tree) and the
   previous snapshot's author and committer names and e-mails (`git log -1 --format`); refuses unless both e-mails
   are GitHub noreply addresses.
6. With `--dry-run`, prints the plan and stops.
7. Creates the commit with `git commit-tree <tree> -p <previous> -m <subject> -m <paragraph>`; the identity goes in
   the `GIT_AUTHOR_*` and `GIT_COMMITTER_*` variables of that child process only.
8. Moves the branch with `git update-ref refs/heads/github-snapshot <new> <old>`, which refuses if the branch moved
   meanwhile (the new commit then stays unreferenced and the branch as it was).
9. Prints the push command. It never pushes.

The scans apply the rules of the `xtask` that runs, which is the checkout's, not those of the published commit. When
a rule with exact values changed after that commit (an asset hash of `HASHED_ASSETS`, a pinned licence text), the
scan refuses the older tree ("on the hashed allow-list but not in the index", "differs from the allow-list"). Run
the command from a worktree checked out at the published commit then (`git worktree add <folder> <commit>`), when
that commit has the command; the branches, `github-snapshot` included, are shared between worktrees.

## 4. Publications

| Date | Release | Notes |
|---|---|---|
| 2026-10-19 | after 0.1.448 | First publication: the tree of main on that date, as one commit with no parent, made by hand |
| 2026-11-04 | 0.1.818 | First use of `cargo xtask snapshot`; made before the release's live audit (section 2, step 1), which follows (PROGRESS #137) |
| 2026-11-13 | 0.2.3 | Last aggregated snapshot (DEC-192): the tree of the package commit, made on 2026-11-12 before the release's live audit; the replay of section 5 starts from that commit |
| 2026-11-13 | history rewrite | The public history rebuilt once: a personal detail removed from `scripts/dev/facts/README.md` in the eight published commits that held it; every other file, message, identity and date unchanged, and the newest tree identical; force-pushed with a lease. Clones made before must be cloned again or reset to the new `main` |
| 2027-01-01 | history rewrite | The records of what the development PC has installed or set (item 737, BC-4005) taken out of every public commit: the texts of the documents and comments that held them, and the messages of the commits that registered a release. Every other file, message, identity and date unchanged, and the newest tree identical; force-pushed with a lease, with the tags of the releases moved to the commits that replace theirs. Clones made before must be cloned again or reset to the new `main` |

## 5. Replaying main's commits (`--replay`)

From a starting point on, every new main commit is published on top of the existing snapshot commits, one public
commit per main commit (decided 2026-11-09: a replay tool, day-only dates, the history before the
starting point never published). Main, its commits and the git configuration stay untouched.

- **Starting point.** One last aggregated snapshot (section 2) of a main commit, then
  `cargo xtask snapshot --replay --start <that main commit>`. `--start` records the commit in the local ref
  `refs/perfy/published` (the last main commit published; not under `refs/heads/`, so never pushed) and is
  accepted once, only when the tree of the `github-snapshot` tip equals the tree of `<rev>`. Without `--start`, the
  command refuses while the ref is absent.
- **Each commit.** The command runs only in the checkout of main (`HEAD` is `refs/heads/main`; R477-F5: from a
  track's worktree it would publish the track's commits, which are not integrated, and move the shared ref). For
  each main commit after `refs/perfy/published` on the first-parent chain up to `HEAD`, oldest first: a commit made
  with `git commit-tree` whose tree is the main commit's tree, whose only parent is the current
  `github-snapshot` tip and whose message is the main commit's message, byte for byte. A merge is refused, and so is
  a commit whose parent tree is not the tree of the tip it goes on: the public diff of each commit equals main's.
- **Identity and dates.** Author and committer are copied from the `github-snapshot` tip, GitHub noreply addresses
  only (section 1), never printed. Both dates are 12:00:00 +0000 of the UTC day of the main commit's author date: the
  day is kept, the time of day is not.
- **Checks, before anything is written.** For each commit, the leak check of its message and of the files it adds
  or changes (`git diff-tree` against its parent, not the whole tree; a hex-dump golden also as the bytes it encodes,
  R477-F6) and the licence scan of those files: the rules
  of each file, an unlisted binary asset and the never-committed names (the rules over the whole tree, such as the
  hashed assets at today's SHA-256, are left to the final scan, as an earlier commit may hold an earlier version of
  an asset). Then the full leak check and licence scan of the final tree, as in section 3. The first commit with a
  finding stops the command: it names the commit's short id and the categories found (never a value, never the
  message), and nothing is written, neither for that commit nor for any other.
- **Writing.** The commits are created one after the other, then one `git update-ref --stdin` transaction moves
  `github-snapshot` and `refs/perfy/published` together; it is refused, and both refs stay as they were, when either
  moved meanwhile. The command prints how many commits it replayed and the push command (`git push github
  github-snapshot:main`); the user reviews them (`git log --stat --format=fuller <old tip>..github-snapshot`) and
  pushes.
- **Dry run.** `cargo xtask snapshot --replay --dry-run [--start <rev>]` lists each commit it would replay (short
  id, the date it would get, the subject), runs every check and writes nothing.
- **Hashes.** The public commits have their own hashes. A commit hash written in the repository (PROGRESS.md,
  reports, decisions) is a hash of main, also in the published copies of those files.

The command needs a clean working tree, like section 3, and never pushes or contacts the network.

- **Cadence (from 2026-11-14).** The replay is run with the commits on main, not as a separate step: once a series
  of main commits is made and the tree is clean, the dry run and then the replay, so `github-snapshot` always holds
  every main commit and only the push is left.

## Releasing a package

A release is two commits around the package (PROGRESS row 92), then its publication on GitHub and a third commit. What
is installed on a PC, and what a check of that installation shows, is reported outside the repository
(AGENTS.md section 8):

1. "Facts": `cargo xtask facts --dates` lists every fact built into Perfy that stops counting on a day (the newest
   BIOS releases, the processor line-up, the accepted versions of the graphics drivers' libraries), with what Perfy
   does after that day and how to refresh it. Refresh what ends within 60 days
   ([scripts/dev/facts/README.md](../../scripts/dev/facts/README.md), "When the facts end") before the next step: a
   refresh is a commit, and nothing may be committed between "Prepare" and the package.
2. "Prepare": a CHANGELOG.md entry `## 0.<m>.<n> - <date>`, where `<m>` is the number of months since 2026-09 (UTC;
   item 226: November 2026 is 0.2) and `<n>` the number of commits of that UTC month reachable from the packaged
   commit, the "Prepare" commit itself included (item 287, from 2026-11-15; `msi::commits_this_month`, `git
   rev-list --count --since=<month start> HEAD`). `cargo xtask changelog` prints the heading (HEAD's count plus the
   "Prepare" commit to come, in the current month) and `cargo xtask msi` computes the same number at the "Prepare"
   commit; nothing may be committed between them. The month is the packaged commit's committer date, not the build
   time (R475-F7, `msi::dev_version_in`): a package rebuilt later from an older commit gets that commit's number, so
   it never installs over a newer package. Before item 287, `<n>` was the month's release number (0.2.1 to 0.2.5, item 227); before
   item 226, 0.1.<hours since 2026-10-01T00:00Z>, up to 0.1.1007. Row 92; gate, commit.
3. With `AMDRMSDKPATH` unset: `PERFY_RMSDK_DIR='C:\Program Files\AMD\RyzenMasterMonitoringSDK' cargo xtask msi
   --version 0.<m>.<n>`, which prints the package SHA-256. It names the facts of step 1 that end within 60 days
   and refuses a package with one that has ended; for a fact whose source can no longer be read, add
   `--accept-ended "<part of its name>"`. A change to the broker, collector, wire or installer needs a
   security review of its diff before it is packaged (AGENTS.md section 6).
4. `cargo xtask stage msi-upgrade-pawnio --payload target/msi/perfy-0.<m>.<n>-x64.msi=<sha256>` prints the bootstrap
   the user pastes into an elevated `pwsh -NoProfile`; the result is
   `C:\ProgramData\PerfyAdmin-<UTC>-<hex>\results\msi-upgrade-pawnio-*.result.json` (exitCode, steps).
5. "Register": the package's row in `docs/dev/releases.tsv` (version, build date, commit) once it is built and
   checked; gate, commit. The row says that the package exists, never that it is installed somewhere.
6. "Publish": the user publishes the package as a GitHub release through the web interface (no `gh` command). Its
   notes, given in a fenced code block, start with one simple sentence that sums up the main changes or the focus of
   the version (the window, fixes, advice). Then they cover every CHANGELOG.md entry newer than the last version of
   [github-releases.txt](github-releases.txt), not only the package's own entry: one list of at most 10 bullets, a
   change replaced by a later one given in its final form. They hold no warning about upgrading or rolling back, and
   no SHA-256, which GitHub shows beside the package. The version is added to that file, with row 92, only once the
   release is confirmed as published; a package that is built, staged or installed is not published, and a package
   never published is covered by the next one's notes.
