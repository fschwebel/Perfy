//! Elevated-tier tests. They run only through the staged admin runner (`run-elevated-tests.ps1`), never
//! from cargo while elevated, and this crate has no dev-dependencies.
//!
//! The runner executes this test binary from `<staging>\bundle\payload` with libtest `--exact`, the
//! staging folder as working folder and the environment of `Get-PerfyElevatedTestEnvironment`:
//! `SystemRoot`, `SystemDrive`, a System32-only `PATH`, `TEMP` and `TMP` in `<staging>\tmp`,
//! `PERFY_STAGING` and `PERFY_READER_SID`. The tests create their scratch folders inside the staging
//! folder (admin-only) and remove them.
//!
//! Tests named `user_*` need no staging folder: they also run non-elevated in the per-commit gate
//! (`.config/nextest.toml` selects them) and check how the module calls are built, with the module text
//! compiled into the binary (no repository path is read at run time).
//!
//! The staged runner runs the `v9_*` tests only (`Select-PerfyElevatedTestName`, an allow-list of the name's
//! last segment, N3F-F03), and before it lists any it refuses a payload that holds the broker, `rm_probe.exe`, a
//! PawnIO module, an MSI package or a file its step does not name (`Assert-PerfyElevatedTestPayload`,
//! N4-DSR-B-01): a `v9_` test finds no broker, SDK probe or PawnIO module in its staging folder, however it builds
//! the name. That refusal covers the staging folder only: a broker installed under `C:\Program Files\Perfy`, or
//! built in a repository, stays on the machine (N4-W2P-03). Tests named `pawnio_*` start the staged broker's PawnIO
//! helper on real hardware (N3B-F01): only a PawnIO batch selects them, with a function of its own after its
//! security gate (none does today), and each one first checks that the staged step is in `PAWNIO_TEST_STEPS`
//! (empty today).
//!
//! Which test may run in which batch is checked outside this crate, on its source, by `xtask`
//! (`xtask/src/elevnames.rs`, DEC-169): in the gate (step `elevated test names`, which also compares this binary's
//! `--list` with the names it found), in `cargo xtask hardening` before it hashes a release build, and in
//! `cargo xtask stage` before it accepts a test binary as a payload. So this crate holds neither the names that only
//! a `pawnio_` test may use nor a helper that builds them, and no check runs a staged binary. Its rules, in short: every test is named `v9_`, `user_` or
//! `pawnio_` and is in this file (the library is the only target); only a `pawnio_` test names the broker, PawnIO,
//! a step function of the module or the SDK probe; no code calls a test, each test name is defined once, and no test
//! body declares an `impl` block or a macro; no test but `v9_planted_dll_next_to_a_staged_exe_is_not_loaded` uses
//! `current_exe`, none reads the process arguments, and no literal holds a test's or the test binary's name; nothing
//! is compiled in from another file but the module text, no `env!`, and no build script. It is a lint of the tokens
//! and catches the listed forms only: a name split anywhere but at its separator, built from characters, reversed,
//! or read from a file at run or compile time is not seen, and a test can still find its own binary another way (by
//! listing the payload folder, or through its process ID). The payload refusal of the staged runner and the
//! `PAWNIO_TEST_STEPS` check below remain the controls, and for an executable outside the staging folder the review
//! of each `v9_` test before its batch is staged (N4-W2P-03).
//!
//! V9 staged-flow attack tests (SG1-05): a DLL planted next to a staged executable is not loaded; a
//! payload swapped after hashing is refused by the bundle check of the staged module; a junction at the
//! results path is refused and its target untouched; folders are created with Administrators as owner
//! and a pre-created one is refused (SG1-09). The module functions they call are the hash-verified
//! `<staging>\bundle\PerfyAdmin.psm1`, run in System32 `powershell.exe`.
//!
//! Allowed dependencies: first-party crates only (none used).

