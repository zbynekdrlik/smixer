# What install.ps1 and update.ps1 do. Windows PowerShell 5.1, ASCII only.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$script:Tasks = '\smixer\'
$script:Rules = 'smixer'

function Write-Log([string]$Root, [string]$Message) {
    $line = '{0:yyyy-MM-ddTHH:mm:ss} {1}' -f (Get-Date), $Message
    Write-Host $line
    $logs = Join-Path $Root 'logs'
    New-Item -ItemType Directory -Force $logs | Out-Null
    Add-Content -Path (Join-Path $logs 'install.log') -Value $line
}

# The version of the programs in $Folder.
function Get-PackageVersion([string]$Folder) {
    $version = (Get-Content (Join-Path $Folder 'version.txt') -Raw).Trim()
    if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "'$version' in $Folder is no version" }
    $version
}

# The version installed last; '' when there is none, and when the note of it was
# damaged, as by a loss of power.
function Get-CurrentVersion([string]$Root) {
    $file = Join-Path $Root 'current.txt'
    $version = if (Test-Path $file) { "$(Get-Content $file -Raw)".Trim() } else { '' }
    if ($version -match '^\d+\.\d+\.\d+$') { $version } else { '' }
}

function Get-Sid([string]$User) {
    (New-Object Security.Principal.NTAccount $User).Translate([Security.Principal.SecurityIdentifier]).Value
}

