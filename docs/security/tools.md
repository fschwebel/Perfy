# Developer tool provenance

Versions, sources and verification of the tools used to build, test and vet Perfy. Tools run as the
developer, never elevated. Update this file whenever a tool is installed or upgraded, and re-verify it at
every security gate.

Status: recorded 2026-10-03 (M0.5); WiX Toolset 7.0.0 added 2026-10-04 (M3b.10, DEC-83), 7.0.1 since 2026-11-19 (item 356), run on .NET 10 since 2027-01-01 (item 712); PresentMon 2.5.1 (bundled
executable, not a tool) added 2026-10-04 (M8.1, DEC-95), 2.6.0 since 2026-11-19 (item 357); PawnIO modules 0.2.11 (pinned vendor modules, not a tool)
added 2026-10-05 (M9.1); Node.js 24.16.0 and playwright-core 1.63.0 (assisted Gigabyte session, a developer-only
facts tool) added 2026-10-06 (DEC-113); cargo-mutants 27.1.0 and cargo-llvm-cov 0.9.1 with the rustup component
`llvm-tools` (measuring the tests, never in the gate or a shipped build) added 2026-11-22 (item 400);
checked against the code 2026-12-31 (0.3.485).

| Tool | Version | Source | Verification at install | SHA-256 of installed file |
|---|---|---|---|---|
| Rust toolchain | 1.100.0 (0ef1bc386 2026-11-09, released 2026-11-12), pinned in `rust-toolchain.toml` since 2026-11-19 (DEC-244; 1.99.0 before) | rustup from static.rust-lang.org | rustup component checksums | n/a |
| rustup | 1.29.3 (edbc831ce 2026-11-02) | self-update | rustup signature/checksum handling | n/a |
| cargo-nextest | 0.9.151 (6b3f99457 2026-11-02; published 2026-11-03, the newest release at least 14 days old on 2026-11-19; 0.9.146 before) | GitHub release `nextest-rs/nextest` tag `cargo-nextest-0.9.151`, asset `cargo-nextest-0.9.151-x86_64-pc-windows-msvc.tar.gz`, fetched 2026-11-19 with a generic User-Agent | archive SHA-256 `e51bdb4b5883df48f335381b287378edb244318fac65ae0adaf6b9e69298246b` equals the GitHub asset digest and the published `.sha256` file; `cargo-nextest.exe` Authenticode Valid | `%USERPROFILE%\.cargo\bin\cargo-nextest.exe` `f190b90a97bddabb39ebcc0db332444779b5f2fdd516b6484962a5c7f4da5c74` |
| cargo-deny | 0.20.2 | GitHub release `EmbarkStudios/cargo-deny` tag `0.20.2`, asset `cargo-deny-0.20.2-x86_64-pc-windows-msvc.tar.gz` | archive SHA-256 `975a22143262fd27476d19ee00c7af67978426e40e1dee94eed6bbade1cf87dc` equals the GitHub asset digest and the published `.sha256` file | `%USERPROFILE%\.cargo\bin\cargo-deny.exe` `f7292fab58c706638c999e64c4ba82e5128ae628130ba55e3266a768ee431fbf` |
| cargo-vet | 0.10.3 (published 2026-10-22; 0.10.2 before) | `cargo +1.100.0 install --locked cargo-vet@0.10.3`, 2026-11-19 (crates.io source; no prebuilt Windows binary exists after 0.10.0, and 0.10.0 cannot express trust in Trusted-Publishing crates) | built from source with its own lock file | `%USERPROFILE%\.cargo\bin\cargo-vet.exe` `e62a93be6715aa7f4cbc9b5dd1c8c073091d0e3e42a0591684de1358f2f8a5a5` |
| cargo-mutants (measuring the tests only) | 27.1.0 (published 2026-06-02; maintained by Martin Pool, releases since 2021, MIT; no RustSec advisory found on 2026-11-22) | `cargo +1.100.0 install --locked -j 16 cargo-mutants@27.1.0`, 2026-11-22 (crates.io source) | built from source with its own lock file | `%USERPROFILE%\.cargo\bin\cargo-mutants.exe` `ab6941df051d22a50ff1595900aa79d397dcf614882dc91a7f0f84ae153743bb` |
| cargo-llvm-cov (measuring the tests only) | 0.9.1 (released 2026-09-06, the newest release at least 14 days old on 2026-11-22; maintained by taiki-e, Apache-2.0 or MIT; no RustSec advisory found on 2026-11-22), with the rustup component `llvm-tools` of toolchain 1.100.0 | `cargo +1.100.0 install --locked -j 16 cargo-llvm-cov@0.9.1` and `rustup component add llvm-tools --toolchain 1.100.0-x86_64-pc-windows-msvc`, 2026-11-22 (crates.io source; the component from static.rust-lang.org) | built from source with its own lock file; the component through rustup's checksums | `%USERPROFILE%\.cargo\bin\cargo-llvm-cov.exe` `6fc2417ba50776f6f0c723af0e1a0258d93a9a8ba0257ef97eaa062bd1c5a9bd` |
| PSScriptAnalyzer | 1.25.0 (published 2026-03-20) | PSGallery, `Install-PSResource -Scope CurrentUser` | Authenticode signature of `Microsoft.Windows.PowerShell.ScriptAnalyzer.dll` and the `.psd1`: Valid, Microsoft Corporation | DLL loaded by Windows PowerShell 5.1 `145ba1459672da808757b2bc6c6494926a13d92353ccd6a0354a0d5d8fe14a5f`; DLL loaded by PowerShell 7 (`PSv7\Microsoft.Windows.PowerShell.ScriptAnalyzer.dll`) `c377532a1d8d8975e598891602b5c3ed39ab719f589d054eb889d11eb6ccaea3`, Authenticode Valid, Microsoft Corporation (checked 2026-10-04, C1-F10) |
| MSVC toolset | 14.52.37025 (Visual Studio Community 2026, 18.12.12412.261, used since 2026-11-19; `cc` and `rustc` pick the newest instance; 14.51.36231 of Build Tools 2026 before); cl.exe 19.52.37029 (it compiles the bundled SQLite: `COMPILER=msvc-1952` in the `sqlite_build_is_pinned` golden) | Visual Studio installer | Microsoft-signed (cl.exe Authenticode Valid, checked 2026-11-19) | n/a |
| Windows SDK | 10.0.26100 | Visual Studio installer | Microsoft-signed | n/a |
| WiX Toolset | 7.0.1 (`wix --version`: `7.0.1+642f1a0`, tag `v7.0.1` = commit `642f1a0f7c857ffa4fc9fa3f9d1433aab895dd29`; 7.0.0 until 2026-11-19) | NuGet .NET tool package `wix` 7.0.1, `https://api.nuget.org/v3-flatcontainer/wix/7.0.1/wix.7.0.1.nupkg`, fetched 2026-11-19 by `cargo xtask tools wix-fetch` (System32 `curl.exe`, User-Agent `perfy-dev`); build time only, kept in `%LOCALAPPDATA%\Perfy-tools\wix-7.0.1\` (never committed, never shipped) | see "WiX Toolset 7.0.1" below | `wix.7.0.1.nupkg` `25209a1f73b20106621f11abe5e1a4e87c1d9f5c596795d246de7bb64446df17`; every extracted file: `installer/wix-7.0.1.sha256` |
| PresentMon console exe (bundled in the MSI, never run by the build) | 2.6.0 (tag `v2.6.0`, commit `e13fce6a`; 2.5.1 until 2026-11-19) | GitHub release `GameTechDev/PresentMon` asset `PresentMon-2.6.0-x64.exe`, fetched 2026-11-19 by `cargo xtask tools presentmon-fetch` (System32 `curl.exe`, User-Agent `perfy-dev`); kept in `%LOCALAPPDATA%\Perfy-tools\presentmon-2.6.0\` (never committed) | size, SHA-256 equal to the GitHub asset digest, Authenticode Valid with the pinned signer thumbprint: see "PresentMon 2.6.0" below | `b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af` |
| Node.js (developer facts tools only) | 24.16.0, npm 11.13.0 | already installed in `C:\Program Files\nodejs\` | Authenticode Valid, `CN=OpenJS Foundation` (checked 2026-10-06) | `node.exe` `b3094d0b49f9ad602262a9921551737bb97637c05dd357a06ae98188d7290aa3` |
| playwright-core (assisted Gigabyte session only, never shipped) | 1.63.0 (published 2026-09-04); no dependencies, no install script | npm registry, `npm ci --ignore-scripts` from the committed `scripts/dev/facts/gigabyte-assisted/package-lock.json` into the gitignored `node_modules\` of that folder | lockfile integrity `sha512-rYCsBF/M5HjUch52bbtVONEFjv6Xu8sm8h72dNlR5bzIE1fvC/bxgspzkjSfU+MweEMmPM8KJebG6nnyxo5mCg==` equals the registry's `dist.integrity`; `npm audit signatures`: verified attestation; `npm audit`: 0 vulnerabilities (2026-10-06) | `package-lock.json` `b7a11b8457c0c92dc30110d19686a517b6e344f580daf5a72b867d9eee1232b4` (since 2026-10-31, when its licence field changed; the pinned package is the same); installed `package.json` `f061c58427e47e843e26d201f0a57076c734e57c734ecbbd87d4a23b7a20db9b` (114 files) |
| fontTools (font cutting only, never shipped; DEC-174) | 4.67.0 (published 2026-10-14, the newest version at least 14 days old on 2026-11-05), on the Python 3.13.14 already installed (Microsoft Store package `PythonSoftwareFoundation.Python.3.13`) | PyPI, pure-Python wheel `fonttools-4.67.0-py3-none-any.whl` (1,213,142 bytes), `pip install --only-binary=:all: --no-deps --require-hashes` into a throwaway virtual environment outside the repository; no dependency is needed for subsetting TrueType files | wheel SHA-256 `4304f03ed7f4ba000a8dcc941ad854bfa52e2f3b6112b8f099b6f431cf98e701`, equal to the digest PyPI publishes (checked 2026-11-05) | n/a (the wheel's hash is the pin; the steps and outputs are in `assets/fonts/README.md`) |

Download rules: downloads use a generic User-Agent and never carry personal identifiers; a hash mismatch
aborts the installation.

MSVC toolset and Windows SDK pin (item 172, DEC-186): the executables carry the VC runtime, so the rows "MSVC toolset"
and "Windows SDK" above are checked, not only recorded. `cargo xtask msi` links a one-line probe program with the
build's own `rustc` and target (the link fails on purpose, so that the linker names the folders it searched), reads the
toolset (`VC\Tools\MSVC\<version>`) and SDK (`Lib\<version>`) from those paths, and refuses the build when either
differs from the first word of its row, naming both versions. Several installed toolsets are not a problem (the one
`rustc` picks is the one checked); paths that name two toolsets or no toolset are refused too. Installing a newer
toolset or SDK, then changing these two rows, is the deliberate step that accepts it.

## WiX Toolset 7.0.1

Decision: DD3 option A (DEC-83 in [../decisions.md](../decisions.md)). Used only by `cargo xtask msi`, as the
developer, never elevated. 7.0.1 (item 356, 2026-11-19) replaces 7.0.0: FireGiant released it "in response to a
security release in a .NET assembly that WiX includes" (release notes, docs.firegiant.com), with two bundle-build
fixes Perfy does not use. Against 7.0.0 the package holds 47 files at the same paths except the randomly named
`.psmdcp` package metadata file; the changed files are the WixToolset assemblies, `wix.dll`, `wix.exe`, `wixnative.exe`, the `burn.exe` stubs and `wix.deps.json` (SourceLink build
components 8.0.0 to 10.0.401, adding `System.IO.Hashing` 10.0.12 to the build metadata); the NuGet, cryptography,
Newtonsoft and `mergemod.dll` files are byte-identical. The assembly the release notes name is therefore not among
the files of the package (a build-time component of WiX itself, as far as the package shows), so the security fix
does not change what `cargo xtask msi` runs; the update keeps the pinned tool current (review of item 356, F03).

- Package: `wix.7.0.1.nupkg`, 4,586,487 bytes, published 2026-10-26T22:44:44Z. SHA-512 (base64)
  `nHKhfUNeDGQvK6bXhCSklSb810PMLQS9HgU9Hsri3RLWP6piAceVd0kON3Vmd/Wo199/VJjmS/mWAY6+F7N9cA==`, equal to the nuget.org
  catalog `packageHash` (catalog entry 2026.10.26.22.50.24); SHA-256
  `25209a1f73b20106621f11abe5e1a4e87c1d9f5c596795d246de7bb64446df17`.
- Signatures, `dotnet nuget verify --all -v normal`, result "Successfully verified package":
  - author: `CN=FireGiant, O=FireGiant, L=West Lake Hills, S=Texas, C=US`, SHA-256
    `3B1DB2FB5F2AA8D88962B1ADDBEFE9A740A571C3353B6F195F66B98ADBB603E2`, issued by DigiCert Trusted G4 Code Signing
    RSA4096 SHA384 2021 CA1, valid 2026-10-09 to 2027-10-09 (UTC), timestamped 2026-10-26 21:28:51 UTC by the
    Microsoft Public RSA Time Stamping Authority. A new certificate: the one of 7.0.0 (`D95336DD...`,
    `L=San Diego, S=California`) expired on 2026-10-05; same organisation, common name and issuing CA, a new address;
  - repository: `CN=NuGet.org Repository by Microsoft`, SHA-256
    `1F4B311D9ACC115C8DC8018B5A49E00FCE6DA8E2855F9F014CA6F34570BC482D` (unchanged, valid to 2027-05-18, UTC),
    timestamped 2026-10-26 22:46:29 UTC.
- Authenticode of the 33 extracted `.dll` and `.exe` files (`Get-AuthenticodeSignature`): 28 valid (FireGiant
  thumbprint `AD691B49828EDAB02E90CCD4CFE31F70CF383A0C` for the 13 WixToolset assemblies and `wixnative.exe` files;
  Microsoft Corporation, .NET, Microsoft Windows Kits Publisher and Json.NET (.NET Foundation) for the others). Not
  signed, as in 7.0.0: `wix.dll` (the entry assembly), `wix.exe` (apphost, not used) and the three `burn.exe` bundle
  stubs (not used: Perfy builds no bundle). The integrity of `wix.dll` rests on the two NuGet signatures, which
  cover every file of the package, and on the per-file SHA-256 list. (The 7.0.0 entry counted 32 files and 27 valid:
  its manifest holds 33 binaries, the same set.)
- Extraction: System32 `tar.exe -xf` into `%LOCALAPPDATA%\Perfy-tools\wix-7.0.1\pkg\` (47 files). The per-file
  SHA-256 list is committed as `installer/wix-7.0.1.sha256`.
- Per-use check (`cargo xtask tools wix-verify`, and the first step of `cargo xtask msi`): the `pkg\` tree must
  equal the committed list exactly (no missing, changed or additional file, no reparse point), `dotnet.exe` is the
  absolute `C:\Program Files\dotnet\dotnet.exe`, none of the .NET hook variables (`DOTNET_STARTUP_HOOKS`,
  `DOTNET_ADDITIONAL_DEPS`, `DOTNET_SHARED_STORE`, `DOTNET_ROOT*`, `DOTNET_HOST_PATH`, `DOTNET_ROLL_FORWARD`,
  `CORECLR_*` and `COR_*` profiler variables) is set, no `wix.runtimeconfig.dev.json` lies next to
  `installer/wix.runtimeconfig.json` (the host would read it), .NET 10 is installed (next point), and `wix --version`
  reports `7.0.1+642f1a0`. WiX runs with a cleared environment (System32 only on PATH, a private TEMP, `DOTNET_CLI_TELEMETRY_OPTOUT=1`, `DOTNET_NOLOGO=1`)
  and `-acceptEula wix7` on every call; `wix eula accept` is never run, so nothing is written to the profile.
- Re-acquisition: `cargo xtask tools wix-fetch` (refuses if the folder exists) repeats the download, the package
  SHA-256, the signature check with both fingerprints, the extraction and the per-file check.
- Runtime: .NET 10 since 2027-01-01 (item 712, DEC-88 item 8; supported until 2028-11-14), 10.0.16 on the
  development PC. The package targets net8.0 with RollForward=Major, so the host chooses .NET 8 while it is installed
  (8.0.34 until this change; its support ended on 2026-11-10). `xtask/src/tools.rs` therefore starts
  `dotnet.exe exec --runtimeconfig <repository>\installer\wix.runtimeconfig.json <wix.dll>`: framework
  Microsoft.NETCore.App 10.0.0 with rollForward LatestMinor (the newest installed 10.x, never another major version)
  and the two `configProperties` of the package's own file. `tools wix-verify` and `cargo xtask msi` ask the host for
  its runtimes (`dotnet --list-runtimes`, the same cleared environment), print the version WiX will run on, and refuse
  to start WiX when no 10.x is installed in `C:\Program Files\dotnet\shared\Microsoft.NETCore.App`; the error says
  what to install. `DOTNET_ROLL_FORWARD` is never passed, and the .NET 8 runtime can stay installed for other programs.
  `--roll-forward LatestMajor` was not used: it takes the newest major version (11.0.1 here), not .NET 10.
- Checked on 2027-01-01 (item 712): one build of the payload, packaged twice with the same version and arguments, once
  started as before and once with the new configuration. The host trace (`COREHOST_TRACE`) shows 8.0.34 for the first
  and 10.0.16 for the second, in `wix build` and in `wix msi validate`. The 38 tables and every stream are equal (the
  cabinet and the custom-action DLL byte for byte), except the ProductCode, the package code and the two times of the
  summary information, which every build makes new. Both pass the ICE validation with the same accepted warnings
  (ICE61, ICE69, ICE86) and `perfy-msi-lint` with the same golden tables and payload hashes.
- Before 7.0.1: 7.0.0 from 2026-10-04 (M3b.10) to 2026-11-19, package SHA-256
  `7f992e57c356dcbda2ea961bf3b348e1bd7d31d96795be4ac391e04cf140536d`, `wix --version` `7.0.0+b8977d6`, author
  certificate `D95336DD2022934D80E3F3A4F938DD66EC7076BBBA680F76C11F2B54B346D61D`; its manifest
  `installer/wix-7.0.0.sha256` is in the history (git).

## PresentMon 2.6.0

Decision: DEC-95 (bundling approved); 2.6.0 replaces 2.5.1 on 2026-11-19 (item 357, DEC-102 note). Not a build
tool: `cargo xtask msi` packages it into the FrameTiming feature; the build never runs it. Release choice,
signature, the renewed signing certificate and licence: [dependencies.md](dependencies.md) §11.1.

- Acquisition: `cargo xtask tools presentmon-fetch` (refuses if the folder exists): System32 `curl.exe` (`--proto
  =https --tlsv1.2`, User-Agent `perfy-dev`) into a `.part` file; size 980,320 bytes and SHA-256
  `b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af` checked before the rename; then the
  signature check below. A mismatch deletes the download. Run on 2026-11-19: fetched and verified.
- Per-use check (`cargo xtask tools presentmon-verify`, and `cargo xtask msi` before packaging): the same size and
  SHA-256, then `Get-AuthenticodeSignature` through System32 Windows PowerShell 5.1 (`-NoProfile -NonInteractive
  -ExecutionPolicy Restricted`, the path passed in the environment): status `Valid`, leaf thumbprint
  `BF07AF4995EFFDB3CAA3466D6AB616136A1762CC`, subject `CN=Intel Corporation, ...`.
- Checked 2026-11-19: `Get-AuthenticodeSignature` Valid ("Signature verified."), signature type Authenticode,
  timestamp certificate `CN=Sectigo Public Time Stamping Signer R37` (thumbprint
  `E97818A928DA150A9FE1BF9CCC7AABB9A00EEEAC`, the same as 2.5.1's). The file has no version resource.
  `--help` (run non-elevated from the tools folder) prints `PresentMon 2.6.0`.
- Pins: `xtask/src/presentmon.rs` (build side) and `crates/perfy-collect/src/frametiming/pin.rs` (run time); a test
  keeps them equal. The run-time check pins the leaf signer name (`Intel Corporation`), not the thumbprint.
- Before 2.6.0: 2.5.1 from 2026-10-04 (M8.1) to 2026-11-19, 956,768 bytes, SHA-256
  `9bec3083069f58f911e6a512f4806db51a27bd096103087bc1d05ef54c80a191`, leaf thumbprint
  `4B923D748E9EBE27252FDBA244342C1888A2D23E` (checked 2026-10-04 with the same commands; same timestamp
  certificate); its tools folder `%LOCALAPPDATA%\Perfy-tools\presentmon-2.5.1\` is no longer used.

## PawnIO modules 0.2.11

Decision: DEC-33 (PawnIO, official signed modules). Not a build tool: the broker's PawnIO helper loads the modules
into the user-installed PawnIO driver; the build never runs them. Release choice and pins:
[dependencies.md](dependencies.md) §11.2.

- Acquisition: `cargo xtask tools pawnio-modules-fetch` (refuses if the folder exists): System32 `curl.exe` (`--proto
  =https --tlsv1.2`, User-Agent `perfy-dev`) of `release_0_2_11.zip` into a work folder; size 69,582 bytes and
  SHA-256 `43608cb89bc84247fef1368a139013f7d043e17db6d6c8dfc9b46bf0905a81f4` checked; System32 `tar.exe` extracts only
  `LpcIO.bin`, `AMDFamily17.bin`, `SmbusPIIX4.bin` and `COPYING`, each checked against its size and SHA-256 before
  the folder is renamed to `%LOCALAPPDATA%\Perfy-tools\pawnio-modules-0.2.11\` (never committed: `cargo xtask
  licence` refuses the module names).
- Per-use check (`cargo xtask tools pawnio-modules-verify`): the folder holds exactly the four files, each with its
  pinned size and SHA-256.
- Fetched once by hand on 2026-10-05 for the pin (same commands, same digests).
- Pins: `xtask/src/pawnio.rs` (build side) and `crates/perfy-broker/src/broker/pins.rs` (run time); a test keeps
  them equal.

## playwright-core 1.63.0 (assisted Gigabyte session)

Decision: DEC-113; the assisted browser session was chosen on 2026-10-06
([../../scripts/dev/facts/README.md](../../scripts/dev/facts/README.md), "Gigabyte (assisted session)"). A developer
tool that drives an installed Google Chrome; it never ships, never
runs in Perfy and refuses to run elevated.

- Pin: `scripts/dev/facts/gigabyte-assisted/package.json` names `playwright-core` `1.63.0` exactly; the committed
  `package-lock.json` holds its tarball URL and SHA-512 integrity; `.npmrc` sets `ignore-scripts=true`.
- Install: `npm ci --ignore-scripts` in that folder (registry access only); `npm ci` refuses a tarball whose
  integrity differs from the lockfile.
- Cooldown: 1.63.0 was 32 days old when pinned (at least 14 days, as for crates). An upgrade picks a version at
  least 14 days old and updates the lockfile and this entry in its own commit.
- Browsers: playwright-core downloads no browser; the session uses `channel: 'chrome'` (the installed Chrome) only.
