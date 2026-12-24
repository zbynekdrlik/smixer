<#
.SYNOPSIS
  Installs smixer from the folder this script is in, or changes to its version.
.DESCRIPTION
  Everything is under one folder:
    app\<version>  the programs of a version, which only administrators may change
    site           the site file (site.toml) and the settings of the plug-ins
    data           what was set, the PIN and the logins
    logs           what the programs say, and this script
  The engine, the server and the icon run as scheduled tasks in the session of
  the user of the desktop, because plug-ins have windows. An engine that runs
  is left alone: its new version begins when somebody asks for it on the page,
  or with the next start. When the new server does not answer, the version
  before is put back.
.EXAMPLE
  install.ps1 -User operator
#>
param(
    [Parameter(Mandatory)] [string]$User,
    [string]$Root = 'C:\ProgramData\smixer',
    # S4U runs the programs without anybody signed in, for the tests.
    [ValidateSet('Interactive', 'S4U')] [string]$LogonType = 'Interactive'
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'Smixer.psm1') -Force

$site = Join-Path $Root 'site\site.toml'
if (-not (Test-Path $site)) { throw "there is no site file: $site" }
$version = Get-PackageVersion $PSScriptRoot
$before = Get-CurrentVersion $Root
Write-Log $Root "installing $version over '$before'"
Initialize-Folders -Root $Root -User $User
Copy-App -Source $PSScriptRoot -Root $Root -Version $version
$use = @{ Root = $Root; User = $User; LogonType = $LogonType }
try {
    Use-Version @use -Version $version
} catch {
    Write-Log $Root "$version does not run: $($_.Exception.Message)"
    if ($before -and $before -ne $version) {
        Use-Version @use -Version $before
        Write-Log $Root "$before is back"
        # The one before runs here, so it is the version and not the moment
        # (nobody signed in, say): no update tries it again.
        Set-Content -Path (Join-Path $Root 'failed.txt') -Value $version -NoNewline
    }
    throw
}
Set-Content -Path (Join-Path $Root 'current.txt') -Value $version -NoNewline
Remove-OldVersions -Root $Root -Keep $version, $before
Write-Log $Root "$version is installed"
