# Prepares a Windows account for the Stonewave job runner: Git, Rust, the Microsoft build tools and the runner script.
# Run it in the account that will run the jobs, not in your everyday one. Guide: docs/job-runner.md
#     irm https://raw.githubusercontent.com/Stonewave-Tech-LLC/stonewave-cli/main/scripts/fleet/setup-windows.ps1 | iex
[CmdletBinding()]
param(
    # only look and report, install and write nothing
    [switch]$CheckOnly
)

$ErrorActionPreference = 'Stop'
$base = 'https://raw.githubusercontent.com/Stonewave-Tech-LLC/stonewave-cli/main/scripts/fleet'
$target = Join-Path $env:LOCALAPPDATA 'wave\job-runner'
$warnings = @()

function Test-Program([string]$Name) { [bool](Get-Command $Name -ErrorAction SilentlyContinue) }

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

$needs = @()
if (-not (Test-Program 'git')) { $needs += 'git' }
if (-not (Test-Program 'cargo')) { $needs += 'rust' }
if (-not (Test-BuildTools)) { $needs += 'buildtools' }
if ($needs.Count -eq 0) { Write-Host 'Git, Rust and the build tools are there.' }
else { Write-Host ('Missing: ' + ($needs -join ', ')) }

if (-not $CheckOnly) {
    if ($needs -contains 'git') { Install-Package 'Git.Git' }
    if ($needs -contains 'rust') { Install-Package 'Rustlang.Rustup' }
    if ($needs -contains 'buildtools') {
        Install-Package 'Microsoft.VisualStudio.2022.BuildTools' @('--override', '--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended')
    }
    New-Item -ItemType Directory -Force -Path $target | Out-Null
    $runner = Join-Path $target 'job-runner.ps1'
    # next to this script in a checkout, from the repository otherwise
    $local = if ($PSScriptRoot) { Join-Path $PSScriptRoot 'job-runner.ps1' } else { '' }
    if ($local -and (Test-Path -LiteralPath $local)) { Copy-Item -LiteralPath $local -Destination $runner -Force }
    else { Invoke-WebRequest -UseBasicParsing -Uri "$base/job-runner.ps1" -OutFile $runner }
    Write-Host "The job runner is at $runner"
}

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

Write-Host ''
if ($warnings.Count -eq 0) { Write-Host 'No other user folder is readable from this account.' }
foreach ($w in $warnings) { Write-Warning $w }
if (-not $CheckOnly) {
    Write-Host ''
    Write-Host 'Next: close this window, open a new one, connect the agent (docs/job-runner.md, step 4), then start:'
    Write-Host '    powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\wave\job-runner\job-runner.ps1"'
}
