<#
.SYNOPSIS
  Installs the newest release of smixer when there is one. A system task runs it
  every hour; it changes something only at night, or with -Now.
.DESCRIPTION
  A file update.off in the folder switches it off. A version that did not run
  where the one before does is not tried again (failed.txt).
#>
param(
    [Parameter(Mandatory)] [string]$User,
    [string]$Root = 'C:\ProgramData\smixer',
    [ValidateSet('Interactive', 'S4U')] [string]$LogonType = 'Interactive',
    [string]$Release = 'https://api.github.com/repos/zbynekdrlik/smixer/releases/latest',
    [switch]$Now
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# The progress bar makes a download many times slower.
$ProgressPreference = 'SilentlyContinue'
Import-Module (Join-Path $PSScriptRoot 'Smixer.psm1') -Force

if (Test-Path (Join-Path $Root 'update.off')) { return }
$hour = (Get-Date).Hour
if (-not $Now -and ($hour -lt 3 -or $hour -ge 5)) { return }
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $ask = @{ UseBasicParsing = $true; Headers = @{ 'User-Agent' = 'smixer-update' } }
    $newest = Invoke-RestMethod $Release @ask -TimeoutSec 30
    $version = $newest.tag_name -replace '^v', ''
    if (-not (Test-Newer (Get-CurrentVersion $Root) $version)) { return }
    $failed = Join-Path $Root 'failed.txt'
    if ((Test-Path $failed) -and "$(Get-Content $failed -Raw)".Trim() -eq $version) { return }

    $name = "smixer-windows-$version.zip"
    $from = @{}
    foreach ($asset in $newest.assets) { $from[$asset.name] = $asset.browser_download_url }
    foreach ($file in $name, 'SHA256SUMS') {
        if (-not $from.ContainsKey($file)) { throw "the release $version has no $file" }
    }
    $folder = Join-Path $Root "downloads\$version"
    if (Test-Path $folder) { Remove-Item $folder -Recurse -Force }
    New-Item -ItemType Directory $folder | Out-Null
    $zip = Join-Path $folder $name
    $sums = Join-Path $folder 'SHA256SUMS'
    # Slowly: the sound of the mix comes over the same network card.
    & curl.exe --fail --silent --show-error --location --limit-rate 2M --max-time 600 --output $zip $from[$name]
    if ($LASTEXITCODE -ne 0) { throw "$name could not be fetched: curl ended with $LASTEXITCODE" }
    Invoke-WebRequest $from['SHA256SUMS'] @ask -OutFile $sums -TimeoutSec 30
    if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne (Get-Sum (Get-Content $sums -Raw) $name)) {
        throw "$name is not what the release says"
    }
    $package = Join-Path $folder 'package'
    Expand-Archive $zip $package
    & (Join-Path $package 'install.ps1') -User $User -Root $Root -LogonType $LogonType
    Remove-Item $folder -Recurse -Force
} catch {
    Write-Log $Root "the update failed: $($_.Exception.Message)"
    throw
}
