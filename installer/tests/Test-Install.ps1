<#
.SYNOPSIS
  Installs smixer on a computer that is thrown away afterwards (a CI runner),
  with real tasks, and changes its version in every way there is.
.EXAMPLE
  Test-Install.ps1 -Package C:\package -Plugin C:\target\release\sx_testplug.dll
#>
param(
    [Parameter(Mandatory)] [string]$Package,
    [Parameter(Mandatory)] [string]$Plugin
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = 'C:\ProgramData\smixer'
$user = "$env:USERDOMAIN\$env:USERNAME"
$work = Join-Path $env:TEMP 'smixer-test'
$api = 'http://127.0.0.1:8490/api'
Import-Module (Join-Path $Package 'Smixer.psm1') -Force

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

function Get-Status { try { Invoke-RestMethod "$api/status" -TimeoutSec 3 } catch { $null } }
function Get-One([string]$Name) {
    # The plug-ins run in further processes of the engine's program. One that ends
    # meanwhile does not tell when it began.
    $began = foreach ($process in Get-Ours $root $Name) {
        try { [pscustomobject]@{ At = $process.StartTime; Process = $process } } catch { Write-Host "$Name $($process.Id) ended" }
    }
    $began | Where-Object At | Sort-Object At | Select-Object -First 1 -ExpandProperty Process
}

# The same programs as another version.
function New-Package([string]$Version) {
    $folder = Join-Path $work "package-$Version"
    Copy-Item $Package $folder -Recurse
    Set-Content (Join-Path $folder 'version.txt') $Version
    $folder
}

function Install([string]$Folder) {
    & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $Folder 'install.ps1') `
        -User $user -LogonType S4U | Out-Host
    $LASTEXITCODE
}

function Show-Logs {
    Get-ScheduledTask -TaskPath '\smixer\' -ErrorAction SilentlyContinue | Get-ScheduledTaskInfo |
        Format-Table TaskName, LastRunTime, LastTaskResult | Out-Host
    foreach ($log in Get-ChildItem (Join-Path $root 'logs') -ErrorAction SilentlyContinue) {
        Write-Host "--- $($log.Name)"
        Get-Content $log.FullName -Tail 60 | Out-Host
    }
}

try {
    New-Item -ItemType Directory -Force $work, "$root\site" | Out-Null
    # The engine's Dante device stays on this computer.
    [Environment]::SetEnvironmentVariable('DSTACK_TEST_LOOPBACK', '1', 'Machine')
    Copy-Item $Plugin "$root\site\sx-testplug.vst3"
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
file = "sx-testplug.vst3"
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
    $version = Get-PackageVersion $Package

    Write-Host '=== A program that ends while it is looked at'
    New-Item -ItemType Directory -Force "$root\app\1.0.0" | Out-Null
    & (Get-Module Smixer) {
        # It still has its path when it is looked at for the first time only.
        function script:Get-Process {
            $path = { $this.Looked++; if ($this.Looked -eq 1) { 'C:\ProgramData\smixer\app\1.0.0\smixer-engine.exe' } }
            [pscustomobject]@{ Looked = 0 } | Add-Member ScriptProperty Path $path -PassThru
        }
    }
    Assert (@(Get-Ours $root 'smixer-engine').Count -eq 1) 'it is found without a fault'
    Remove-OldVersions $root @('2.0.0')
    Assert (-not (Test-Path "$root\app\1.0.0")) 'and its version is not in use any more'
    Import-Module (Join-Path $Package 'Smixer.psm1') -Force

    Write-Host '=== The first installation'
    Assert ((Install $Package) -eq 0) 'it is installed'
    Assert ((Get-CurrentVersion $root) -eq $version) 'the version is noted'
    Wait-Until 'the engine is there and switched on' { $s = Get-Status; $s -and $s.engine_version -eq $version -and $s.state -eq 'on' }
    Assert ((Get-Status).version -eq $version) 'the server has the version of the package'
    Wait-Until 'its plug-in runs in a process of its own' { @(Get-Ours $root 'smixer-engine').Count -ge 2 }
    Assert (-not ((Get-Status).problems -match 'plug-ins')) 'nothing is wrong with the plug-ins'
    Assert ($null -ne (Get-One 'smixer-tray')) 'the icon runs'
    foreach ($log in 'engine', 'server', 'tray') {
        Assert (@(Get-ChildItem "$root\logs\$log.*.log").Count -eq 1) "the log of the $log is there"
    }
    $page = Invoke-WebRequest 'http://127.0.0.1:8490/' -UseBasicParsing
    Assert ($page.Content -match 'sx-ui') 'the server carries its page'
    $rights = (& icacls.exe "$root\app") -join "`n"
    Assert ($rights -match 'BUILTIN\\Users:\(OI\)\(CI\)\(RX\)') 'users may only read the programs'

    Write-Host '=== The PIN'
    # Not with Start-Process: it fails when the program has ended before it looks.
    '2468' | & "$root\app\$version\smixer-server.exe" pin --data "$root\data" | Out-Host
    Assert ($LASTEXITCODE -eq 0) 'the PIN is taken'
    $entered = Invoke-WebRequest "$api/login" -Method Post -Body '{"pin":"2468"}' -ContentType 'application/json' -UseBasicParsing
    Assert ($entered.StatusCode -eq 200) 'and opens the page'

    Write-Host '=== An engine that ends is started again'
    $engine = Get-One 'smixer-engine'
    Get-Ours $root 'smixer-engine' | Stop-Process -Force
    Wait-Until 'there is another engine' { $now = Get-One 'smixer-engine'; $now -and $now.Id -ne $engine.Id }
    Wait-Until 'the server has it' { $s = Get-Status; $s -and $s.state -eq 'on' }

    Write-Host '=== A new version leaves the engine alone'
    $engine = Get-One 'smixer-engine'
    $server = Get-One 'smixer-server'
    Assert ((Install (New-Package '99.0.0')) -eq 0) '99.0.0 is installed'
    Assert ((Get-One 'smixer-engine').Id -eq $engine.Id) 'the engine is the one from before'
    Assert ((Get-One 'smixer-server').Id -ne $server.Id) 'the server is a new one'
    Assert ((Get-One 'smixer-server').Path -like "$root\app\99.0.0\*") 'and is the one of the new version'
    Wait-Until 'the new server has the engine' { $s = Get-Status; $s -and $s.state -eq 'on' }
    # Its task looks every minute whether it runs.
    Start-Sleep -Seconds 70
    Assert ((Get-One 'smixer-engine').Id -eq $engine.Id) 'nobody started a second engine'
    Assert (Test-Path "$root\app\$version") 'the version before is kept'
    Get-Ours $root 'smixer-engine' | Stop-Process -Force
    Wait-Until 'the next engine is the new version' {
        $now = Get-One 'smixer-engine'; $now -and $now.Path -like "$root\app\99.0.0\*"
    }

    Write-Host '=== A version whose engine does not run'
    $silent = New-Package '99.0.1'
    Copy-Item "$env:SystemRoot\System32\whoami.exe" "$silent\smixer-engine.exe" -Force
    # Nothing may start the engine of before while the installation begins.
    foreach ($name in 'engine', 'server') { Disable-ScheduledTask -TaskPath '\smixer\' -TaskName $name | Out-Null }
    foreach ($name in 'smixer-server', 'smixer-engine') { Get-Ours $root $name | Stop-Process -Force }
    Assert ((Install $silent) -eq 0) 'it is installed, because its page can say what is wrong'
    Assert ((Get-Status).problems -contains 'the engine does not run') 'and it does'

    Write-Host '=== A version that does not run'
    $broken = New-Package '99.0.2'
    Copy-Item "$env:SystemRoot\System32\whoami.exe" "$broken\smixer-server.exe" -Force
    Assert ((Install $broken) -ne 0) 'it is refused'
    Assert ((Get-CurrentVersion $root) -eq '99.0.1') 'the version before is the current one'
    Assert ((Get-One 'smixer-server').Path -like "$root\app\99.0.1\*") 'and its server runs'
    Assert ((Get-Content "$root\failed.txt" -Raw) -eq '99.0.2') 'and it is noted that this one is no good'
    # Its engine was started, because none ran.
    Get-Ours $root 'smixer-engine' | Stop-Process -Force

    Write-Host '=== A release'
    $web = Join-Path $work 'web'
    New-Item -ItemType Directory $web | Out-Null
    $name = 'smixer-windows-99.0.3.zip'
    Compress-Archive (Join-Path (New-Package '99.0.3') '*') "$web\$name"
    $files = foreach ($file in $name, 'SHA256SUMS') { @{ name = $file; browser_download_url = "http://127.0.0.1:8099/$file" } }
    @{ tag_name = 'v99.0.3'; assets = @($files) } | ConvertTo-Json -Depth 4 | Set-Content "$web\latest.json"
    $python = Start-Process python -ArgumentList '-m', 'http.server', '8099', '--bind', '127.0.0.1', '--directory', $web -PassThru
    $update = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', "$root\app\99.0.1\update.ps1",
        '-User', $user, '-LogonType', 'S4U', '-Release', 'http://127.0.0.1:8099/latest.json', '-Now')
    try {
        Wait-Until 'the release can be fetched' {
            try { (Invoke-WebRequest 'http://127.0.0.1:8099/latest.json' -UseBasicParsing -TimeoutSec 3).StatusCode -eq 200 } catch { $false }
        }
        Set-Content "$web\SHA256SUMS" "$('0' * 64)  $name"
        $begun = Get-Date
        & powershell.exe @update | Out-Host
        $took = ((Get-Date) - $begun).TotalSeconds
        Assert ($LASTEXITCODE -ne 0) 'a file that is not what the release says is refused'
        $why = Get-Content "$root\logs\install.log" -Tail 1
        Assert ($why -match 'is not what the release says') "for that reason: $why"
        $least = (Get-Item "$web\$name").Length / 2MB * 0.8
        Assert ($took -ge $least) "it was fetched slowly, in $took and not less than $least seconds"
        Assert ((Get-CurrentVersion $root) -eq '99.0.1') 'and nothing changed'
        Set-Content "$web\SHA256SUMS" "$((Get-FileHash "$web\$name").Hash.ToLower())  $name"
        & powershell.exe @update | Out-Host
        Assert ($LASTEXITCODE -eq 0) 'the right one is installed'
    } finally {
        Stop-Process -Id $python.Id -Force
    }
    Assert ((Get-CurrentVersion $root) -eq '99.0.3') 'it is the current version'
    Assert ((Get-One 'smixer-server').Path -like "$root\app\99.0.3\*") 'and its server runs'
    Wait-Until 'its engine runs' { $s = Get-Status; $s -and $s.state -eq 'on' }
    $kept = @(Get-ChildItem "$root\app" -Directory | ForEach-Object Name | Sort-Object)
    Assert (($kept -join ' ') -eq '99.0.1 99.0.3') "only it and the one before are kept: $kept"

    Write-Host '=== What a loss of power or somebody else may leave'
    $current = Join-Path $root 'current.txt'
    foreach ($bytes in @(), (New-Object byte[] 6)) {
        [IO.File]::WriteAllBytes($current, [byte[]]$bytes)
        Assert ((Get-CurrentVersion $root) -eq '') 'a damaged note says nothing'
        Assert (Test-Newer (Get-CurrentVersion $root) '0.0.1') 'and any version may take its place'
    }
    Set-Content $current '99.0.3' -NoNewline
    $rights = (& icacls.exe $root) -join "`n"
    Assert ($rights -match 'BUILTIN\\Users:\(OI\)\(CI\)\(RX\)' -and $rights -notmatch '\(I\)') 'users add nothing beside our folders'
    # A folder of the user that leads to the programs would give them away.
    Remove-Item "$root\downloads" -Recurse -Force
    New-Item -ItemType Junction "$root\downloads" -Target "$root\app" | Out-Null
    Assert ((Install (New-Package '99.0.4')) -ne 0) 'a folder that leads elsewhere is refused'
    $rights = (& icacls.exe "$root\app") -join "`n"
    Assert ($rights -match 'BUILTIN\\Users:\(OI\)\(CI\)\(RX\)') 'and the programs keep their rights'
    Write-Host '=== All is well'
} catch {
    Show-Logs
    throw
}
