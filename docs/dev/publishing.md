# Publishing to GitHub

How a release of Perfy reaches the public GitHub remote: one commit per publication on the local branch
`github-snapshot`, made by `cargo xtask snapshot` and pushed by the user. The development history stays private;
the public history gains one commit per publication and is never rewritten.

Status: process decided 2026-10-31 (DEC-156); first publication 2026-10-19, made by hand (section 4).

## 1. Rules

- **One branch, one commit per publication.** `github-snapshot` holds the public history; the remote's `main` is
  that branch.
- **Parent and tree.** Each new snapshot commit has the previous snapshot commit as its only parent and the tree of
  the main commit being published: normally the release's package commit (the commit `docs/dev/releases.tsv`
  records for the version), after the release's live audit. Nothing of the private history is linked: no merge, no
  other parent.
- **Never force-pushed.** The push only adds the new commit on top of the previous one, so existing clones keep
  working.
- **Message.** `Perfy <version> (<UTC date>)`, a blank line and one short paragraph. The version is the newest
  released entry of the published tree's `CHANGELOG.md` unless `--version` names another one.
- **Identity.** Author and committer are copied from the previous snapshot commit, a privacy address. The address
  is never written into the repository, a document, a log or a commit message, and the command never prints it.
  Both e-mails must be GitHub noreply addresses (ending in `@users.noreply.github.com`,
  [conventions.md](conventions.md#1-commits)); the command refuses any other, which an amend of an unpushed
  snapshot (git then sets the committer to the local identity) or a move of the branch would bring.
- **Checks.** Before the commit, the published tree passes `cargo xtask leakcheck` and `cargo xtask licence`. The
  command runs both scans itself, on the published tree's files (not on the working tree or the index).
- **Third-party notices.** SG6-12 ([gate-checklists.md](../security/gate-checklists.md)) also asks for a complete
  `THIRD-PARTY-NOTICES` with the font licence texts (DEC-59). The file does not exist yet. A source snapshot holds no
  third-party crate or font (`Cargo.lock` names the crates; [dependencies.md](../security/dependencies.md) section 10
  lists their licences); a binary distribution (a package given to others) holds both and needs the file first.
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
| 2026-10-19 | after 0.1.448 | First publication: the tree of main on that date, as one commit with no parent (made by hand, before DEC-156); published without a licence file, which DEC-155 added on 2026-10-31 |