#![forbid(unsafe_code)]

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// The staging folder and reader SID the runner passes; a test outside the runner fails here.
    fn staging() -> PathBuf {
        PathBuf::from(
            std::env::var("PERFY_STAGING").expect("run by the staged runner (PERFY_STAGING)"),
        )
    }

    fn reader_sid() -> String {
        std::env::var("PERFY_READER_SID").expect("run by the staged runner (PERFY_READER_SID)")
    }

    fn system32(name: &str) -> PathBuf {
        let root = std::env::var("SystemRoot").expect("SystemRoot");
        Path::new(&root).join("System32").join(name)
    }

    /// A new scratch folder inside the staging folder (it inherits the staging folder's admin-only DACL).
    fn scratch(label: &str) -> PathBuf {
        let dir = staging().join(format!("v9-{label}-{}", std::process::id()));
        std::fs::create_dir(&dir).expect("create the scratch folder");
        dir
    }

    /// Standard base64 (RFC 4648) for `-EncodedCommand`.
    fn base64(data: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b = [
                chunk[0],
                chunk.get(1).copied().unwrap_or(0),
                chunk.get(2).copied().unwrap_or(0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for (i, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
                out.push(if i <= chunk.len() {
                    char::from(T[((n >> shift) & 0x3f) as usize])
                } else {
                    '='
                });
            }
        }
        out
    }

    /// The variables a module call starts with, whatever the caller's environment holds: the runner's set
    /// (`Get-PerfyElevatedTestEnvironment`) without the PERFY_* values, which callers pass explicitly.
    /// `SystemDrive` matters: Windows expands the ProgramData known folder from it (BC-62).
    const CHILD_VARIABLES: [&str; 5] = ["SystemRoot", "SystemDrive", "PATH", "TEMP", "TMP"];

    /// The script `module_call_with` runs: autoloading off, Microsoft modules from `$PSHOME`, the module
    /// from `$env:PERFY_MODULE`, then `body`; prints `OK`, or `ERR <message>` and exits with 3.
    fn module_script(body: &str) -> String {
        format!(
            "$ErrorActionPreference = 'Stop'; $global:PSModuleAutoLoadingPreference = 'None'; \
             foreach ($m in 'Management', 'Security', 'Utility') {{ Import-Module ($PSHOME + '\\Modules\\Microsoft.PowerShell.' + $m) }}; \
             Import-Module $env:PERFY_MODULE; try {{ {body}; 'OK' }} catch {{ 'ERR ' + $_.Exception.Message; exit 3 }}"
        )
    }

    /// The System32 Windows PowerShell command for `body` with `module` imported: a cleared environment
    /// holding `CHILD_VARIABLES` as this process has them (minus `drop`), `PERFY_MODULE` and `env`. Values
    /// reach the script through environment variables only; the script is passed as `-EncodedCommand`.
    fn module_command(module: &Path, body: &str, env: &[(&str, &str)], drop: &[&str]) -> Command {
        let encoded: Vec<u8> = module_script(body)
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut cmd = Command::new(system32("WindowsPowerShell\\v1.0\\powershell.exe"));
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
        ])
        .arg(base64(&encoded))
        .env_clear();
        for name in CHILD_VARIABLES {
            if drop.contains(&name) {
                continue;
            }
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        cmd.env("PERFY_MODULE", module);
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd
    }

    /// Runs `body` with `module` imported (see `module_command`); returns the exit code and the output.
    fn module_call_with(
        module: &Path,
        body: &str,
        env: &[(&str, &str)],
        drop: &[&str],
    ) -> (i32, String) {
        let out = module_command(module, body, env, drop)
            .output()
            .expect("powershell.exe starts");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        )
    }

    /// Runs `body` with the staged, hash-verified `<staging>\bundle\PerfyAdmin.psm1` imported; the
    /// staging folder and reader SID are passed as `PERFY_STAGING` and `PERFY_READER_SID`.
    fn module_call(body: &str, env: &[(&str, &str)]) -> (i32, String) {
        let staging = staging();
        let reader = reader_sid();
        let mut all = vec![
            ("PERFY_STAGING", staging.to_str().expect("UTF-8")),
            ("PERFY_READER_SID", reader.as_str()),
        ];
        all.extend_from_slice(env);
        let module = staging.join("bundle").join("PerfyAdmin.psm1");
        module_call_with(&module, body, &all, &[])
    }

    fn junction(link: &Path, target: &Path) {
        let status = Command::new(system32("cmd.exe"))
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("cmd.exe starts");
        assert!(status.success(), "mklink /J failed");
    }

    /// SG1-05: a DLL planted next to a staged executable is never loaded (static imports resolve from
    /// System32 only, /DEPENDENTLOADFLAG:0x800); the planted files are not PE images, so loading one
    /// would stop the copy from starting.
    #[test]
    fn v9_planted_dll_next_to_a_staged_exe_is_not_loaded() {
        let dir = scratch("planted");
        let exe = dir.join("copy.exe");
        std::fs::copy(std::env::current_exe().expect("exe"), &exe).expect("copy");
        for name in ["VCRUNTIME140.dll", "userenv.dll"] {
            std::fs::write(dir.join(name), b"planted, not a PE image").expect("plant");
        }
        let mut copy = Command::new(&exe)
            .arg("--list")
            .current_dir(&dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the copy starts");
        // Item 414 (BC-3187): were a planted file reached, the loader would stop the copy before its `main` on a Bad
        // Image dialog that waits for a click (the runner's elevated window leaves the error mode at Windows'
        // default, and this crate cannot change it: no dependency, no unsafe code): the copy is ended after 30 s.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let status = loop {
            if let Some(status) = copy.try_wait().expect("wait for the copy") {
                break Some(status);
            }
            if std::time::Instant::now() >= end {
                let _ = copy.kill();
                let _ = copy.wait();
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        let _ = std::fs::remove_dir_all(&dir);
        let status = status.expect("the copy ended within 30 s (a loader dialog held it)");
        assert!(status.success(), "exit {:?}", status.code());
    }

    /// SG1-05: a payload swapped after the hash was taken is refused by Assert-PerfyBundle.
    #[test]
    fn v9_swapped_payload_is_refused() {
        let dir = scratch("bundle");
        std::fs::create_dir(dir.join("payload")).expect("payload folder");
        let file = dir.join("payload").join("x.exe");
        std::fs::write(&file, b"audited").expect("write");
        let (code, hash) = module_call(
            "Write-Output (Get-FileHash -Algorithm SHA256 -LiteralPath $env:PERFY_FILE).Hash",
            &[("PERFY_FILE", file.to_str().expect("UTF-8"))],
        );
        assert_eq!(code, 0, "{hash}");
        let hash = hash.lines().next().unwrap_or("").to_owned();
        std::fs::write(
            dir.join("STAGE.txt"),
            format!("step: v9\ncommit: 0\n{hash}  payload/x.exe\n"),
        )
        .expect("STAGE.txt");
        let bundle = dir.to_str().expect("UTF-8").to_owned();
        let (code, out) = module_call(
            "Assert-PerfyBundle -Bundle $env:PERFY_BUNDLE",
            &[("PERFY_BUNDLE", &bundle)],
        );
        assert_eq!(code, 0, "intact bundle: {out}");
        std::fs::write(&file, b"swapped").expect("swap");
        let (code, out) = module_call(
            "Assert-PerfyBundle -Bundle $env:PERFY_BUNDLE",
            &[("PERFY_BUNDLE", &bundle)],
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 3, "{out}");
        assert!(out.contains("differs from STAGE.txt"), "{out}");
    }

    /// SG1-05: a junction planted at the results path is refused and its target stays untouched.
    #[test]
    fn v9_results_junction_is_refused() {
        let dir = scratch("junction");
        let target = scratch("junction-target");
        junction(&dir.join("results"), &target);
        let (code, out) = module_call(
            "$null = Initialize-PerfyResultFolder -Staging $env:PERFY_DIR -ReaderSid $env:PERFY_READER_SID",
            &[("PERFY_DIR", dir.to_str().expect("UTF-8"))],
        );
        let untouched = std::fs::read_dir(&target).map(|d| d.count()).unwrap_or(1) == 0;
        let _ = std::fs::remove_dir(dir.join("results"));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&target);
        assert_eq!(code, 3, "{out}");
        assert!(out.contains("already exists"), "{out}");
        assert!(untouched, "the junction target was written");
    }

    /// SG1-09 (elevated part): a protected folder is created with Administrators as owner and the exact
    /// DACL, and a pre-created folder at the same path is refused.
    #[test]
    fn v9_protected_folders_are_owned_by_administrators() {
        let dir = scratch("protected");
        let path = dir.join("probe");
        let body = "$p = New-PerfyProtectedFolder -Path $env:PERFY_PATH -Sddl 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)'; \
                    $acl = Get-Acl -LiteralPath $p; \
                    if ($acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -ne 'S-1-5-32-544') { throw 'owner' }; \
                    if ($acl.GetSecurityDescriptorSddlForm('Access') -cne 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)') { throw 'dacl' }; \
                    try { $null = New-PerfyProtectedFolder -Path $env:PERFY_PATH -Sddl 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)'; throw 'reused' } \
                    catch { if (-not $_.Exception.Message.Contains('already exists')) { throw } }";
        let (code, out) = module_call(body, &[("PERFY_PATH", path.to_str().expect("UTF-8"))]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 0, "{out}");
    }

    /// SG1-02: the staging folder this run uses is owned by Administrators with the exact protected DACL.
    #[test]
    fn v9_staging_folder_is_admin_only() {
        let staging = staging();
        assert!(reader_sid().starts_with("S-1-5-21-"));
        let (code, out) = module_call(
            "Assert-PerfyStaging -Staging $env:PERFY_STAGING -ReaderSid $env:PERFY_READER_SID",
            &[],
        );
        assert_eq!(code, 0, "{}: {out}", staging.display());
    }

    #[test]
    fn user_base64_matches_rfc_4648() {
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b""), "");
    }

    /// The module text of this commit, compiled in: the `user_*` tests never read the repository at run
    /// time. It is the working-tree file (line endings as checked out), not byte-identical to the bundle
    /// copy; the `user_*` tests run non-elevated only, and the staged runner skips them (M0b5B-F02).
    const MODULE: &[u8] = include_bytes!("../../../scripts/admin/PerfyAdmin.psm1");

    /// A folder under TEMP named like a staging folder, holding a copy of `MODULE`; removed on drop.
    struct FakeStaging {
        root: PathBuf,
        staging: PathBuf,
        module: PathBuf,
    }

    impl FakeStaging {
        fn new(label: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("perfy-user-{label}-{}", std::process::id()));
            let staging = root.join("PerfyAdmin-20261004T093058Z-0127b927");
            std::fs::create_dir_all(staging.join("bundle"))
                .expect("create the fake staging folder");
            let module = staging.join("bundle").join("PerfyAdmin.psm1");
            std::fs::write(&module, MODULE).expect("write the module copy");
            Self {
                root,
                staging,
                module,
            }
        }
    }

    impl Drop for FakeStaging {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const STAGING_CHECK: &str =
        "Assert-PerfyStaging -Staging $env:PERFY_STAGING -ReaderSid $env:PERFY_READER_SID";

    /// BC-62 (staged run of 2026-10-04): with the runner's variables only, the staging check resolves the
    /// ProgramData folder and refuses a staging-named folder elsewhere for that reason, instead of failing
    /// on `GetFullPath` with an empty ProgramData default.
    #[test]
    fn user_staging_check_resolves_program_data_in_the_runner_environment() {
        let fake = FakeStaging::new("resolve");
        let (code, out) = module_call_with(
            &fake.module,
            STAGING_CHECK,
            &[
                ("PERFY_STAGING", fake.staging.to_str().expect("UTF-8")),
                ("PERFY_READER_SID", "S-1-5-21-1-2-3-1001"),
            ],
            &[],
        );
        assert_eq!(code, 3, "{out}");
        assert!(out.contains("not directly under ProgramData"), "{out}");
    }

    /// BC-62: without SystemDrive the ProgramData known folder is empty; the module says so.
    #[test]
    fn user_staging_check_names_a_missing_program_data_folder() {
        let fake = FakeStaging::new("nodrive");
        let (code, out) = module_call_with(
            &fake.module,
            STAGING_CHECK,
            &[
                ("PERFY_STAGING", fake.staging.to_str().expect("UTF-8")),
                ("PERFY_READER_SID", "S-1-5-21-1-2-3-1001"),
            ],
            &["SystemDrive"],
        );
        assert_eq!(code, 3, "{out}");
        assert!(
            out.contains("known folder ProgramData is not available"),
            "{out}"
        );
    }

    /// The command starts from a cleared environment: a variable of the caller's session never reaches the
    /// module, so the gate and the staged run see the same variables.
    #[test]
    fn user_module_command_passes_only_the_listed_variables() {
        let fake = FakeStaging::new("env");
        let cmd = module_command(&fake.module, "$null", &[("PERFY_X", "x")], &["TMP"]);
        let mut names: Vec<String> = cmd
            .get_envs()
            .filter(|(_, v)| v.is_some())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        names.sort();
        let mut expected: Vec<String> = CHILD_VARIABLES
            .iter()
            .filter(|n| **n != "TMP" && std::env::var_os(n).is_some())
            .map(|n| (*n).to_owned())
            .chain(["PERFY_MODULE".to_owned(), "PERFY_X".to_owned()])
            .collect();
        expected.sort();
        assert_eq!(names, expected);
        let (code, out) = module_call_with(
            &fake.module,
            "if ($env:USERNAME -or $env:ProgramData) { throw 'session variable' }",
            &[],
            &[],
        );
        assert_eq!(code, 0, "{out}");
    }

    /// The CPU vendor string (CPUID leaf 0, an unprivileged instruction): `AuthenticAMD`, `GenuineIntel`, ...
    fn cpu_vendor() -> String {
        let leaf = std::arch::x86_64::__cpuid(0);
        let mut v = Vec::with_capacity(12);
        for r in [leaf.ebx, leaf.edx, leaf.ecx] {
            v.extend_from_slice(&r.to_le_bytes());
        }
        String::from_utf8_lossy(&v).into_owned()
    }

    #[test]
    fn user_the_cpu_vendor_is_twelve_characters() {
        let v = cpu_vendor();
        assert_eq!(v.len(), 12, "{v}");
        assert!(v.bytes().all(|b| b.is_ascii_alphanumeric()), "{v}");
    }

    /// The staged steps whose batch may run the `pawnio_*` tests (N3F-F03, defence in depth behind the runner's
    /// allow-list): none yet. The CP.2 batch step adds its own name once it exists, so no text names a step that
    /// does not (BC-2400).
    const PAWNIO_TEST_STEPS: [&str; 0] = [];

    /// The step of this staged run: the `step: ` line of `<staging>\bundle\STAGE.txt` (`cargo xtask stage`).
    fn staged_step() -> Option<String> {
        let manifest = std::fs::read_to_string(staging().join("bundle").join("STAGE.txt")).ok()?;
        manifest
            .lines()
            .find_map(|l| l.strip_prefix("step: "))
            .map(|s| s.trim().to_owned())
    }

    /// cpu-support.md §8.2 and §9.2 (CS-B6; compiled by every gate, run only in a staged PawnIO batch after the
    /// CP.2 gate): the staged broker's PawnIO helper on this machine's real CPU. The staged runner selects the
    /// `v9_*` tests only (N3F-F03), so only a PawnIO batch can select this one; it also refuses to start the broker
    /// unless the staged step is one of `PAWNIO_TEST_STEPS` (N3B-F01, N3F-F03).
    /// While IntelMSR has no pin, no Intel board group is ever printed, and the devices line has an IntelMSR part
    /// only on `GenuineIntel`, where it reads `msr=none`; on `AuthenticAMD` the line is the M9 one. Needs the staged
    /// PawnIO batch layout
    /// (`payload\perfy-broker.exe` with the pinned modules in `payload\pawnio\`).
    #[test]
    fn pawnio_intel_msr_is_never_loaded_without_its_pin() {
        let step = staged_step();
        assert!(
            step.as_deref()
                .is_some_and(|s| PAWNIO_TEST_STEPS.contains(&s)),
            "not a PawnIO batch (staged step {step:?}): the broker is not started"
        );
        let payload = staging().join("bundle").join("payload");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("the clock is after 1970")
            .as_nanos();
        let pipe = format!(
            "perfy-dev-{}-{:016x}",
            std::process::id(),
            nanos % (1u128 << 64)
        );
        let out = Command::new(payload.join("perfy-broker.exe"))
            .args([
                "--console",
                "--pipe",
                &pipe,
                "--pawnio-dir",
                r"C:\Program Files\PawnIO",
                // The console broker uses the production timings: its first start waits for 10 s of unchanged
                // services, up to the 30 s cap (DEC-259), before the helper prints its devices line.
                "--duration-s",
                "60",
            ])
            .current_dir(staging())
            .output()
            .expect("the staged broker runs");
        let text = String::from_utf8_lossy(&out.stdout);
        let devices = text
            .lines()
            .find(|l| l.starts_with("pawnio: Starting devices "))
            .unwrap_or_else(|| panic!("no devices line:\n{text}"));
        let intel = cpu_vendor() == "GenuineIntel";
        assert_eq!(devices.contains(" msr="), intel, "{devices}");
        if intel {
            assert!(devices.ends_with(" msr=none"), "{devices}");
        }
        assert!(
            !text.lines().any(|l| l.starts_with("pawnio: Intel")),
            "an Intel board group without a pinned module:\n{text}"
        );
    }
}
