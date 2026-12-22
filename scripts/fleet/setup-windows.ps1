# Prepares a Windows account for the Stonewave job runner: the stonewave program, Git, Rust, the Microsoft build tools, the runner
# script and a desktop shortcut, and connects the agent. Run it in the account that will run the jobs, not in your everyday one.
# It can be run again. Guide: docs/job-runner.md
#     irm https://raw.githubusercontent.com/Stonewave-Tech-LLC/stonewave-cli/main/scripts/fleet/setup-windows.ps1 | iex
[CmdletBinding()]
param(
    # only look and report, install, connect and write nothing
    [switch]$CheckOnly
)

$ErrorActionPreference = 'Stop'
$base = 'https://raw.githubusercontent.com/Stonewave-Tech-LLC/stonewave-cli/main/scripts/fleet'
$target = Join-Path $env:LOCALAPPDATA 'wave\job-runner'
$warnings = @()

function Test-Program([string]$Name) { [bool](Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue) }

# what installers added to PATH, without opening a new window
function Update-Path {
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User') + ';' +
    (Join-Path $env:USERPROFILE '.cargo\bin')
}

function Test-BuildTools {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path -LiteralPath $vswhere)) { return $false }
    [bool](& $vswhere -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)
}

# winget asks for your consent and, where needed, for an administrator; nothing is accepted for you
function Install-Package([string]$Id, [string[]]$More = @()) {
    if (-not (Test-Program 'winget')) {
        throw 'winget is not there yet: install "App Installer" from the Microsoft Store, then run this again'
    }
    & winget install --id $Id --exact @More
    if ($LASTEXITCODE -ne 0) { throw "winget could not install $Id (exit code $LASTEXITCODE)" }
}

Update-Path
$needs = @()
if (-not (Test-Program 'stonewave')) { $needs += 'stonewave' }
if (-not (Test-Program 'git')) { $needs += 'git' }
if (-not (Test-Program 'cargo')) { $needs += 'rust' }
if (-not (Test-BuildTools)) { $needs += 'buildtools' }
if (-not (Test-Program 'ssh-keygen')) { $warnings += 'ssh-keygen is missing: add the Windows feature "OpenSSH Client" before adding a private repository.' }
if ($needs.Count -eq 0) { Write-Host 'stonewave, Git, Rust and the build tools are there.' }
else { Write-Host ('Missing: ' + ($needs -join ', ')) }

# ---- is this account kept apart? Builds run code from the repository, as this account.

# the claims also name the administrators group when this window is not elevated
if (@([Security.Principal.WindowsIdentity]::GetCurrent().Claims | Where-Object { $_.Value -eq 'S-1-5-32-544' }).Count -gt 0) {
    $warnings += 'This account is an administrator. Use a standard account for jobs.'
}
$users = Split-Path -Parent $env:USERPROFILE
foreach ($other in @(Get-ChildItem -LiteralPath $users -Directory -ErrorAction SilentlyContinue)) {
    if ($other.FullName -eq $env:USERPROFILE -or @('Public', 'Default', 'Default User', 'All Users') -contains $other.Name) { continue }
    try {
        Get-ChildItem -LiteralPath $other.FullName -ErrorAction Stop | Out-Null
        $warnings += "This account can read the folder of another user: $($other.FullName)"
    } catch [System.UnauthorizedAccessException] {
        # as it should be
    } catch {
        $warnings += "Could not check $($other.FullName): $($_.Exception.Message)"
    }
}
foreach ($drive in @([IO.DriveInfo]::GetDrives() | Where-Object { $_.DriveType -eq 'Fixed' -and $_.IsReady })) {
    if ($drive.Name -ne "$env:SystemDrive\") {
        $warnings += "Drive $($drive.Name) is usually readable by every account. Check what is on it."
    }
}

if ($warnings.Count -eq 0) { Write-Host 'No other user folder is readable from this account.' }
foreach ($w in $warnings) { Write-Warning $w }
if ($CheckOnly) { return }

# ---- install

if ($needs -contains 'stonewave') {
    # in a process of its own: an installer that stops must not close this window
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -Command 'irm https://stonewavetech.com/cli/install.ps1 | iex'
    if ($LASTEXITCODE -ne 0) { throw 'the stonewave program could not be installed' }
}
if ($needs -contains 'git') { Install-Package 'Git.Git' }
if ($needs -contains 'rust') { Install-Package 'Rustlang.Rustup' }
if ($needs -contains 'buildtools') {
    Install-Package 'Microsoft.VisualStudio.2022.BuildTools' @('--override', '--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended')
}
Update-Path

New-Item -ItemType Directory -Force -Path $target | Out-Null
$runner = Join-Path $target 'job-runner.ps1'
# next to this script in a checkout, from the repository otherwise
$local = if ($PSScriptRoot) { Join-Path $PSScriptRoot 'job-runner.ps1' } else { '' }
if ($local -and (Test-Path -LiteralPath $local)) { Copy-Item -LiteralPath $local -Destination $runner -Force }
else { Invoke-WebRequest -UseBasicParsing -Uri "$base/job-runner.ps1" -OutFile $runner }

$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath('Desktop')) 'Job runner.lnk'))
$shortcut.TargetPath = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
$shortcut.Arguments = "-NoExit -ExecutionPolicy Bypass -File `"$runner`""
$shortcut.WorkingDirectory = $target
$shortcut.Save()
Write-Host "The job runner is at $runner, with a shortcut 'Job runner' on the desktop."

# ---- connect the agent (a second run finds it connected and leaves it)

function Test-Connected { @(Get-ChildItem -LiteralPath (Join-Path $env:LOCALAPPDATA 'wave') -Filter '*.key' -ErrorAction SilentlyContinue).Count -gt 0 }
if (-not (Test-Connected)) {
    Write-Host ''
    Write-Host 'Now in Wave: connect an agent for this computer and copy its link.'
    $link = (Read-Host 'Paste the link here (Enter to do it later)').Trim()
    if ($link) {
        & stonewave agent connect --link $link
        if ($LASTEXITCODE -ne 0) { throw 'connecting did not start; run this script again with a new link' }
        do {
            Read-Host 'Confirm in Wave, then press Enter' | Out-Null
            & stonewave agent connect --finish
        } while (-not (Test-Connected) -and (Read-Host 'Not connected yet. Try again? (y/n)') -eq 'y')
    }
}

Write-Host ''
Write-Host "Done. Start the jobs with the shortcut 'Job runner' on the desktop. Stop: close its window."
