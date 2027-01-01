# What the installer cases of scripts\dev\sandbox-installer-cases.ps1 do as another account of the Windows Sandbox
# (docs/dev/msi-tests.md): one probe per run, its result written as JSON to -Out. It installs nothing,
# changes nothing that exists and needs no elevation; the behaviour tests run it on a PC against their own pipes.
#   -Probe Token -ProcessId <id>       the access token of a process (run as SYSTEM for a service, SG2-48): account,
#                                      integrity level, privileges and groups with their attributes
#   -Probe Open -Pipe <name>[,<name>]  opens each pipe as this account and as a low-integrity copy of its token, to
#                                      read, with no access right, and as Perfy's clients do; each result is a Windows
#                                      error code, 0 when the pipe opened (SG2-F11, item 726)
#   -Probe Squat -Pipe ... -Seconds n  creates each pipe name first and waits for clients: how many connected, the
#                                      bytes they sent, and the level at which this program could act as each
#                                      (1 identification, 2 impersonation; SG2-02, SG2-F08). <Out>.ready exists once the names are
#                                      taken; the probe ends after -Seconds, or when <Out>.stop appears
#   -Probe Join -Pipe ... -Seconds n   tries all the time to add an instance to each name, as a program would that
#                                      wants to receive one of Perfy's clients while Perfy runs: attempts and wins
#   -Probe Self                        the access token of this program itself
#   -Probe RunAs -Seconds n            starts itself as "Run as administrator" does and gives the token it got (item
#                                      735). On a PC that would ask the person for an approval, so it runs only inside
#                                      the Sandbox that sandbox-msi-tests.ps1 prepared
# Exit codes: 0 the result was written; 2 a parameter is missing, or RunAs outside that Sandbox.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Token', 'Open', 'Squat', 'Join', 'Self', 'RunAs')][string]$Probe,
    [Parameter(Mandatory)][string]$Out,
    [ValidateRange(0, 2147483647)][int]$ProcessId = 0,
    [string[]]$Pipe = @(),
    [ValidateRange(1, 600)][int]$Seconds = 30
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$inv = [System.Globalization.CultureInfo]::InvariantCulture
# Through -File, a list arrives as one comma-separated string.
$Pipe = @($Pipe | ForEach-Object { $_ -split ',' } | Where-Object { $_ -ne '' })
if (($Probe -ceq 'RunAs') -and -not (Test-Path -LiteralPath 'C:\PerfyIn\perfy-sandbox-run.txt' -PathType Leaf)) { Write-Output '-Probe RunAs runs only inside the prepared Windows Sandbox'; exit 2 }
if (($Probe -ceq 'Token') -and ($ProcessId -eq 0)) { Write-Output '-Probe Token needs -ProcessId'; exit 2 }
if ((@('Open', 'Squat', 'Join') -ccontains $Probe) -and ($Pipe.Count -eq 0)) { Write-Output ('-Probe ' + $Probe + ' needs -Pipe'); exit 2 }

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Threading;

