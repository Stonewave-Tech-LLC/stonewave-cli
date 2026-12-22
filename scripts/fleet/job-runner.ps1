# Stonewave job runner (Windows): builds or tests a fixed commit of a listed repository when a task in Wave asks for it.
# No language model is involved. Guide: docs/job-runner.md
#
# A job is a task assigned to this computer's agent whose title is exactly:
#     job build <repository> <full 40-character commit id>
#     job test <repository> <full 40-character commit id>
# Repositories and commands come from the local config file only. Nothing else written in Wave ever becomes a command.
# Stop it with Ctrl+C or by closing the window: what it started ends with it.
[CmdletBinding()]
param(
    [string]$ConfigPath = (Join-Path $env:LOCALAPPDATA 'wave\job-runner\config.json'),
    # one look at the tasks, at most one job, then exit (tests, a first try)
    [switch]$Once,
    # who else may give jobs: member or agent ids from Wave; saved to the config file
    [string[]]$Allow = @(),
    # add a private repository, as owner/name: makes a read-only key for it on this computer and shows the public half
    [string]$AddRepo = '',
    [string]$Stonewave = 'stonewave'
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

# the key of the agent is read by `stonewave agent call` from its own file; no job may get it through the environment
Remove-Item Env:WAVE_AGENT_KEY -ErrorAction SilentlyContinue
$env:GIT_TERMINAL_PROMPT = '0'
# a transfer that stands still ends
$env:GIT_HTTP_LOW_SPEED_LIMIT = '1000'
$env:GIT_HTTP_LOW_SPEED_TIME = '60'
# Wave's answers are read with this: any JSON the server sends, also keys that ConvertFrom-Json refuses
Add-Type -AssemblyName System.Web.Extensions
$Json = New-Object System.Web.Script.Serialization.JavaScriptSerializer
$Json.MaxJsonLength = [int]::MaxValue
$Utf8 = New-Object System.Text.UTF8Encoding($false)
# what cmd and other Windows programs print is then UTF-8 too, on every language of Windows
try { [Console]::OutputEncoding = $Utf8 } catch { }

$ConfigPath = [IO.Path]::GetFullPath($ConfigPath)
$WorkDir = Split-Path -Parent $ConfigPath
$JobsDir = Join-Path $WorkDir 'jobs'
$TitlePattern = '^job (build|test) ([A-Za-z0-9][A-Za-z0-9._-]{0,63}) ([0-9a-f]{40})\z'
$Ignored = @{}
# GitHub's public host key (from https://api.github.com/meta): a fetch with a key talks to nobody else
$GitHubHostKey = 'github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl'

function Write-Log([string]$Text) {
    Write-Host ('{0}  {1}' -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $Text)
}

function Get-Field($Object, [string]$Name) {
    if ($null -eq $Object) { return $null }
    if ($Object -is [System.Collections.Generic.Dictionary[string, object]]) {
        if ($Object.ContainsKey($Name)) { return $Object[$Name] }
        return $null
    }
    $p = $Object.PSObject.Properties[$Name]
    if ($null -eq $p) { return $null }
    $p.Value
}

# ---- config

function Get-Setting([string]$Name, $Default) {
    $v = Get-Field $Config $Name
    if ($null -eq $v -or "$v" -eq '') { $Default } else { $v }
}

function Save-Config($Value) {
    New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
    [IO.File]::WriteAllText($ConfigPath, (($Value | ConvertTo-Json -Depth 8) + "`n"), $Utf8)
}

function Read-Config {
    if (-not (Test-Path -LiteralPath $ConfigPath)) {
        Save-Config ([ordered]@{
                agent           = ''
                allow           = @()
                poll_seconds    = 30
                timeout_minutes = 60
                max_gb          = 30
                repos           = [ordered]@{ 'stonewave-cli' = [ordered]@{ url = 'https://github.com/Stonewave-Tech-LLC/stonewave-cli.git' } }
                jobs            = [ordered]@{ build = @('cargo', 'build', '--workspace', '--locked'); test = @('cargo', 'test', '--workspace', '--locked') }
            })
        Write-Log "wrote a new config file: $ConfigPath"
    }
    [IO.File]::ReadAllText($ConfigPath) | ConvertFrom-Json
}

# ---- what Windows has to do for us: a job object around each run, and who is using the computer

$Native = @'
using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

namespace StonewaveRunner {
    // everything a run starts is in one Windows job object: it ends with the run, and with the runner
    public sealed class Job : IDisposable {
        [StructLayout(LayoutKind.Sequential)] struct Basic { public long ProcessTime, JobTime; public uint Flags; public UIntPtr MinSet, MaxSet; public uint Active; public UIntPtr Affinity; public uint Priority, Scheduling; }
        [StructLayout(LayoutKind.Sequential)] struct Counters { public ulong A, B, C, D, E, F; }
        [StructLayout(LayoutKind.Sequential)] struct Extended { public Basic Basic; public Counters Io; public UIntPtr ProcessMemory, JobMemory, PeakProcess, PeakJob; }
        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct StartupInfo { public int Size; public string Reserved, Desktop, Title; public int X, Y, Width, Height, CharsX, CharsY, Fill, Flags; public short Show, Reserved2; public IntPtr Reserved3, Input, Output, Error; }
        [StructLayout(LayoutKind.Sequential)] struct ProcessInfo { public IntPtr Process, Thread; public int ProcessId, ThreadId; }
        [StructLayout(LayoutKind.Sequential)] struct Security { public int Size; public IntPtr Descriptor; public int Inherit; }
        [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr CreateJobObjectW(IntPtr security, IntPtr name);
        [DllImport("kernel32.dll", SetLastError = true)] static extern bool SetInformationJobObject(IntPtr job, int kind, ref Extended info, int size);
        [DllImport("kernel32.dll", SetLastError = true)] static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
        [DllImport("kernel32.dll", SetLastError = true)] static extern bool TerminateJobObject(IntPtr job, uint code);
        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool CreateProcessW(string application, StringBuilder command, IntPtr pa, IntPtr ta, bool inherit, uint flags, IntPtr environment, string directory, ref StartupInfo startup, out ProcessInfo info);
        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern IntPtr CreateFileW(string name, uint access, uint share, ref Security security, uint creation, uint attributes, IntPtr template);
        [DllImport("kernel32.dll", SetLastError = true)] static extern uint ResumeThread(IntPtr thread);
        [DllImport("kernel32.dll", SetLastError = true)] static extern bool TerminateProcess(IntPtr process, uint code);
        [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
        [DllImport("kernel32.dll")] static extern bool GetExitCodeProcess(IntPtr process, out uint code);
        [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
        [StructLayout(LayoutKind.Sequential)] struct Accounting { public long User, Kernel, PeriodUser, PeriodKernel; public uint Faults, Processes, Active, Terminated; }
        [DllImport("kernel32.dll", SetLastError = true)] static extern bool QueryInformationJobObject(IntPtr job, int kind, out Accounting info, int size, IntPtr length);

        IntPtr job, process;
        uint priority;

        public Job(uint priorityClass) {
            job = CreateJobObjectW(IntPtr.Zero, IntPtr.Zero);
            if (job == IntPtr.Zero) throw new Win32Exception();
            Limit(priorityClass);
        }
        void Limit(uint priorityClass) {
            var info = new Extended();
            info.Basic.Flags = 0x2000 | 0x20;   // kill on close, priority class
            info.Basic.Priority = priorityClass;
            if (!SetInformationJobObject(job, 9, ref info, Marshal.SizeOf(typeof(Extended)))) throw new Win32Exception();
            priority = priorityClass;
        }
        public void SetPriority(uint priorityClass) { if (priorityClass != priority) Limit(priorityClass); }

        public void Start(string command, string directory, string logFile) {
            var inherit = new Security(); inherit.Size = Marshal.SizeOf(typeof(Security)); inherit.Inherit = 1;
            IntPtr log = CreateFileW(logFile, 0x00100004, 3, ref inherit, 2, 0x80, IntPtr.Zero);   // append only, new file
            IntPtr nul = CreateFileW("NUL", 0x80000000, 3, ref inherit, 3, 0x80, IntPtr.Zero);
            try {
                if (log == new IntPtr(-1) || nul == new IntPtr(-1)) throw new Win32Exception();
                var startup = new StartupInfo(); startup.Size = Marshal.SizeOf(typeof(StartupInfo));
                startup.Flags = 0x100; startup.Input = nul; startup.Output = log; startup.Error = log;
                ProcessInfo info;
                // suspended until it is in the job, so that nothing it starts can be outside; a process group of its own, so that
                // Ctrl+C reaches the runner alone, which then ends the job and says so
                if (!CreateProcessW(null, new StringBuilder(command), IntPtr.Zero, IntPtr.Zero, true, 0x4 | 0x200, IntPtr.Zero, directory, ref startup, out info)) throw new Win32Exception();
                process = info.Process;
                if (!AssignProcessToJobObject(job, process)) { var e = new Win32Exception(); TerminateProcess(process, 1); CloseHandle(info.Thread); throw e; }
                ResumeThread(info.Thread);
                CloseHandle(info.Thread);
            } finally { CloseHandle(log); CloseHandle(nul); }
        }
        public bool Wait(int milliseconds) { return WaitForSingleObject(process, (uint)milliseconds) == 0; }
        public long ExitCode { get { uint c; GetExitCodeProcess(process, out c); return unchecked((int)c); } }
        // ends everything in the job and waits until it is gone, so that its files are free again
        public void Kill() {
            TerminateJobObject(job, 1);
            Accounting a;
            for (int i = 0; i < 300 && QueryInformationJobObject(job, 1, out a, Marshal.SizeOf(typeof(Accounting)), IntPtr.Zero) && a.Active > 0; i++)
                System.Threading.Thread.Sleep(100);
        }
        public void Dispose() {
            if (job != IntPtr.Zero) { Kill(); CloseHandle(job); job = IntPtr.Zero; }
            if (process != IntPtr.Zero) { CloseHandle(process); process = IntPtr.Zero; }
        }
    }

    public static class Machine {
        [StructLayout(LayoutKind.Sequential)] struct Power { public byte Line, Battery, Percent, Saver; public int Life, FullLife; }
        [StructLayout(LayoutKind.Sequential)] struct Input { public uint Size, Tick; }
        [DllImport("kernel32.dll")] static extern bool GetSystemPowerStatus(out Power status);
        [DllImport("kernel32.dll")] static extern uint WTSGetActiveConsoleSessionId();
        [DllImport("kernel32.dll")] static extern uint SetThreadExecutionState(uint state);
        [DllImport("user32.dll")] static extern bool GetLastInputInfo(ref Input info);

        public static bool OnBattery() { Power p; return GetSystemPowerStatus(out p) && p.Line == 0; }
        // another account is in front, or somebody typed or moved the mouse here in the last five minutes
        public static bool InUse() {
            if (WTSGetActiveConsoleSessionId() != (uint)System.Diagnostics.Process.GetCurrentProcess().SessionId) return true;
            var i = new Input(); i.Size = (uint)Marshal.SizeOf(typeof(Input));
            return GetLastInputInfo(ref i) && unchecked((uint)Environment.TickCount - i.Tick) < 300000;
        }
        public static void StayAwake(bool on) { SetThreadExecutionState(on ? 0x80000001u : 0x80000000u); }

        // bytes under a folder; links to other places are not followed
        public static long FolderSize(string path) {
            long sum = 0;
            try {
                foreach (var e in new DirectoryInfo(path).EnumerateFileSystemInfos()) {
                    try {
                        if ((e.Attributes & FileAttributes.ReparsePoint) != 0) continue;
                        var f = e as FileInfo;
                        sum += f != null ? f.Length : FolderSize(e.FullName);
                    } catch (Exception) { }
                }
            } catch (Exception) { }
            return sum;
        }
    }
}
'@
if (-not ('StonewaveRunner.Job' -as [type])) { Add-Type -TypeDefinition $Native -Language CSharp }

# ---- programs

# one argument, quoted the way Windows programs take their command line apart
function ConvertTo-Argument([string]$Value) {
    if ($Value -ne '' -and $Value -notmatch '[\s"]') { return $Value }
    $s = [regex]::Replace($Value, '(\\*)"', '$1$1\"')
    $s = [regex]::Replace($s, '(\\+)\z', '$1$1')
    '"' + $s + '"'
}

function Join-Arguments([string[]]$Values) {
    (@($Values) | ForEach-Object { ConvertTo-Argument $_ }) -join ' '
}

# a call of our own whose answer we read (never the job)
function Invoke-Program([string]$File, [string[]]$Arguments, [int]$Seconds = 900) {
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $File
    $info.Arguments = Join-Arguments $Arguments
    $info.UseShellExecute = $false
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = $Utf8
    $info.StandardErrorEncoding = $Utf8
    $p = [System.Diagnostics.Process]::Start($info)
    $p.StandardInput.Close()
    $out = $p.StandardOutput.ReadToEndAsync()
    $err = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit($Seconds * 1000)) {
        $p.Kill()
        throw "$File did not finish within $Seconds s"
    }
    New-Object PSObject -Property @{ Code = $p.ExitCode; Out = $out.Result; Err = $err.Result }
}

function Invoke-Wave([string]$Tool, $Arguments) {
    $argv = @('agent', 'call')
    if (Get-Field $Config 'agent') { $argv += @('--agent', $Config.agent) }
    $argv += @($Tool, (ConvertTo-Json $Arguments -Depth 6 -Compress))
    $r = Invoke-Program $Stonewave $argv 120
    if ($r.Code -ne 0) { throw ("Wave refused {0}: {1} {2}" -f $Tool, $r.Out.Trim(), $r.Err.Trim()) }
    # notes may come first; the data is the last line, one JSON value
    $last = @($r.Out -split "`n" | Where-Object { $_.Trim() }) | Select-Object -Last 1
    $Json.DeserializeObject($last)
}

# the runner's own git calls read no settings of this account (a job runs as it and could change them), never a replaced object,
# and never ask for a password
function Invoke-Git([string[]]$Arguments) {
    $before = @($env:GIT_CONFIG_GLOBAL, $env:GIT_NO_REPLACE_OBJECTS)
    $env:GIT_CONFIG_GLOBAL = 'NUL'
    $env:GIT_NO_REPLACE_OBJECTS = '1'
    try { $r = Invoke-Program 'git' (@('-c', 'credential.helper=') + $Arguments) }
    finally { $env:GIT_CONFIG_GLOBAL = $before[0]; $env:GIT_NO_REPLACE_OBJECTS = $before[1] }
    if ($r.Code -ne 0) { throw ("git failed: {0}" -f $r.Err.Trim()) }
    $r.Out
}

# ---- who may ask, and what

# Wave hands text of agents and outside sources over between two marker lines
function Get-PlainTitle([string]$Title) {
    $lines = @($Title -split "`r?`n")
    if ($lines.Count -ge 3 -and ($lines[0].StartsWith('[OUTSIDE TEXT') -or $lines[0].StartsWith('[TEXT BY AGENT')) -and
        ($lines[-1] -eq '[END OF OUTSIDE TEXT]' -or $lines[-1] -eq '[END OF AGENT TEXT]')) {
        $lines = @($lines[1..($lines.Count - 2)])
    }
    ($lines -join "`n").Trim()
}

# the ids come from Wave's server, never from a name or from the text
function Test-Allowed($Task) {
    $allowed = @($Config.allow)
    $by = Get-Field (Get-Field $Task 'requester') 'id'
    if (-not $by -or $allowed -notcontains $by) { return $false }
    # whoever wrote the title last has to be allowed too (empty: a person)
    $writer = Get-Field $Task 'text_agent_id'
    (-not $writer) -or ($allowed -contains $writer)
}

# first start: ask the person at the keyboard who may give jobs
function Select-Allowed {
    $choices = @()
    foreach ($m in @(Get-Field (Invoke-Wave 'members' @{}) 'items')) {
        if ((Get-Field $m 'status') -ne 'left') { $choices += , @((Get-Field $m 'id'), ('{0} (person)' -f (Get-Field $m 'display_name'))) }
    }
    foreach ($a in @(Get-Field (Invoke-Wave 'agents' @{}) 'items')) {
        $label = Get-Field $a 'label'
        if (-not $label) { $label = Get-Field $a 'name' }
        $choices += , @((Get-Field $a 'id'), ('{0} (agent)' -f $label))
    }
    Write-Host ''
    Write-Host 'Who may give this computer jobs? Only tasks created by them are run.'
    for ($i = 0; $i -lt $choices.Count; $i++) {
        Write-Host (' {0,3}  {1}' -f ($i + 1), ($choices[$i][1] -replace '\p{C}', ''))
    }
    $answer = Read-Host 'Numbers, separated by commas'
    $picked = @()
    foreach ($part in ($answer -split ',')) {
        $n = 0
        if ([int]::TryParse($part.Trim(), [ref]$n) -and $n -ge 1 -and $n -le $choices.Count) { $picked += $choices[$n - 1][0] }
    }
    $picked
}

# one read-only key per private repository, made here; only the public half ever leaves this computer
function Add-PrivateRepo([string]$Spec) {
    $m = [regex]::Match($Spec, '^([A-Za-z0-9][A-Za-z0-9-]*)/([A-Za-z0-9][A-Za-z0-9._-]{0,63})\z')
    if (-not $m.Success) { Write-Error 'use -AddRepo owner/name' }
    $owner = $m.Groups[1].Value
    $name = $m.Groups[2].Value
    $keys = Join-Path $WorkDir 'keys'
    New-Item -ItemType Directory -Force -Path $keys | Out-Null
    $key = Join-Path $keys $name
    $url = "ssh://git@github.com/$owner/$name.git"
    $old = Get-Field (Get-Field $Config.repos $name) 'url'
    if ($old -and $old -ne $url) { Write-Error "the name $name already stands for $old; take that entry out of the config file first" }
    if (-not (Test-Path -LiteralPath $key)) {
        $r = Invoke-Program 'ssh-keygen' @('-q', '-t', 'ed25519', '-N', '', '-C', "job-runner $name", '-f', $key) 60
        if ($r.Code -ne 0) { Write-Error "ssh-keygen failed: $($r.Err)" }
    }
    # an entry that is there keeps its own job commands
    if (-not $old) { $Config.repos | Add-Member -NotePropertyName $name -NotePropertyValue ([pscustomobject]@{ url = $url; key = $name }) }
    Save-Config $Config
    Write-Host ''
    Write-Host "Add this public key at https://github.com/$owner/$name/settings/keys/new and leave 'Allow write access' off:"
    Write-Host ''
    Write-Host ([IO.File]::ReadAllText("$key.pub").Trim())
    Write-Host ''
    Write-Host "Then tasks may name it: job test $name <commit>"
}

# ---- one job

# only characters that can travel: no terminal colours, no NUL or other control characters, no half of a character
function Format-Text([string]$Text) {
    $t = $Text -replace '\x1B\[[0-9;?]*[A-Za-z]', ''
    $t = $t -replace '\r(?!\n)', "`n"
    # no control characters, and none that turn the reading direction around
    $t = $t -replace '[\x00-\x08\x0B\x0C\x0E-\x1F\x7F-\x9F\u202A-\u202E\u2066-\u2069]', ''
    $t -replace '[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]', ''
}

# one short line of a text that the repository chose: nothing invisible, no line break
function Format-Line([string]$Text, [int]$Length = 80) {
    $t = $Text -replace '[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]', ''
    if ($t.Length -gt $Length) { $t = $t.Substring(0, $Length) + '...' }
    (Format-Text $t).Replace('@', '(at)').Replace('`', "'")
}

function Hide-Secrets([string]$Text) {
    $t = Format-Text $Text
    $t = $t -replace 'wak_[A-Za-z0-9_-]+', 'wak_***'
    $t = $t -replace '(gh[pousr]_|github_pat_)[A-Za-z0-9_]{16,}', '$1***'
    $t = $t -replace '\bsk-[A-Za-z0-9_-]{16,}', 'sk-***'
    $t = $t -replace '(?i)(bearer\s+)[A-Za-z0-9._~+/=-]{16,}', '$1***'
    $t = $t -replace '\bAKIA[0-9A-Z]{16}\b', 'AKIA***'
    $t = $t -replace '(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(-----END [A-Z ]*PRIVATE KEY-----|\z)', '*** private key ***'
    foreach ($profileDir in @($env:USERPROFILE, ($env:USERPROFILE -replace '\\', '/'))) {
        if ($profileDir) { $t = $t -replace [regex]::Escape($profileDir), '~' }
    }
    $t
}

# the last lines, short enough for a message; "@" would call somebody in a Wave room
function Get-Excerpt([string]$Text, [int]$Lines, [int]$Chars) {
    $tail = (@($Text.TrimEnd() -split "`r?`n") | Select-Object -Last $Lines) -join "`n"
    if ($tail.Length -gt $Chars) { $tail = $tail.Substring($tail.Length - $Chars) }
    (Format-Text $tail).Replace('@', '(at)').Replace('```', "'''")
}

# what cargo's test lines add up to, and which tests failed
function Get-TestSummary([string]$Text) {
    $passed = 0; $failed = 0; $ignored = 0; $seen = $false
    foreach ($m in [regex]::Matches($Text, '(?m)^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored')) {
        $seen = $true
        $passed += [int]$m.Groups[1].Value; $failed += [int]$m.Groups[2].Value; $ignored += [int]$m.Groups[3].Value
    }
    if (-not $seen) { return '' }
    $line = "Tests: $passed passed, $failed failed, $ignored ignored"
    $names = @([regex]::Matches($Text, '(?m)^test (\S.*?) \.\.\. FAILED') | ForEach-Object { Format-Line $_.Groups[1].Value 100 } | Select-Object -First 10)
    if ($names.Count -gt 0) { $line += "`nFailed: " + ($names -join ', ') }
    $line
}

# a fresh clone for every job: nothing an earlier job left behind decides what is built. A repository with a key is fetched
# with that key and no other.
function Get-Source([string]$Name, $Repo, [string]$Commit, [string]$JobDir) {
    $src = Join-Path $JobDir 'src'
    $keyName = Get-Field $Repo 'key'
    try {
        if ($keyName) {
            $hosts = Join-Path $JobDir 'known_hosts'
            [IO.File]::WriteAllText($hosts, "$GitHubHostKey`n", $Utf8)
            $keyFile = (Join-Path $WorkDir "keys\$keyName") -replace '\\', '/'
            $ssh = (Get-Setting 'ssh' 'ssh') -replace '\\', '/'
            $env:GIT_SSH_COMMAND = "'$ssh' -F /dev/null -i '$keyFile' -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=20 -o ServerAliveInterval=15 " +
            "-o StrictHostKeyChecking=yes -o 'UserKnownHostsFile=`"$($hosts -replace '\\', '/')`"'"
            $env:GIT_SSH_VARIANT = 'ssh'
        }
        Invoke-Git @('clone', '--quiet', '--no-checkout', '-c', 'core.autocrlf=false', '-c', 'core.longpaths=true', '--', (Get-Field $Repo 'url'), $src) | Out-Null
    } finally {
        Remove-Item Env:GIT_SSH_COMMAND, Env:GIT_SSH_VARIANT -ErrorAction SilentlyContinue
    }
    # only commits on a branch of this repository: never one that is merely reachable there, such as from a fork
    $on = ''
    try { $on = Invoke-Git @('-C', $src, 'for-each-ref', "--contains=$Commit", '--format=%(refname)', 'refs/remotes/origin') } catch { }
    $branches = @("$on" -split "`r?`n" | ForEach-Object { $_.Trim() -replace '^refs/remotes/origin/', '' } | Where-Object { $_ -and $_ -cne 'HEAD' })
    if ($branches.Count -eq 0) { throw "commit $Commit is not on any branch of $Name" }
    Invoke-Git @('-C', $src, 'checkout', '--quiet', '--detach', $Commit) | Out-Null
    # what is about to run, in words: both come from the repository
    $where = (@($branches | Select-Object -First 3) -join ', ')
    if ($branches.Count -gt 3) { $where += " (+$($branches.Count - 3))" }
    $author = (Invoke-Git @('-C', $src, 'log', '-1', '--format=%an', $Commit)).Trim()
    New-Object PSObject -Property @{ Dir = $src; Branch = (Format-Line $where); Author = (Format-Line $author) }
}

# removes a job's own folder and nothing else: rmdir takes a link away without going into what it points at
function Remove-JobFolder([string]$Dir) {
    $full = [IO.Path]::GetFullPath($Dir)
    if ((Split-Path -Parent $full) -ne $JobsDir) { Write-Log "not removing ${full}: it is not a job folder"; return }
    if (-not (Test-Path -LiteralPath $full)) { return }
    # what rmdir says on stderr must not end the task; a virus scanner may hold a file for a moment
    $ErrorActionPreference = 'Continue'
    for ($try = 0; $try -lt 10 -and (Test-Path -LiteralPath $full); $try++) {
        if ($try -gt 0) { Start-Sleep -Milliseconds 500 }
        & cmd.exe /d /c "rmdir /s /q `"\\?\$full`"" 2>&1 | Out-Null
    }
    if (Test-Path -LiteralPath $full) { Write-Log "could not remove all of $full; it is tried again at the next start" }
}

# low priority on battery, and while somebody is using the computer
function Get-Priority {
    if ([StonewaveRunner.Machine]::OnBattery() -or [StonewaveRunner.Machine]::InUse()) { 0x4000 } else { 0x20 }
}

# takes or keeps the task, and answers it as Wave has it now
function Request-Claim($Task) {
    $minutes = [Math]::Max(1, [int][Math]::Ceiling([double](Get-Setting 'lease_seconds' 300) / 60))
    Invoke-Wave 'claim_task' @{ task_id = (Get-Field $Task 'id'); lease_minutes = $minutes }
}

# why a task that is still ours is to be left as it is (empty: it is not)
function Get-Held($Now, [string]$Title) {
    if ((Get-Field $Now 'status') -eq 'waiting') { return 'waiting' }
    $current = Get-Field $Now 'title'
    if ($null -ne $current -and (Get-PlainTitle ([string]$current)) -cne $Title) { return 'changed' }
    ''
}

function Undo-Claim($Task) {
    try { Invoke-Wave 'release_task' @{ task_id = (Get-Field $Task 'id') } | Out-Null } catch { Write-Log $_.Exception.Message }
}

# renews the claim; no means somebody closed the task in Wave or took it away. Not reaching Wave is not a no.
function Test-StillMine($Task) {
    try { Request-Claim $Task | Out-Null }
    catch {
        if ($_.Exception.Message -match 'not_claimable|already_claimed|not_assignee|not_found') { return $false }
        Write-Log $_.Exception.Message
    }
    $true
}

# runs the command from the config and watches it; returns how it ended and what it printed
function Invoke-Job([string[]]$Command, $Task, [string]$JobDir, [string]$SourceDir) {
    $exe = (Get-Command $Command[0] -CommandType Application -ErrorAction Stop | Select-Object -First 1).Path
    $rest = @(); if ($Command.Count -gt 1) { $rest = $Command[1..($Command.Count - 1)] }
    $line = Join-Arguments (@($exe) + $rest)
    if ($exe -match '\.(cmd|bat)\z') { $line = "cmd.exe /d /s /c `"$line`"" }
    $log = Join-Path $JobDir 'job.log'

    $tick = [double](Get-Setting 'tick_seconds' 5)
    $lease = [double](Get-Setting 'lease_seconds' 300)
    $renew = [double](Get-Setting 'renew_seconds' 100)
    $timeout = [double](Get-Setting 'timeout_minutes' 60) * 60
    $maxBytes = [double](Get-Setting 'max_gb' 30) * 1GB
    $drive = New-Object IO.DriveInfo([IO.Path]::GetPathRoot($JobDir))

    $why = ''
    $before = $env:CARGO_TARGET_DIR
    $env:CARGO_TARGET_DIR = Join-Path $JobDir 'target'
    $env:CARGO_TERM_COLOR = 'never'
    $job = New-Object StonewaveRunner.Job([uint32](Get-Priority))
    try {
        if (-not [StonewaveRunner.Machine]::OnBattery()) { [StonewaveRunner.Machine]::StayAwake($true) }
        $job.Start($line, $SourceDir, $log)
        $began = $last = $renewed = $measured = [DateTime]::UtcNow
        while (-not $job.Wait([int]($tick * 1000))) {
            $now = [DateTime]::UtcNow
            # a pause longer than the claim: the computer slept (or stood still), and Wave no longer shows the task as running
            if (($now - $last).TotalSeconds -gt $lease) { $why = 'interrupted'; break }
            $last = $now
            if (($now - $began).TotalSeconds -gt $timeout) { $why = 'timeout'; break }
            if (($now - $measured).TotalSeconds -ge 6 * $tick) {
                $measured = $now
                if ([StonewaveRunner.Machine]::FolderSize($JobDir) -gt $maxBytes -or $drive.AvailableFreeSpace -lt 2GB) { $why = 'disk'; break }
            }
            $job.SetPriority([uint32](Get-Priority))
            if (($now - $renewed).TotalSeconds -ge $renew) {
                $renewed = $now
                if (-not (Test-StillMine $Task)) { $why = 'cancelled'; break }
            }
        }
        if ($why) { $job.Kill(); $code = $null } else { $code = $job.ExitCode }
    } finally {
        # whatever the command left running ends here
        $job.Dispose()
        [StonewaveRunner.Machine]::StayAwake($false)
        $env:CARGO_TARGET_DIR = $before
    }

    $text = ''
    if (Test-Path -LiteralPath $log) {
        $stream = New-Object IO.FileStream($log, 'Open', 'Read', 'ReadWrite')
        try {
            if ($stream.Length -gt 5MB) { $stream.Position = $stream.Length - 5MB }
            $text = (New-Object IO.StreamReader($stream, $Utf8)).ReadToEnd()
        } finally { $stream.Dispose() }
    }
    $result = if ($why) { $why } elseif ($code -eq 0) { 'passed' } else { 'failed' }
    New-Object PSObject -Property @{ Result = $result; Code = $code; Text = $text }
}

# the whole log as a file in the room; not being able to is no reason to lose the result
function Send-LogFile([string]$Path, [string]$Name) {
    try {
        $slot = Invoke-Wave 'upload_prepare' @{ name = $Name }
        $url = [string](Get-Field $slot 'upload_url')
        if ($url -notmatch '^(https://|http://(127\.0\.0\.1|localhost)[:/])') { return $null }
        Invoke-WebRequest -UseBasicParsing -Method Put -Uri $url -InFile $Path -ContentType 'application/octet-stream' -TimeoutSec 300 | Out-Null
        Get-Field (Invoke-Wave 'upload_complete' @{ upload_id = (Get-Field $slot 'upload_id') }) 'id'
    } catch {
        Write-Log "the log file was not uploaded: $($_.Exception.Message)"
        $null
    }
}

# every step on its own: a room we may not write in must not stop the task from being closed
function Send-Report($Task, [string]$Message, $FileId) {
    $room = Get-Field $Task 'room_id'
    if (-not $room) { return }
    $post = @{ room_id = $room; body = $Message }
    if ($FileId) { $post.attachments = $FileId }
    try { Invoke-Wave 'post' $post | Out-Null } catch { Write-Log $_.Exception.Message }
}

function Set-TaskState($Task, [string]$Status, $Evidence) {
    $id = Get-Field $Task 'id'
    $change = @{ task_id = $id; status = $Status }
    if ($Evidence) { $change.evidence = $Evidence }
    try { Invoke-Wave 'update_task' $change | Out-Null; return }
    catch { Write-Log $_.Exception.Message }
    # without the evidence; and if even that fails, this runner does not pick the task up again
    try { Invoke-Wave 'update_task' @{ task_id = $id; status = $Status } | Out-Null }
    catch { Write-Log $_.Exception.Message; $Ignored[$id] = $true }
}

# the title of a task as this computer saw it first: somebody who may edit tasks must not turn an allowed one into another job
function Test-Unchanged([string]$Id, [string]$Title) {
    $file = Join-Path $WorkDir 'seen.json'
    $seen = $null
    if (Test-Path -LiteralPath $file) { $seen = $Json.DeserializeObject([IO.File]::ReadAllText($file)) }
    if ($null -eq $seen) { $seen = New-Object 'System.Collections.Generic.Dictionary[string,object]' }
    if ($seen.ContainsKey($Id)) { return $seen[$Id] -ceq $Title }
    $seen[$Id] = $Title
    # written whole or not at all
    [IO.File]::WriteAllText("$file.new", $Json.Serialize($seen), $Utf8)
    if (Test-Path -LiteralPath $file) { [IO.File]::Replace("$file.new", $file, [NullString]::Value) } else { [IO.File]::Move("$file.new", $file) }
    $true
}

function Invoke-Task($Task) {
    $title = Get-PlainTitle ([string](Get-Field $Task 'title'))
    $short = ([string](Get-Field $Task 'id')) -replace '[^0-9a-zA-Z]', ''
    $short = $short.Substring(0, [Math]::Min(8, $short.Length))
    $match = [regex]::Match($title, $TitlePattern)
    $known = $false
    if ($match.Success) {
        $job = $match.Groups[1].Value
        $name = $match.Groups[2].Value
        $commit = $match.Groups[3].Value
        $repo = Get-Field $Config.repos $name
        $command = @(Get-Field (Get-Field $repo 'jobs') $job)
        if ($command.Count -eq 0 -or -not $command[0]) { $command = @(Get-Field $Config.jobs $job) }
        $known = [bool](Get-Field $repo 'url') -and $command.Count -gt 0 -and [bool]$command[0]
    }
    if (-not (Test-Unchanged (Get-Field $Task 'id') $title)) {
        Write-Log "task $short was changed since this computer first saw it"
        Send-Report $Task 'Not run: the title changed since this computer first saw the task. Create a new task for another job.' $null
        Set-TaskState $Task 'stuck' $null
        return
    }
    if (-not $known) {
        $names = (@($Config.repos.PSObject.Properties) | ForEach-Object { $_.Name }) -join ', '
        Write-Log "task $short is not a job this computer knows"
        Send-Report $Task "Not run. The title must be exactly ``job build <repository> <40-character commit id>`` or ``job test ...``, with a repository this computer lists: $names" $null
        Set-TaskState $Task 'stuck' $null
        return
    }

    $held = Get-Held (Request-Claim $Task) $title
    if ($held) {
        Write-Log "task ${short} is left alone, it was just set to waiting or renamed ($held)"
        Undo-Claim $Task
        return
    }
    Write-Log "task ${short}: $job $name $commit"
    $jobDir = Join-Path $JobsDir ('{0}-{1}' -f $short, (Get-Date -Format 'HHmmss'))
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $finished = $false
    $code = $null
    $source = ''
    try {
        try {
            New-Item -ItemType Directory -Force -Path $jobDir | Out-Null
            $free = (New-Object IO.DriveInfo([IO.Path]::GetPathRoot($jobDir))).AvailableFreeSpace
            if ($free -lt 5GB) { throw ('only {0:N1} GB are free, a job needs 5' -f ($free / 1GB)) }
            $src = Get-Source $name $repo $commit $jobDir
            $source = "Branch: $($src.Branch); commit by: $($src.Author)"
            Write-Log "task ${short}: starting $job of $name, $source"
            # a slow clone must not cost the claim
            if (Test-StillMine $Task) {
                $run = Invoke-Job $command $Task $jobDir $src.Dir
                $result = $run.Result
                $code = $run.Code
                $text = Hide-Secrets $run.Text
            } else {
                $result = 'cancelled'
                $text = ''
            }
        } catch {
            $result = 'error'
            $text = Hide-Secrets $_.Exception.Message
        }
        $finished = $true
    } finally {
        if (-not $finished) {
            # Ctrl+C: give the task back, so that it does not look as if it were running
            Send-Report $Task "NOT FINISHED: $job $name at $commit, the runner was stopped" $null
            Undo-Claim $Task
        }
        Remove-JobFolder $jobDir
    }

    $seconds = [int]$clock.Elapsed.TotalSeconds
    Write-Log "task ${short}: $result after $seconds s"
    # somebody closed or moved the task in Wave: say what happened and leave the task as it is
    $stopped = "STOPPED: $job $name at $commit, the task was closed or taken away in Wave"
    if ($result -eq 'cancelled') {
        Send-Report $Task $stopped $null
        return $true
    }

    $logs = Join-Path $WorkDir 'logs'
    New-Item -ItemType Directory -Force -Path $logs | Out-Null
    $logFile = Join-Path $logs ('{0}-{1}.log' -f (Get-Date -Format 'yyyyMMdd-HHmmss'), $short)
    [IO.File]::WriteAllText($logFile, $text, $Utf8)
    $fileId = $null
    if ((Get-Field $Task 'room_id') -and $text) { $fileId = Send-LogFile $logFile "job-$short.txt" }

    $label = switch ($result) {
        'passed' { 'PASSED' }
        'failed' { 'FAILED' }
        'timeout' { 'NOT FINISHED, over the time limit' }
        'disk' { 'NOT FINISHED, over the disk limit' }
        'interrupted' { 'NOT FINISHED, the computer slept' }
        default { 'NOT RUN' }
    }
    $message = '{0}: {1} {2} at {3}, {4} s' -f $label, $job, $name, $commit, $seconds
    if ($null -ne $code) { $message += ", exit code $code" }
    # what the repository and the job chose to say stays inside the block
    $said = @($source, (Get-TestSummary $text), (Get-Excerpt $text 30 3000) | Where-Object { $_ }) -join "`n"
    $message += "`n`n``````text`n$said`n``````"

    # Wave takes a new status over anything, so ask just before: was the task closed, set aside or rewritten meanwhile?
    try { $held = Get-Held (Request-Claim $Task) $title }
    catch {
        if ($_.Exception.Message -match 'not_claimable|already_claimed|not_assignee|not_found') {
            Write-Log "task ${short} was closed or taken away in Wave"
            Send-Report $Task $stopped $null
            return $true
        }
        Write-Log $_.Exception.Message
    }
    if ($held -eq 'waiting') {
        Send-Report $Task "$message`nThe task was not changed: it is set to waiting." $fileId
        Undo-Claim $Task
        return $true
    }
    # a title that changed is refused like any other: the result counts for the old one only
    if ($held) { $message += "`nThe title changed while the job ran: this result is for the title as it was, the new one is not run." }
    Send-Report $Task $message $fileId
    $status = if ($result -eq 'passed' -and -not $held) { 'done' } else { 'stuck' }
    Set-TaskState $Task $status @{ kind = 'job'; result = $result; job = $job; repo = $name; commit = $commit; exit_code = $code; seconds = $seconds; log_tail = (Get-Excerpt $text 15 1500) }
    $true
}

# every open task assigned to this agent, page by page: tasks that are not ours must not hide the ones that are
function Get-OpenTasks {
    $ask = @{ assignee = 'me'; status = 'open'; limit = 10 }
    $read = 0
    $pages = 0
    while ($true) {
        # Wave counts calls per minute: a long list is read slowly, so that claim and report still get through
        if ($pages -ge 40) { Start-Sleep -Milliseconds 750 }
        $pages++
        try { $answer = Invoke-Wave 'tasks' $ask }
        catch {
            $problem = $_.Exception.Message
            # long texts can make a page too large for Wave to hand out: then one task at a time
            if ($problem -match 'result_too_large') {
                if ($ask.limit -gt 1) { $ask.limit = 1; continue }
                $problem = 'an open task of this computer is too large for Wave to hand out; close it in Wave'
            }
            if ($read -eq 0) { throw $problem }
            # what was read so far is still worth working on
            Write-Log "the list of tasks ends after ${read}: $problem"
            break
        }
        $ask.limit = 10
        $items = @(Get-Field $answer 'items')
        $items
        $read += $items.Count
        $next = Get-Field $answer 'next_cursor'
        if (-not $next) { break }
        if ($read -ge 5000) { Write-Log 'more than 5000 open tasks: only the first 5000 are looked at'; break }
        $ask.cursor = $next
    }
}

function Invoke-Pass {
    $mine = @()
    foreach ($task in @(Get-OpenTasks)) {
        $id = [string](Get-Field $task 'id')
        if ($Ignored.ContainsKey($id)) { continue }
        if (Test-Allowed $task) {
            # remember every title now, also of the tasks that wait behind a long job
            Test-Unchanged $id (Get-PlainTitle ([string](Get-Field $task 'title'))) | Out-Null
            $mine += , $task
        } else {
            $Ignored[$id] = $true
            Write-Log "task $id left alone: who created or wrote it is not on the list in the config file"
        }
    }
    foreach ($task in $mine) {
        try {
            # one job, then look again: what waited behind it may have changed or been set aside meanwhile
            if (@(Invoke-Task $task) -contains $true) { return $true }
        } catch {
            Write-Log "task $(Get-Field $task 'id'): $($_.Exception.Message)"
        }
    }
    $false
}

# ---- start

$Config = Read-Config

if ($AddRepo) {
    Add-PrivateRepo $AddRepo
    return
}

if ($Allow.Count -gt 0) {
    $ids = @(@($Config.allow) + @($Allow | ForEach-Object { $_ -split ',' }) | ForEach-Object { "$_".Trim() } | Where-Object { $_ } | Select-Object -Unique)
    $Config.allow = $ids
    Save-Config $Config
}

if (@($Config.allow).Count -eq 0) {
    if ($Once -or [Console]::IsInputRedirected) { Write-Error "nobody may give jobs yet: start it once in a window, or use -Allow <id>" }
    $Config.allow = @(Select-Allowed)
    if (@($Config.allow).Count -eq 0) { Write-Error 'nobody chosen, so there is nothing to do' }
    Save-Config $Config
}

# one runner per config folder
$hash = [BitConverter]::ToString((New-Object Security.Cryptography.SHA1Managed).ComputeHash($Utf8.GetBytes($WorkDir.ToLowerInvariant()))) -replace '-', ''
$mutex = New-Object System.Threading.Mutex($false, "Global\stonewave-job-runner-$hash")
try { $mine = $mutex.WaitOne(0) } catch [System.Threading.AbandonedMutexException] { $mine = $true }
if (-not $mine) { Write-Error 'a job runner is already running for this config' }

try {
    # folders of runs that did not get to clean up
    foreach ($old in @(Get-ChildItem -LiteralPath $JobsDir -Directory -ErrorAction SilentlyContinue)) { Remove-JobFolder $old.FullName }
    Write-Log "waiting for jobs (config: $ConfigPath). Stop: Ctrl+C or close the window."
    while ($true) {
        $ran = $false
        try {
            $ran = Invoke-Pass
        } catch {
            if ($Once) { throw }
            Write-Log $_.Exception.Message
        }
        if ($Once) { break }
        if (-not $ran) { Start-Sleep -Seconds ([Math]::Max(5, [int](Get-Setting 'poll_seconds' 30))) }
    }
} finally {
    $mutex.ReleaseMutex()
}
