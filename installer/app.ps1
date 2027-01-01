# What wstack-install installs of smixer on Windows. Plain ASCII, as Windows PowerShell 5.1 reads it.
#   app\<version>  the programs of a version, which only administrators may change
#   site           the site file (site.toml) and the settings of the plug-ins
#   data           what was set, the PIN and the logins
#   logs           what the programs say, and the installation
@{
    Name = 'smixer'
    Programs = @(
        # The sound: an engine that runs is left alone, with its plug-ins, which are further processes of
        # its program. The new version begins when somebody asks for it on the page, or with the next start.
        # Its task has this name in the site file too: the server starts it.
        @{
            Task = 'engine'; Exe = 'smixer-engine.exe'; Stays = $true; Listens = 'Any'
            Arguments = '--site "{root}\site\site.toml" --log "{root}\logs" --data "{root}\data"'
        }
        @{
            Task = 'server'; Exe = 'smixer-server.exe'; Listens = 'Any'
            Arguments = 'run --site "{root}\site\site.toml" --log "{root}\logs" --data "{root}\data"'
        }
        @{
            Task = 'tray'; Exe = 'smixer-tray.exe'; Always = $false; End = '--end'
            Arguments = '--site "{root}\site\site.toml" --log "{root}\logs"'
        }
    )
    # Started by people and by scripts: a recording of a service runs for hours.
    Others = 'sx-record.exe', 'sx-probe.exe', 'sx-render.exe'
    Port = @{ File = 'site\site.toml'; Section = 'server'; Key = 'port'; Default = 8490 }
    Folders = @{ 'site' = 'User'; 'data' = 'User'; 'logs' = 'User' }
    Prepare = {
        param($App)
        $site = Join-Path $App.Root 'site\site.toml'
        if (-not (Test-Path $site)) { throw "there is no site file: $site" }
    }
    # It works when the server answers. An engine that does not run is no reason to go back: the page
    # says what is wrong with it.
    Update = @{
        Release = 'https://api.github.com/repos/zbynekdrlik/smixer/releases/latest'
        File = 'smixer-windows-{version}.zip'
        Hours = 3, 5
    }
}