namespace PerfyProbe {
    public static class Native {
        [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr OpenProcess(uint access, bool inherit, int id);
        [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
        [DllImport("kernel32.dll")] static extern IntPtr GetCurrentThread();
        [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
        [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr sa, uint disposition, uint flags, IntPtr template);
        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern IntPtr CreateNamedPipeW(string name, uint open, uint mode, uint max, uint outSize, uint inSize, uint timeout, ref SecurityAttributes sa);
        [DllImport("kernel32.dll", SetLastError = true)] static extern bool ConnectNamedPipe(IntPtr pipe, IntPtr overlapped);
        [DllImport("kernel32.dll", SetLastError = true)] static extern bool DisconnectNamedPipe(IntPtr pipe);
        [DllImport("kernel32.dll", SetLastError = true)] static extern bool GetNamedPipeClientProcessId(IntPtr pipe, out uint id);
        [DllImport("kernel32.dll", SetLastError = true)] static extern bool PeekNamedPipe(IntPtr pipe, IntPtr buffer, uint size, IntPtr read, out uint available, IntPtr left);
        [DllImport("kernel32.dll", SetLastError = true)] static extern bool ReadFile(IntPtr file, byte[] buffer, uint size, out uint read, IntPtr overlapped);
        [DllImport("advapi32.dll", SetLastError = true)] static extern bool ImpersonateNamedPipeClient(IntPtr pipe);
        [DllImport("advapi32.dll", SetLastError = true)] static extern bool RevertToSelf();
        [DllImport("advapi32.dll", SetLastError = true)] static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
        [DllImport("advapi32.dll", SetLastError = true)] static extern bool OpenThreadToken(IntPtr thread, uint access, bool self, out IntPtr token);
        [DllImport("advapi32.dll", SetLastError = true)] static extern bool DuplicateTokenEx(IntPtr token, uint access, IntPtr sa, int level, int type, out IntPtr copy);
        [DllImport("advapi32.dll", SetLastError = true)] static extern bool SetThreadToken(IntPtr thread, IntPtr token);
        [DllImport("advapi32.dll", SetLastError = true)] static extern bool GetTokenInformation(IntPtr token, int cls, IntPtr buffer, int size, out int needed);
        [DllImport("advapi32.dll", SetLastError = true)] static extern bool SetTokenInformation(IntPtr token, int cls, ref SidAndAttributes label, int size);
        [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool ConvertStringSidToSidW(string sid, out IntPtr p);
        [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool LookupPrivilegeNameW(string system, ref long luid, System.Text.StringBuilder name, ref int size);
        [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern bool ConvertStringSecurityDescriptorToSecurityDescriptorW(string sddl, uint revision, out IntPtr sd, IntPtr size);
        [StructLayout(LayoutKind.Sequential)] struct SidAndAttributes { public IntPtr Sid; public uint Attributes; }
        [StructLayout(LayoutKind.Sequential)] struct SecurityAttributes { public int Size; public IntPtr Descriptor; public int Inherit; }

        static IntPtr Query(IntPtr token, int cls) {
            int needed;
            GetTokenInformation(token, cls, IntPtr.Zero, 0, out needed);
            IntPtr buffer = Marshal.AllocHGlobal(Math.Max(needed, 64));
            if (!GetTokenInformation(token, cls, buffer, Math.Max(needed, 64), out needed)) {
                int error = Marshal.GetLastWin32Error();
                Marshal.FreeHGlobal(buffer);
                throw new Win32Exception(error, "GetTokenInformation " + cls + " failed: " + error);
            }
            return buffer;
        }
        static string SidAt(IntPtr p) { return new SecurityIdentifier(Marshal.ReadIntPtr(p)).Value; }

        // "user <SID>", "integrity <SID>", "privilege <name> <attributes>", "group <SID> <attributes>", "restricted <n>".
        public static string[] Token(int id) {
            IntPtr process = OpenProcess(0x1000, false, id);
            if (process == IntPtr.Zero) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
            IntPtr token;
            try { if (!OpenProcessToken(process, 0x0008, out token)) { throw new Win32Exception(Marshal.GetLastWin32Error()); } }
            finally { CloseHandle(process); }
            var lines = new List<string>();
            try {
                IntPtr b = Query(token, 1);
                lines.Add("user " + SidAt(b)); Marshal.FreeHGlobal(b);
                b = Query(token, 25);
                lines.Add("integrity " + SidAt(b)); Marshal.FreeHGlobal(b);
                b = Query(token, 3);
                int count = Marshal.ReadInt32(b);
                for (int i = 0; i < count; i++) {
                    long luid = Marshal.ReadInt64(b, 4 + 12 * i);
                    var name = new System.Text.StringBuilder(128); int size = 128;
                    if (!LookupPrivilegeNameW(null, ref luid, name, ref size)) { name.Append("unknown"); }
                    lines.Add("privilege " + name + " 0x" + Marshal.ReadInt32(b, 4 + 12 * i + 8).ToString("x"));
                }
                Marshal.FreeHGlobal(b);
                b = Query(token, 2);
                count = Marshal.ReadInt32(b);
                for (int i = 0; i < count; i++) {
                    IntPtr entry = new IntPtr(b.ToInt64() + IntPtr.Size + 2 * IntPtr.Size * i);
                    lines.Add("group " + SidAt(entry) + " 0x" + Marshal.ReadInt32(entry, IntPtr.Size).ToString("x"));
                }
                Marshal.FreeHGlobal(b);
                b = Query(token, 11);
                lines.Add("restricted " + Marshal.ReadInt32(b)); Marshal.FreeHGlobal(b);
            }
            finally { CloseHandle(token); }
            return lines.ToArray();
        }

        // Opens the pipe with the caller's own token, or with a low-integrity impersonation copy of it: 0 or the error.
        public static int Open(string pipe, uint access, bool low) {
            IntPtr copy = IntPtr.Zero;
            if (low) {
                IntPtr own;
                if (!OpenProcessToken(GetCurrentProcess(), 0x000A, out own)) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
                try { if (!DuplicateTokenEx(own, 0x02000000, IntPtr.Zero, 2, 2, out copy)) { throw new Win32Exception(Marshal.GetLastWin32Error()); } }
                finally { CloseHandle(own); }
                var label = new SidAndAttributes();
                label.Attributes = 0x20;
                if (!ConvertStringSidToSidW("S-1-16-4096", out label.Sid)) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
                bool set = SetTokenInformation(copy, 25, ref label, Marshal.SizeOf(typeof(SidAndAttributes)) + 12);
                int error = Marshal.GetLastWin32Error();
                LocalFree(label.Sid);
                if (!set) { CloseHandle(copy); throw new Win32Exception(error); }
                if (!SetThreadToken(IntPtr.Zero, copy)) { error = Marshal.GetLastWin32Error(); CloseHandle(copy); throw new Win32Exception(error); }
            }
            try {
                for (int attempt = 0; ; attempt++) {
                    // SECURITY_SQOS_PRESENT with identification, as Perfy's clients.
                    IntPtr h = CreateFileW("\\\\.\\pipe\\" + pipe, access, 0, IntPtr.Zero, 3, 0x00110000, IntPtr.Zero);
                    int error = Marshal.GetLastWin32Error();
                    if (h != new IntPtr(-1)) { CloseHandle(h); return 0; }
                    if (error != 231 || attempt >= 40) { return error; }
                    Thread.Sleep(50);
                }
            }
            finally { if (low) { SetThreadToken(IntPtr.Zero, IntPtr.Zero); CloseHandle(copy); } }
        }

        static IntPtr Create(string pipe, string sddl, uint flags, out int error) {
            var sa = new SecurityAttributes();
            sa.Size = Marshal.SizeOf(typeof(SecurityAttributes));
            if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 1, out sa.Descriptor, IntPtr.Zero)) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
            try {
                IntPtr h = CreateNamedPipeW("\\\\.\\pipe\\" + pipe, 3 | flags, 0, 255, 65536, 65536, 0, ref sa);
                error = h == new IntPtr(-1) ? Marshal.GetLastWin32Error() : 0;
                return h;
            }
            finally { LocalFree(sa.Descriptor); }
        }

        // One client seen by the squatter: "<pipe> client <process id> level <n or error> bytes <n>".
        public static readonly List<string> Clients = new List<string>();

        static string Level(IntPtr h) {
            if (!ImpersonateNamedPipeClient(h)) { return "error " + Marshal.GetLastWin32Error(); }
            IntPtr token;
            bool opened = OpenThreadToken(GetCurrentThread(), 0x0008, true, out token);
            int error = Marshal.GetLastWin32Error();
            RevertToSelf();
            if (!opened) { return "error " + error; }
            try { IntPtr b = Query(token, 9); int level = Marshal.ReadInt32(b); Marshal.FreeHGlobal(b); return level.ToString(); }
            finally { CloseHandle(token); }
        }

        static void Serve(string pipe, IntPtr h) {
            while (true) {
                if (!ConnectNamedPipe(h, IntPtr.Zero)) {
                    int error = Marshal.GetLastWin32Error();
                    if (error == 232) { DisconnectNamedPipe(h); continue; }
                    if (error != 535) { lock (Clients) { Clients.Add(pipe + " stopped: error " + error); } return; }
                }
                uint id = 0;
                GetNamedPipeClientProcessId(h, out id);
                string level = Level(h);
                // What the client sends until it leaves, for 5 s at most.
                long total = 0;
                var buffer = new byte[65536];
                for (int i = 0; i < 250; i++) {
                    uint available;
                    if (!PeekNamedPipe(h, IntPtr.Zero, 0, IntPtr.Zero, out available, IntPtr.Zero)) { break; }
                    uint read;
                    if (available > 0) { if (!ReadFile(h, buffer, (uint)buffer.Length, out read, IntPtr.Zero)) { break; } total += read; }
                    else { Thread.Sleep(20); }
                }
                // Windows refuses to impersonate some clients before a byte was read; asked again after the wait.
                if (level.StartsWith("error", StringComparison.Ordinal)) { level = Level(h); }
                lock (Clients) { Clients.Add(pipe + " client " + id + " level " + level + " bytes " + total); }
                DisconnectNamedPipe(h);
            }
        }

        // Takes the name first (FILE_FLAG_FIRST_PIPE_INSTANCE) with two instances that admit every account.
        public static int Squat(string pipe) {
            int error;
            string open = "D:(A;;FA;;;WD)(A;;FA;;;AC)S:(ML;;NW;;;LW)";
            IntPtr first = Create(pipe, open, 0x00080000, out error);
            if (error != 0) { return error; }
            IntPtr second = Create(pipe, open, 0, out error);
            foreach (IntPtr h in new IntPtr[] { first, second }) {
                if (h == new IntPtr(-1)) { continue; }
                IntPtr mine = h;
                var t = new Thread(delegate() { Serve(pipe, mine); });
                t.IsBackground = true;
                t.Start();
            }
            return 0;
        }

        // Tries to add an instance to an existing name until the deadline: [attempts, wins] and each error seen.
        public static string[] Join(string pipe, int seconds) {
            var errors = new SortedDictionary<int, int>();
            int attempts = 0, wins = 0;
            DateTime end = DateTime.UtcNow.AddSeconds(seconds);
            while (DateTime.UtcNow < end) {
                int error;
                IntPtr h = Create(pipe, "D:(A;;FA;;;WD)", 0, out error);
                attempts++;
                if (error == 0) { wins++; CloseHandle(h); }
                else { int n; errors.TryGetValue(error, out n); errors[error] = n + 1; }
                Thread.Sleep(2);
            }
            var lines = new List<string>();
            lines.Add("attempts " + attempts);
            lines.Add("wins " + wins);
            foreach (var e in errors) { lines.Add("error " + e.Key + " x" + e.Value); }
            return lines.ToArray();
        }
    }
}
'@

$result = [ordered]@{
    probe    = $Probe
    account  = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    startUtc = [DateTime]::UtcNow.ToString('o', $inv)
}
try {
    switch ($Probe) {
        'Self' { $result.token = [string[]][PerfyProbe.Native]::Token($PID) }
        # A program started with Windows' "Run as administrator" (the verb of the window's Change components): its token,
        # or nothing after -Seconds when a question waits.
        'RunAs' {
            $child = $Out + '.child'
            $arguments = '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' + $PSCommandPath + '" -Probe Self -Out "' + $child + '"'
            $result.own = [string[]][PerfyProbe.Native]::Token($PID)
            $null = Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList $arguments -Verb RunAs -WindowStyle Hidden
            $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
            while (-not (Test-Path -LiteralPath $child) -and ([DateTime]::UtcNow -lt $deadline)) { Start-Sleep -Milliseconds 200 }
            Start-Sleep -Milliseconds 500
            $result.started = [string[]]$(if (Test-Path -LiteralPath $child) { ([System.IO.File]::ReadAllText($child) | ConvertFrom-Json).token } else { 'nothing' })
        }
        'Token' { $result.processId = $ProcessId; $result.token = [string[]][PerfyProbe.Native]::Token($ProcessId) }
        'Open' {
            $opens = New-Object System.Collections.ArrayList
            foreach ($name in $Pipe) {
                foreach ($low in $false, $true) {
                    # GENERIC_READ; no access right; GENERIC_READ and FILE_WRITE_DATA, as Perfy's clients.
                    foreach ($access in @(@('read', [uint32]2147483648), @('none', [uint32]0), @('client', [uint32]2147483650))) {
                        $code = [PerfyProbe.Native]::Open($name, $access[1], $low)
                        $null = $opens.Add([ordered]@{ pipe = $name; integrity = $(if ($low) { 'low' } else { 'own' }); access = $access[0]; error = $code })
                    }
                }
            }
            $result.opens = [object[]]$opens
        }
        'Squat' {
            $result.token = [string[]][PerfyProbe.Native]::Token($PID)
            $result.taken = [ordered]@{}
            foreach ($name in $Pipe) { $result.taken[$name] = [PerfyProbe.Native]::Squat($name) }
            [System.IO.File]::WriteAllText(($Out + '.ready'), 'ready')
            $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
            while (([DateTime]::UtcNow -lt $deadline) -and -not (Test-Path -LiteralPath ($Out + '.stop'))) { Start-Sleep -Milliseconds 200 }
            $result.clients = [string[]][PerfyProbe.Native]::Clients.ToArray()
        }
        'Join' {
            [System.IO.File]::WriteAllText(($Out + '.ready'), 'ready')
            $result.joins = [ordered]@{}
            # The names one after the other, each for an equal part of the time.
            foreach ($name in $Pipe) { $result.joins[$name] = [string[]][PerfyProbe.Native]::Join($name, [int][Math]::Max(1, [Math]::Floor($Seconds / $Pipe.Count))) }
        }
    }
}
catch { $result.error = $_.Exception.Message }
$result.endUtc = [DateTime]::UtcNow.ToString('o', $inv)
[System.IO.File]::WriteAllText($Out, (ConvertTo-Json -InputObject $result -Depth 5), (New-Object System.Text.UTF8Encoding($false)))
Write-Output ('written: ' + $Out)
exit 0