# Gives $Folder to administrators and the system, and to $Grants besides
# ("*<SID>:<rights>"), whatever the folder above it allows.
function Protect-Folder([string]$Folder, [string[]]$Grants) {
    New-Item -ItemType Directory -Force $Folder | Out-Null
    # One that leads elsewhere would give that place away.
    if ((Get-Item $Folder -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "$Folder is a link" }
    $all = @('*S-1-5-18:(OI)(CI)F', '*S-1-5-32-544:(OI)(CI)F') + $Grants
    $said = & icacls.exe $Folder /inheritance:r /grant:r $all
    if ($LASTEXITCODE -ne 0) { throw "icacls ${Folder}: $said" }
}

# A system task runs the scripts under app, so nobody else may write there.
function Initialize-Folders([string]$Root, [string]$User) {
    $sid = Get-Sid $User
    Protect-Folder $Root @('*S-1-5-32-545:(OI)(CI)RX')
    Protect-Folder (Join-Path $Root 'app') @('*S-1-5-32-545:(OI)(CI)RX')
    Protect-Folder (Join-Path $Root 'downloads') @()
    foreach ($name in 'site', 'data', 'logs') {
        Protect-Folder (Join-Path $Root $name) @("*${sid}:(OI)(CI)M")
    }
}

# Copies the programs beside the other versions. A file that is there already
# may be in use and stays.
function Copy-App([string]$Source, [string]$Root, [string]$Version) {
    $app = Join-Path $Root "app\$Version"
    New-Item -ItemType Directory -Force $app | Out-Null
    foreach ($file in Get-ChildItem $Source -File) {
        $to = Join-Path $app $file.Name
        if ((Test-Path $to) -and (Get-FileHash $to).Hash -eq (Get-FileHash $file.FullName).Hash) { continue }
        Copy-Item $file.FullName $to -Force
    }
}

# Our processes: those of the program $Name, of any version. One that ends has
# no path any more, so that is looked at once.
function Get-Ours([string]$Root, [string]$Name) {
    $app = (Join-Path $Root 'app') + '\'
    @(Get-Process -Name $Name -ErrorAction SilentlyContinue |
        Where-Object { "$($_.Path)".StartsWith($app, [StringComparison]::OrdinalIgnoreCase) })
}

function Stop-Ours([string]$Root, [string]$Name) {
    foreach ($process in Get-Ours $Root $Name) {
        Stop-Process -InputObject $process -Force
        if (-not $process.WaitForExit(15000)) { throw "$Name $($process.Id) does not end" }
    }
}

# Registers a program as a task in the session of $User. With -Again it is
# started whenever it does not run.
function Register-Program(
    [string]$Name, [string]$Exe, [string]$Arguments, [string]$User, [string]$LogonType, [switch]$Again
) {
    $triggers = @(New-ScheduledTaskTrigger -AtLogOn -User $User)
    if ($Again) {
        $triggers += New-ScheduledTaskTrigger -Once -At (Get-Date) -RepetitionInterval (New-TimeSpan -Minutes 1)
    }
    # The usual priority of a task is below normal.
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -DontStopOnIdleEnd -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew -Priority 4
    $action = New-ScheduledTaskAction -Execute $Exe -Argument $Arguments -WorkingDirectory (Split-Path $Exe)
    $principal = New-ScheduledTaskPrincipal -UserId $User -LogonType $LogonType -RunLevel Limited
    Register-ScheduledTask -TaskPath $script:Tasks -TaskName $Name -Action $action -Trigger $triggers `
        -Principal $principal -Settings $settings -Force | Out-Null
    # The server, which has no rights of an administrator, starts the engine.
    $service = New-Object -ComObject Schedule.Service
    $service.Connect()
    $task = $service.GetFolder($script:Tasks.TrimEnd('\')).GetTask($Name)
    $task.SetSecurityDescriptor($task.GetSecurityDescriptor(4) + "(A;;GRGX;;;$(Get-Sid $User))", 0)
}

function Register-Update([string]$App, [string]$Root, [string]$User, [string]$LogonType) {
    $arguments = '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "{0}" -User "{1}" -Root "{2}" -LogonType {3}' -f
        (Join-Path $App 'update.ps1'), $User, $Root, $LogonType
    $action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument $arguments
    $hourly = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(10) -RepetitionInterval (New-TimeSpan -Hours 1)
    $principal = New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -StartWhenAvailable -ExecutionTimeLimit (New-TimeSpan -Minutes 30) -MultipleInstances IgnoreNew
    Register-ScheduledTask -TaskPath $script:Tasks -TaskName 'update' -Action $action -Trigger $hourly `
        -Principal $principal -Settings $settings -Force | Out-Null
}

# Lets the network reach the page and the Dante devices of all engines that may
# run: this version's and one that still does.
function Set-Firewall([string]$Root, [string]$App, [int]$Port) {
    $before = @(Get-NetFirewallRule -Group $script:Rules -ErrorAction SilentlyContinue)
    $open = @{ Group = $script:Rules; Direction = 'Inbound'; Action = 'Allow'; Profile = 'Any' }
    New-NetFirewallRule @open -DisplayName 'smixer page' -Protocol TCP -LocalPort $Port | Out-Null
    $engines = @(Join-Path $App 'smixer-engine.exe') + @(Get-Ours $Root 'smixer-engine' | ForEach-Object Path)
    foreach ($engine in $engines | Where-Object { $_ } | Sort-Object -Unique) {
        New-NetFirewallRule @open -DisplayName 'smixer engine' -Program $engine | Out-Null
    }
    # Only now: the engine that plays is never without a rule.
    if ($before) { $before | Remove-NetFirewallRule }
}

# The port of the page: `port` in the section [server] of the site file.
function Get-PagePort([string]$Site) {
    $section = ''
    foreach ($line in Get-Content $Site) {
        if ($line -match '^\s*\[+([^\]]+)\]') { $section = $Matches[1].Trim() }
        elseif ($section -eq 'server' -and $line -match '^\s*port\s*=\s*(\d+)') { return [int]$Matches[1] }
    }
    8490
}

# Waits until the server of $Version answers.
function Wait-Server([int]$Port, [string]$Version, [int]$Seconds = 60) {
    $end = (Get-Date).AddSeconds($Seconds)
    $said = 'nothing'
    while ((Get-Date) -lt $end) {
        try {
            $status = Invoke-RestMethod "http://127.0.0.1:$Port/api/status" -TimeoutSec 3
            if ($status.app -eq 'smixer') { return $status }
            $said = "it is $($status.app)"
        } catch {
            $said = $_.Exception.Message
        }
        Start-Sleep -Milliseconds 500
    }
    throw "the server $Version does not answer on port ${Port}: $said"
}

# Has everything but a running engine change to $Version.
function Use-Version([string]$Root, [string]$User, [string]$LogonType, [string]$Version) {
    $app = Join-Path $Root "app\$Version"
    $site = Join-Path $Root 'site\site.toml'
    $logs = Join-Path $Root 'logs'
    $port = Get-PagePort $site
    $common = '--site "{0}" --log "{1}"' -f $site, $logs
    $data = '--data "{0}"' -f (Join-Path $Root 'data')
    $as = @{ User = $User; LogonType = $LogonType }
    Register-Program @as -Again -Name 'engine' -Exe (Join-Path $app 'smixer-engine.exe') -Arguments "$common $data"
    Register-Program @as -Again -Name 'server' -Exe (Join-Path $app 'smixer-server.exe') -Arguments "run $common $data"
    Register-Program @as -Name 'tray' -Exe (Join-Path $app 'smixer-tray.exe') -Arguments $common
    Register-Update -App $app -Root $Root -User $User -LogonType $LogonType
    Set-Firewall -Root $Root -App $app -Port $port
    foreach ($name in 'smixer-tray', 'smixer-server') { Stop-Ours $Root $name }
    $start = @('server', 'tray')
    if (-not (Get-Ours $Root 'smixer-engine')) { $start = @('engine') + $start }
    foreach ($name in $start) { Start-Task $name }
    $status = Wait-Server -Port $port -Version $Version
    if (-not (Get-Ours $Root 'smixer-server' | Where-Object { $_.Path -like "$app\*" })) {
        throw "the server that answers is not the one of $Version"
    }
    # The server does not name an engine that it does not have.
    $engine = $status.PSObject.Properties['engine_version']
    Write-Log $Root "the server $($status.version) answers, the engine is '$(if ($engine) { $engine.Value })'"
}

# Starts a task once its last run is over: before that Windows does nothing.
function Start-Task([string]$Name) {
    $end = (Get-Date).AddSeconds(15)
    while ((Get-ScheduledTask -TaskPath $script:Tasks -TaskName $Name).State -eq 'Running') {
        if ((Get-Date) -ge $end) { return }
        Start-Sleep -Milliseconds 200
    }
    Start-ScheduledTask -TaskPath $script:Tasks -TaskName $Name
}

# Removes the versions nobody needs: not in $Keep, and nothing of them runs.
function Remove-OldVersions([string]$Root, [string[]]$Keep) {
    $running = foreach ($name in 'smixer-engine', 'smixer-server', 'smixer-tray') { Get-Ours $Root $name }
    $used = @($running | ForEach-Object Path | Where-Object { $_ } | ForEach-Object { Split-Path (Split-Path $_) -Leaf })
    foreach ($folder in Get-ChildItem (Join-Path $Root 'app') -Directory) {
        if ($Keep -contains $folder.Name -or $used -contains $folder.Name) { continue }
        Remove-Item $folder.FullName -Recurse -Force
        Write-Log $Root "$($folder.Name) is removed"
    }
}

# Whether $Candidate is to take the place of $Current.
function Test-Newer([string]$Current, [string]$Candidate) {
    $Candidate -match '^\d+\.\d+\.\d+$' -and (-not $Current -or [version]$Candidate -gt [version]$Current)
}

# The hash of the file $Name in the text of a SHA256SUMS.
function Get-Sum([string]$Sums, [string]$Name) {
    foreach ($line in $Sums -split "`n") {
        $hash, $file = $line.Trim() -split '\s+\*?', 2
        if ($file -eq $Name) { return $hash }
    }
    throw "there is no sum for $Name"
}

Export-ModuleMember -Function Write-Log, Get-PackageVersion, Get-CurrentVersion, Initialize-Folders, Copy-App, `
    Get-Ours, Use-Version, Remove-OldVersions, Get-PagePort, Wait-Server, Test-Newer, Get-Sum
