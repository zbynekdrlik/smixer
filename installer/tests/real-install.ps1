<#
.SYNOPSIS
  Installs smixer on a computer that is thrown away afterwards (a CI runner), with real tasks, and
  changes its version. What holds for every application is tested in wstack; here is what is smixer's:
  the engine and its plug-ins go on, and the page says it when there is no engine.
.PARAMETER Package
  The folder that becomes the release: the programs, app.ps1 and the scripts of wstack-install.
.PARAMETER Plugin
  The plug-in of the tests, built.
.PARAMETER Before
  The unpacked release 0.30.1, the last one with an installer of our own. The mixing computer comes
  from there; once it has, the first installation here can be the one of the package.
#>
param(
    [Parameter(Mandatory)] [string]$Package,
    [Parameter(Mandatory)] [string]$Plugin,
    [Parameter(Mandatory)] [string]$Before
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = 'C:\ProgramData\smixer'
if (Test-Path $root) { throw "$root is there already" }
$user = "$env:COMPUTERNAME\$env:USERNAME"
$work = Join-Path $env:TEMP 'smixer install test'
$api = 'http://127.0.0.1:8490/api'
Import-Module (Join-Path $Package 'Wstack.Install.psm1') -Force
$app = Read-App $Package $root $user

function Assert([bool]$Is, [string]$What) {
    if (-not $Is) { throw "NOT TRUE: $What" }
    Write-Host "ok: $What"
}
function Wait-Until([string]$What, [scriptblock]$Is, [int]$Seconds = 60) {
    $end = (Get-Date).AddSeconds($Seconds)
    while (-not (& $Is)) {
        if ((Get-Date) -ge $end) { throw "waited in vain: $What" }
        Start-Sleep -Milliseconds 300
    }
    Write-Host "ok: $What"
}
# In a process of its own, as people and the task do it. What it says goes to the screen.
function Invoke-Script([string]$File, [string[]]$Arguments) {
    & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $File $Arguments | Out-Host
    $LASTEXITCODE
}
function Install([string]$Folder) { Invoke-Script "$Folder\install.ps1" '-User', $user }
function Get-Status { try { Invoke-RestMethod "$api/status" -TimeoutSec 3 } catch { $null } }
function Test-On { $s = Get-Status; $s -and $s.state -eq 'on' }
# The engine is the first of its processes, the others are its plug-ins. One that ends meanwhile does
# not tell when it began.
function Get-All([string]$Name) {
    $began = foreach ($one in Get-Ours $app "$Name.exe") {
        try { [pscustomobject]@{ At = $one.Process.StartTime; Id = $one.Process.Id; Path = $one.Path } } catch { Write-Host "$Name ended" }
    }
    @($began | Sort-Object At)
}
function Get-One([string]$Name) { Get-All $Name | Select-Object -First 1 }
function Get-Ids([string]$Name) { @(Get-All $Name | ForEach-Object Id) -join ' ' }
function Stop-All([string]$Name) { Get-Ours $app "$Name.exe" | ForEach-Object { Stop-Process -InputObject $_.Process -Force } }

# The same programs, and something else beside them.
function New-Package([string]$Version, [string]$Broken) {
    $folder = Join-Path $work "package $Version"
    Copy-Item $Package $folder -Recurse
    Set-Content (Join-Path $folder 'version.txt') $Version
    Copy-Item "$env:SystemRoot\System32\whoami.exe" (Join-Path $folder $Broken) -Force
    $folder
}

# What the next update finds, in place of a release on GitHub.
function Publish([string]$Folder) {
    $version = Get-BundleVersion $Folder
    $name = "smixer-windows-$version.zip"
    Compress-Archive (Join-Path $Folder '*') "$web\$name"
    Set-Content "$web\SHA256SUMS" "$((Get-FileHash "$web\$name").Hash.ToLower())  $name"
    $files = foreach ($file in $name, 'SHA256SUMS') { @{ name = $file; browser_download_url = "http://127.0.0.1:8099/$file" } }
    @{ tag_name = "v$version"; assets = @($files) } | ConvertTo-Json -Depth 4 | Set-Content "$web\latest.json"
}
# As its task starts it, but now.
function Invoke-Update([string]$By, [string[]]$More = @()) {
    Invoke-Script "$root\app\$By\update.ps1" (@('-Root', $root, '-User', $user, '-Release', 'http://127.0.0.1:8099/latest.json', '-Now') + $More)
}

$web = Join-Path $work 'web'
$python = $null
try {
    New-Item -ItemType Directory -Force $work, $web, "$root\site" | Out-Null
    # The Dante devices stay on this computer: the engine's, whose task takes it from here, and the recorder's.
    [Environment]::SetEnvironmentVariable('DSTACK_TEST_LOOPBACK', '1', 'Machine')
    $env:DSTACK_TEST_LOOPBACK = '1'
    Copy-Item $Plugin "$root\site\astack-testplug.vst3"
    Set-Content "$root\site\site.toml" @'
[mixer]
rate = 96000
total_ms = 500.0
[[mixer.submaster]]
id = "speech"
name = "Speech"
[[mixer.strip]]
id = "voice"
name = "Voice"
submaster = "speech"
[[mixer.strip.insert]]
kind = "plugins"
[[mixer.strip.insert.plugin]]
file = "astack-testplug.vst3"
[[mixer.strip.source]]
id = "cable"
name = "Cable"
channels = ["Voice"]

[dante]
name = "smixer-ci"
state = "smixer-ci.toml"
address = "127.0.0.1"
[[dante.receive]]
label = "Voice"
source = "Voice@nobody"
[[dante.transmit]]
label = "Stream L"
[[dante.transmit]]
label = "Stream R"

[server]
port = 8490
start_engine = ["schtasks", "/run", "/tn", '\smixer\engine']
'@
    $site = (Get-FileHash "$root\site\site.toml").Hash
    $version = Get-BundleVersion $Package

    Write-Host '=== The release before, by its own installer'
    Assert ((Install $Before) -eq 0) 'it is installed'
    Wait-Until 'its engine is there and switched on' { Test-On }
    Wait-Until 'a plug-in runs in a process of its own' { @(Get-All 'smixer-engine').Count -ge 2 }
    '2468' | & "$root\app\0.30.1\smixer-server.exe" pin --data "$root\data" | Out-Host
    Assert ($LASTEXITCODE -eq 0) 'the PIN is taken'

    # As somebody records a service while the version changes: a program of ours without a task.
    Set-Content "$work\recorder.toml" @'
[dante]
name = "recorder-ci"
state = "recorder-ci.toml"
address = "127.0.0.1"
[[dante.receive]]
label = "Voice"
source = "Voice@nobody"
'@
    $recorder = Start-Process "$root\app\0.30.1\sx-record.exe" -PassThru -WindowStyle Hidden `
        -ArgumentList 'record', '--site', "`"$work\recorder.toml`"", '--out', "`"$work\recordings`""
    Wait-Until 'somebody records with a program of this version' { Test-Path "$work\recordings\*\*.wav" }

    Write-Host '=== It updates itself to this one'
    $engine = Get-Ids 'smixer-engine'
    Publish $Package
    $python = Start-Process python -ArgumentList '-m', 'http.server', '8099', '--bind', '127.0.0.1', '--directory', "`"$web`"" -PassThru
    Wait-Until 'the release can be fetched' {
        try { (Invoke-WebRequest 'http://127.0.0.1:8099/latest.json' -UseBasicParsing -TimeoutSec 3).StatusCode -eq 200 } catch { $false }
    }
    Assert ((Invoke-Update '0.30.1' '-LogonType', 'Interactive') -eq 0) 'it is done'
    Assert ((Get-CurrentVersion $app) -eq $version) 'the version is noted'
    Assert ((Get-Status).version -eq $version) 'the server is the new one'
    Wait-Until 'and has the engine' { Test-On }
    # Its task looks every minute whether it runs.
    Start-Sleep -Seconds 70
    Assert ((Get-Ids 'smixer-engine') -eq $engine) 'the engine and its plug-ins are the ones from before, and there is no second one'
    Assert (-not $recorder.HasExited) 'who records goes on'
    Wait-Until 'the new icon runs, alone' { $all = @(Get-All 'smixer-tray'); $all.Count -eq 1 -and $all[0].Path -like "$root\app\$version\*" }
    $tasks = @(Get-ScheduledTask -TaskPath '\smixer\')
    Assert (@($tasks.TaskName | Sort-Object) -join ' ' -eq 'engine server tray update') 'the tasks have the names of before'
    $other = @($tasks.Actions | Where-Object { "$($_.Execute) $($_.Arguments)" -notlike "*$root\app\$version\*" })
    Assert ($other.Count -eq 0) 'and all are of this version'
    $let = @(Get-NetFirewallRule -Group 'smixer' | Get-NetFirewallApplicationFilter | ForEach-Object Program | Sort-Object)
    $want = "$root\app\0.30.1\smixer-engine.exe", "$root\app\$version\smixer-engine.exe", "$root\app\$version\smixer-server.exe"
    Assert ("$let" -eq "$want") "the network reaches the engine that runs, the next one and the server: $let"
    Assert ((Get-FileHash "$root\site\site.toml").Hash -eq $site) 'the site file is as it was'
    $entered = Invoke-WebRequest "$api/login" -Method Post -Body '{"pin":"2468"}' -ContentType 'application/json' -UseBasicParsing
    Assert ($entered.StatusCode -eq 200) 'the PIN still opens the page'
    $page = Invoke-WebRequest 'http://127.0.0.1:8490/' -UseBasicParsing
    Assert ($page.Content -match 'sx-ui') 'which the server carries'

    Write-Host '=== The next start of the engine is the new version'
    Stop-All 'smixer-engine'
    Wait-Until 'there is another one' { $now = Get-One 'smixer-engine'; $now -and $now.Path -like "$root\app\$version\*" } 90
    Wait-Until 'the server has it' { $s = Get-Status; $s -and $s.state -eq 'on' -and $s.engine_version -eq $version }
    Wait-Until 'with its plug-in' { @(Get-All 'smixer-engine').Count -ge 2 }
    Assert (-not ((Get-Status).problems -match 'plug-ins')) 'and nothing is wrong with that'

    Write-Host '=== An update to a version whose server does not run'
    $engine = Get-Ids 'smixer-engine'
    Assert ($app.Update.Release -eq "https://api.github.com/repos/$env:GITHUB_REPOSITORY/releases/latest") 'updates come from the releases of this repository'
    Publish (New-Package '99.0.0' 'smixer-server.exe')
    Assert ((Invoke-Update $version) -ne 0) 'it is refused'
    $said = (Get-Content "$root\logs\install.log" -Raw) -split 'installing 99\.0\.0'
    Assert ($said.Count -eq 2 -and $said[1] -match 'going back to') 'after it was tried'
    Assert ($said[1] -notmatch 'stopping smixer-tray') 'the icon ended when it was asked'
    Assert ((Get-CurrentVersion $app) -eq $version) 'the version before is the current one'
    Assert ((Get-Status).version -eq $version) 'and its server answers'
    Wait-Until 'it has the engine' { Test-On }
    Assert ((Get-Ids 'smixer-engine') -eq $engine) 'which went on through all of it'
    Assert (-not $recorder.HasExited) 'as did who records'
    Stop-All 'sx-record'

    Write-Host '=== A version whose engine does not run'
    # Nothing may start the good one while the installation begins.
    foreach ($name in 'engine', 'server') { Disable-ScheduledTask -TaskPath '\smixer\' -TaskName $name | Out-Null }
    Stop-All 'smixer-server'
    Stop-All 'smixer-engine'
    Assert ((Install (New-Package $version 'smixer-engine.exe')) -eq 0) 'it is installed, because its page can say what is wrong'
    Assert ((Get-Status).problems -contains 'the engine does not run') 'and it does'
    Write-Host '=== All is well'
} catch {
    Get-ScheduledTask -TaskPath '\smixer\' -ErrorAction SilentlyContinue | Get-ScheduledTaskInfo |
        Format-Table TaskName, LastRunTime, LastTaskResult | Out-Host
    foreach ($log in Get-ChildItem (Join-Path $root 'logs') -ErrorAction SilentlyContinue) {
        Write-Host "--- $($log.Name)"
        Get-Content $log.FullName -Tail 60 | Out-Host
    }
    throw
} finally {
    if ($python) { Stop-Process -Id $python.Id -Force }
}
