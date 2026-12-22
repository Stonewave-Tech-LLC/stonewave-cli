# Stonewave job runner (Windows): builds or tests a fixed commit of a listed repository when a task in Wave asks for it.
# No language model is involved. Guide: docs/job-runner.md
#
# A job is a task assigned to this computer's agent whose title is exactly:
#     job build <repository> <full 40-character commit id>
#     job test <repository> <full 40-character commit id>
# Repositories and commands come from the local config file only. Nothing else written in Wave ever becomes a command.
[CmdletBinding()]
param(
    [string]$ConfigPath = (Join-Path $env:LOCALAPPDATA 'wave\job-runner\config.json'),
    # one look at the tasks, then exit (tests, a first try)
    [switch]$Once,
    # who else may give jobs: member or agent ids from Wave; saved to the config file
    [string[]]$Allow = @(),
    [string]$Stonewave = 'stonewave'
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

# the key of the agent is read by `stonewave agent call` from its own file; no job may get it through the environment
Remove-Item Env:WAVE_AGENT_KEY -ErrorAction SilentlyContinue
$env:GIT_TERMINAL_PROMPT = '0'
$Utf8 = New-Object System.Text.UTF8Encoding($false)

$WorkDir = Split-Path -Parent ([IO.Path]::GetFullPath($ConfigPath))
$TitlePattern = '^job (build|test) ([A-Za-z0-9][A-Za-z0-9._-]{0,63}) ([0-9a-f]{40})\z'
$Ignored = @{}

function Write-Log([string]$Text) {
    Write-Host ('{0}  {1}' -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $Text)
}

function Get-Field($Object, [string]$Name) {
    if ($null -eq $Object) { return $null }
    $p = $Object.PSObject.Properties[$Name]
    if ($null -eq $p) { return $null }
    $p.Value
}

# ---- config

function Save-Config($Config) {
    New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
    [IO.File]::WriteAllText($ConfigPath, (($Config | ConvertTo-Json -Depth 6) + "`n"), $Utf8)
}

function Read-Config {
    if (-not (Test-Path -LiteralPath $ConfigPath)) {
        Save-Config ([ordered]@{
                agent           = ''
                allow           = @()
                poll_seconds    = 30
                timeout_minutes = 60
                repos           = [ordered]@{ 'stonewave-cli' = 'https://github.com/Stonewave-Tech-LLC/stonewave-cli.git' }
                jobs            = [ordered]@{ build = @('cargo', 'build', '--locked'); test = @('cargo', 'test', '--locked') }
            })
        Write-Log "wrote a new config file: $ConfigPath"
    }
    [IO.File]::ReadAllText($ConfigPath) | ConvertFrom-Json
}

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

# a short call whose answer we read
function Invoke-Program([string]$File, [string[]]$Arguments) {
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $File
    $info.Arguments = Join-Arguments $Arguments
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = $Utf8
    $info.StandardErrorEncoding = $Utf8
    $p = [System.Diagnostics.Process]::Start($info)
    $p.StandardInput.Close()
    $err = $p.StandardError.ReadToEndAsync()
    $out = $p.StandardOutput.ReadToEnd()
    $p.WaitForExit()
    New-Object PSObject -Property @{ Code = $p.ExitCode; Out = $out; Err = $err.Result }
}

function Invoke-Wave([string]$Tool, $Arguments) {
    $argv = @('agent', 'call')
    if (Get-Field $Config 'agent') { $argv += @('--agent', $Config.agent) }
    $argv += @($Tool, (ConvertTo-Json $Arguments -Depth 6 -Compress))
    $r = Invoke-Program $Stonewave $argv
    if ($r.Code -ne 0) { throw ("Wave refused {0}: {1} {2}" -f $Tool, $r.Out.Trim(), $r.Err.Trim()) }
    # notes may come first; the data is the last line, one JSON value
    $last = @($r.Out -split "`n" | Where-Object { $_.Trim() }) | Select-Object -Last 1
    ConvertFrom-Json $last
}

function Invoke-Git([string[]]$Arguments) {
    $r = Invoke-Program 'git' $Arguments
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

function Test-Allowed($Task) {
    $allowed = @($Config.allow)
    if ($allowed -notcontains (Get-Field (Get-Field $Task 'requester') 'id')) { return $false }
    # whoever wrote the title last has to be allowed too (empty: a person)
    $writer = Get-Field $Task 'text_agent_id'
    (-not $writer) -or ($allowed -contains $writer)
}

# first start: ask the person at the keyboard who may give jobs
function Select-Allowed {
    $choices = @()
    foreach ($m in @((Invoke-Wave 'members' @{}).items)) {
        if ((Get-Field $m 'status') -ne 'left') { $choices += , @($m.id, ('{0} (person)' -f (Get-Field $m 'display_name'))) }
    }
    foreach ($a in @((Invoke-Wave 'agents' @{}).items)) {
        $label = Get-Field $a 'label'
        if (-not $label) { $label = Get-Field $a 'name' }
        $choices += , @($a.id, ('{0} (agent)' -f $label))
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

# ---- one job

function Hide-Secrets([string]$Text) {
    $t = $Text -replace 'wak_[A-Za-z0-9_-]+', 'wak_***'
    $t = $t -replace '(gh[pousr]_|github_pat_)[A-Za-z0-9_]{16,}', '$1***'
    $t = $t -replace '\bsk-[A-Za-z0-9_-]{16,}', 'sk-***'
    $t = $t -replace '(?i)(bearer\s+)[A-Za-z0-9._~+/=-]{16,}', '$1***'
    $t = $t -replace '\bAKIA[0-9A-Z]{16}\b', 'AKIA***'
    foreach ($profileDir in @($env:USERPROFILE, ($env:USERPROFILE -replace '\\', '/'))) {
        if ($profileDir) { $t = $t -replace [regex]::Escape($profileDir), '~' }
    }
    $t
}

# the last lines, short enough for a message; "@" would call somebody in a Wave room
function Get-Excerpt([string]$Text, [int]$Lines, [int]$Chars) {
    $tail = (@($Text.TrimEnd() -split "`r?`n") | Select-Object -Last $Lines) -join "`n"
    if ($tail.Length -gt $Chars) { $tail = $tail.Substring($tail.Length - $Chars) }
    $tail.Replace('@', '(at)').Replace('```', "'''")
}

function Get-Source([string]$Name, [string]$Url, [string]$Commit) {
    $dir = Join-Path $WorkDir "repos\$Name"
    if (-not (Test-Path -LiteralPath (Join-Path $dir '.git'))) {
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dir) | Out-Null
        Invoke-Git @('clone', '--quiet', '--no-checkout', '-c', 'core.autocrlf=false', '-c', 'core.longpaths=true', '--', $Url, $dir) | Out-Null
    }
    Invoke-Git @('-C', $dir, 'remote', 'set-url', 'origin', $Url) | Out-Null
    Invoke-Git @('-C', $dir, 'fetch', '--quiet', '--prune', 'origin', '+refs/heads/*:refs/remotes/origin/*') | Out-Null
    # only commits on a branch of this repository: never one that is merely reachable there, such as from a fork
    $r = Invoke-Program 'git' @('-C', $dir, 'for-each-ref', '--count=1', "--contains=$Commit", '--format=%(refname)', 'refs/remotes/origin')
    if ($r.Code -ne 0 -or -not $r.Out.Trim()) { throw "commit $Commit is not on any branch of $Name" }
    Invoke-Git @('-C', $dir, 'checkout', '--quiet', '--force', '--detach', $Commit) | Out-Null
    Invoke-Git @('-C', $dir, 'clean', '--quiet', '-fdx', '-e', 'target') | Out-Null
    $dir
}

# runs the command from the config; all it prints goes into two files, so no child it leaves behind can hold us up
function Invoke-Job([string[]]$Command, [string]$Dir, [string]$LogBase) {
    $start = @{
        FilePath               = $Command[0]
        WorkingDirectory       = $Dir
        RedirectStandardOutput = "$LogBase.out"
        RedirectStandardError  = "$LogBase.err"
        NoNewWindow            = $true
        PassThru               = $true
    }
    if ($Command.Count -gt 1) { $start.ArgumentList = Join-Arguments $Command[1..($Command.Count - 1)] }
    $p = Start-Process @start
    $null = $p.Handle
    $timedOut = -not $p.WaitForExit([int]([double]$Config.timeout_minutes * 60000))
    if ($timedOut) {
        # this job's own process tree
        & taskkill.exe /PID $p.Id /T /F | Out-Null
        $p.WaitForExit(30000) | Out-Null
    }
    $text = ''
    foreach ($f in @("$LogBase.err", "$LogBase.out")) {
        $stream = New-Object IO.FileStream($f, 'Open', 'Read', 'ReadWrite')
        try { $text += (New-Object IO.StreamReader($stream, $Utf8)).ReadToEnd() } finally { $stream.Dispose() }
    }
    $code = if ($timedOut) { -1 } else { $p.ExitCode }
    New-Object PSObject -Property @{ Code = $code; TimedOut = $timedOut; Text = $text }
}

# the whole log as a file in the room; not being able to is no reason to lose the result
function Send-LogFile([string]$Path, [string]$Name) {
    try {
        $slot = Invoke-Wave 'upload_prepare' @{ name = $Name }
        $url = [string](Get-Field $slot 'upload_url')
        if ($url -notmatch '^(https://|http://(127\.0\.0\.1|localhost)[:/])') { return $null }
        Invoke-WebRequest -UseBasicParsing -Method Put -Uri $url -InFile $Path -ContentType 'application/octet-stream' | Out-Null
        (Invoke-Wave 'upload_complete' @{ upload_id = $slot.upload_id }).id
    } catch {
        Write-Log "the log file was not uploaded: $($_.Exception.Message)"
        $null
    }
}

# every step on its own: a room we may not write in must not stop the task from being closed
function Complete-Task($Task, [string]$Status, [string]$Message, $Evidence, $FileId) {
    $room = Get-Field $Task 'room_id'
    if ($room) {
        $post = @{ room_id = $room; body = $Message }
        if ($FileId) { $post.attachments = $FileId }
        try { Invoke-Wave 'post' $post | Out-Null } catch { Write-Log $_.Exception.Message }
    }
    $change = @{ task_id = $Task.id; status = $Status }
    if ($Evidence) { $change.evidence = $Evidence }
    try { Invoke-Wave 'update_task' $change | Out-Null } catch { Write-Log $_.Exception.Message }
}

function Invoke-Task($Task) {
    $title = Get-PlainTitle ([string]$Task.title)
    $short = ([string]$Task.id).Substring(0, 8)
    $match = [regex]::Match($title, $TitlePattern)
    $known = $false
    if ($match.Success) {
        $job = $match.Groups[1].Value
        $repo = $match.Groups[2].Value
        $commit = $match.Groups[3].Value
        $url = Get-Field $Config.repos $repo
        $command = @(Get-Field $Config.jobs $job)
        $known = [bool]$url -and $command.Count -gt 0 -and [bool]$command[0]
    }
    if (-not $known) {
        $why = 'The title must be exactly "job build <repository> <40-character commit id>" or "job test ...", with a repository this computer lists: ' +
        ((@($Config.repos.PSObject.Properties) | ForEach-Object { $_.Name }) -join ', ')
        Write-Log "task $short is not a job this computer knows"
        Complete-Task $Task 'stuck' "Not run. $why" $null $null
        return
    }

    Invoke-Wave 'claim_task' @{ task_id = $Task.id; lease_minutes = [Math]::Min(1440, [int]$Config.timeout_minutes + 15) } | Out-Null
    Write-Log "task ${short}: $job $repo $commit"
    $logs = Join-Path $WorkDir 'logs'
    New-Item -ItemType Directory -Force -Path $logs | Out-Null
    $base = Join-Path $logs ('{0}-{1}' -f (Get-Date -Format 'yyyyMMdd-HHmmss'), $short)
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $code = $null
    try {
        $dir = Get-Source $repo $url $commit
        $run = Invoke-Job $command $dir $base
        $code = $run.Code
        $result = if ($run.TimedOut) { 'timeout' } elseif ($run.Code -eq 0) { 'passed' } else { 'failed' }
        $text = $run.Text
    } catch {
        $result = 'error'
        $text = $_.Exception.Message
    }
    $seconds = [int]$clock.Elapsed.TotalSeconds
    $text = Hide-Secrets $text
    [IO.File]::WriteAllText("$base.log", $text, $Utf8)
    Write-Log "task ${short}: $result after $seconds s"

    $fileId = $null
    if ($Task.PSObject.Properties['room_id'] -and $Task.room_id -and $text) { $fileId = Send-LogFile "$base.log" "job-$short.txt" }
    $head = '{0}: {1} {2} at {3}, {4} s' -f $result.ToUpperInvariant(), $job, $repo, $commit, $seconds
    if ($null -ne $code -and -not ($result -eq 'timeout')) { $head += ", exit code $code" }
    $message = "$head`n`n``````text`n$(Get-Excerpt $text 30 3000)`n``````"
    $evidence = @{ kind = 'job'; result = $result; job = $job; repo = $repo; commit = $commit; exit_code = $code; seconds = $seconds; log_tail = (Get-Excerpt $text 15 1500) }
    $status = if ($result -eq 'passed') { 'done' } else { 'stuck' }
    Complete-Task $Task $status $message $evidence $fileId
}

function Invoke-Pass {
    $ran = $false
    foreach ($task in @((Invoke-Wave 'tasks' @{ assignee = 'me'; status = 'open'; limit = 20 }).items)) {
        if (-not (Test-Allowed $task)) {
            if (-not $Ignored.ContainsKey($task.id)) {
                $Ignored[$task.id] = $true
                Write-Log "task $($task.id) left alone: its author is not on the list in the config file"
            }
            continue
        }
        try {
            Invoke-Task $task
            $ran = $true
        } catch {
            Write-Log "task $($task.id): $($_.Exception.Message)"
        }
    }
    $ran
}

# ---- start

$Config = Read-Config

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
$mutex = New-Object System.Threading.Mutex($false, "Local\stonewave-job-runner-$hash")
if (-not $mutex.WaitOne(0)) { Write-Error 'a job runner is already running for this config' }

try {
    Write-Log "waiting for jobs (config: $ConfigPath); Ctrl+C stops"
    while ($true) {
        $ran = $false
        try {
            $ran = Invoke-Pass
        } catch {
            if ($Once) { throw }
            Write-Log $_.Exception.Message
        }
        if ($Once) { break }
        if (-not $ran) { Start-Sleep -Seconds ([Math]::Max(5, [int]$Config.poll_seconds)) }
    }
} finally {
    $mutex.ReleaseMutex()
}
