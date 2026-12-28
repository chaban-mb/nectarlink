# SPDX-License-Identifier: GPL-3.0-or-later
# Additional permission: LICENSES/APP-STORE-EXCEPTION.md
<#
.SYNOPSIS
  Whole updates with builds that don't work: the real setup and the real updater, with a small
  stand-in for the app (desktop/update/examples/fake_app.rs), a feed in a folder and a key made for
  the test. For .github/workflows/updater.yml (needs admin; installs and removes NectarLink and
  adds an account), never for a PC somebody uses.

.DESCRIPTION
  -Part picks what to run, so parts can go on machines of their own:
  trial     builds that crash, hang, miss a DLL or can't use the data when they're tried
  return    builds that only fail once installed: the version before comes back, nightlies too
  refused   asking to go back when that isn't allowed, also from another account
  cut-off   the updater ended at each step of the swap, and of the way back; from a PC with no
            updater yet; with a file held when it goes on; setup ended after the swap
  held      a file another program has open, and a full drive
#>
param(
    [Parameter(Mandatory)]
    [ValidateSet('trial', 'return', 'refused', 'cut-off', 'held')]
    [string]$Part,
    # nectarlink-updater.exe and fake_app.exe, built with the feature test-feed.
    [Parameter(Mandatory)][string]$Updater,
    [Parameter(Mandatory)][string]$FakeApp
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if (-not $env:CI) { throw 'this installs and removes NectarLink: only for CI' }
$repo = Split-Path -Parent $PSScriptRoot
$work = Join-Path $env:RUNNER_TEMP 'updater-test'
New-Item -ItemType Directory -Force $work | Out-Null
$dir = Join-Path $env:ProgramFiles 'Nectarlink'
$exe = Join-Path $dir 'nectarlink-desktop.exe'
$data = Join-Path $env:LOCALAPPDATA 'Nectarlink'
$shared = Join-Path $env:ProgramData 'Nectarlink'
$feedDir = 'C:\nectarlink-test-feed'
$key = 'HKLM:\Software\Nectarlink'
$uninstallKey = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Nectarlink'
$makensis = (Get-Command makensis -ErrorAction SilentlyContinue).Source
if (-not $makensis) { $makensis = Join-Path ${env:ProgramFiles(x86)} 'NSIS\makensis.exe' }
$old = '0.1.9'
$oldestOk = (Get-Content (Join-Path $repo '.github\scripts\oldest-ok.txt') -Raw).Trim()

function Check($what, [bool]$ok) {
    if (-not $ok) { throw "FAILED: $what" }
    Write-Host "  ok: $what"
}
function WaitFor($what, [int]$seconds, [scriptblock]$done) {
    $deadline = (Get-Date).AddSeconds($seconds)
    while (-not (& $done)) {
        if ((Get-Date) -gt $deadline) { throw "FAILED: $what (not within $seconds s)" }
        Start-Sleep -Milliseconds 300
    }
    Write-Host "  ok: $what"
}
function Value([string]$name, [string]$from = $key) {
    $item = Get-ItemProperty $from -ErrorAction SilentlyContinue
    if ($item -and $item.PSObject.Properties[$name]) { $item.$name }
}
function Installed { Value 'DisplayVersion' $uninstallKey }
function Result { try { Get-Content (Join-Path $dir 'update-result.json') -Raw | ConvertFrom-Json } catch { $null } }
function HasTask([string]$name) { $null -ne (Get-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue) }
function Running { @(Get-Process nectarlink-desktop -ErrorAction SilentlyContinue | Where-Object Path -eq $exe) }
function StopApps { Get-Process nectarlink-desktop, nectarlink-updater* -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue }

# Setup for a version that behaves as given. Built once.
$script:made = @{}
function Setup([string]$version, [string]$trial = 'ok', [string]$run = 'ok', [string]$canUse = '0', [int]$megabytes = 1, [switch]$MissingDll, [string]$oldest = $oldestOk) {
    $id = "$version-$trial-$run-$canUse-$megabytes-$MissingDll-$oldest"
    if ($script:made[$id]) { return $script:made[$id] }
    $stage = Join-Path $work "stage-$id"
    New-Item -ItemType Directory -Force (Join-Path $stage 'platforms') | Out-Null
    Copy-Item $FakeApp (Join-Path $stage 'nectarlink-desktop.exe')
    if ($MissingDll) {
        # The same program, but one of the DLLs it's linked to has another name.
        $bytes = [IO.File]::ReadAllBytes((Join-Path $stage 'nectarlink-desktop.exe'))
        $text = [Text.Encoding]::Latin1.GetString($bytes)
        $at = $text.IndexOf('advapi32.dll', [StringComparison]::OrdinalIgnoreCase)
        if ($at -lt 0) { throw 'the stand-in has no DLL to leave out' }
        $bytes[$at] = [byte][char]'x'
        [IO.File]::WriteAllBytes((Join-Path $stage 'nectarlink-desktop.exe'), $bytes)
    }
    Set-Content (Join-Path $stage 'version.txt') $version
    Set-Content (Join-Path $stage 'behaviour.txt') "trial=$trial", "run=$run", "data=$canUse"
    Set-Content (Join-Path $stage 'Qt6Core.dll') "core of $version"
    Set-Content (Join-Path $stage 'platforms\qwindows.dll') "platform of $version"
    # A file only this version has: going back takes it out.
    Set-Content (Join-Path $stage "only-in-$version.dll") $version
    # Each kind of build in a folder of its own: they have the same name.
    New-Item -ItemType Directory -Force (Join-Path $work "setup-$id") | Out-Null
    $out = Join-Path $work "setup-$id\Nectarlink-$version-x64-setup.exe"
    & $makensis /V2 "/DVERSION=$(($version -split '-')[0])" /DBUILD=999 "/DDISPLAY_VERSION=$version" /DARCH=x64 "/DSTAGE=$stage" `
        "/DUNPACKED_MB=$megabytes" "/DUPDATER=$Updater" /DUPDATER_NAME=nectarlink-updater-test.exe "/DOLDEST_OK=$oldest" "/DICON=$script:icon" `
        "/DOUTFILE=$out" (Join-Path $repo 'desktop\installer\nectarlink.nsi') | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "makensis failed for $id" }
    $script:made[$id] = $out
    $out
}
# Any icon will do.
Add-Type -AssemblyName System.Drawing
$script:icon = Join-Path $work 'test.ico'
$stream = [IO.File]::Create($script:icon)
[Drawing.SystemIcons]::Application.Save($stream)
$stream.Dispose()

# Has the feed offer that setup, and leaves it where the app downloads it to.
function Offer([string]$setup, [string]$oldest = $oldestOk) {
    $name = Split-Path $setup -Leaf
    $version = $name -replace '^Nectarlink-(.+)-x64-setup\.exe$', '$1'
    $channel = if ($version -like '*-nightly.*') { 'nightly' } else { 'stable' }
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $feed = @{
        schema = 1; channel = $channel; version = $version; notes = "https://github.com/thtbee/nectarlink/releases/tag/v$version"
        files = @(@{ name = $name; url = "https://github.com/thtbee/nectarlink/releases/download/v$version/$name"
                sha256 = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower(); size = (Get-Item $setup).Length })
        oldest_ok = $oldest; seq = $now; signed_at = $now
    } | ConvertTo-Json -Depth 5
    $plain = Join-Path $work 'feed.json'
    [IO.File]::WriteAllText($plain, $feed)
    & $FakeApp --sign $channel $plain
    if ($LASTEXITCODE -ne 0) { throw "can't sign the feed" }
    Copy-Item $setup (Join-Path $shared 'updates')
}

# A PC with the old version, its data, and the app running.
function Fresh([string]$canUse = '0') {
    StopApps
    if (Test-Path (Join-Path $dir 'uninstall.exe')) {
        Start-Process (Join-Path $dir 'uninstall.exe') -ArgumentList '/S' -Wait
        WaitFor 'the last test is uninstalled' 60 { -not (Test-Path $dir) }
    }
    Remove-Item -Recurse -Force $data, $shared, $feedDir -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $data, $feedDir | Out-Null
    Set-Content (Join-Path $data 'data.txt') 'mine'
    $run = Start-Process (Setup $old -canUse $canUse) -ArgumentList '/S' -Wait -PassThru
    Check "$old is installed" ($run.ExitCode -eq 0 -and (Installed) -eq $old)
    Set-Content (Join-Path $shared 'update-channel') $(if ($old -like '*-nightly.*') { 'nightly' } else { 'stable' })
    Start-Process $exe
    WaitFor 'it runs' 20 { (Running).Count -eq 1 }
}
# What **Update** does, until the updater said how it ended.
function Update {
    & $exe --update | ForEach-Object { Write-Host "    $_" }
    WaitFor 'the update ended' 120 { $r = Result; $r -and $r.outcome -notin 'installing', 'unpacking', 'unpacked' }
}
# Starts the task with something asked for, and waits until it's done.
function AskTask([string]$ask) {
    if ($ask) { Set-Content (Join-Path $shared 'update-ask') $ask -NoNewline }
    Start-ScheduledTask -TaskName 'Nectarlink Update'
    Start-Sleep 1
    WaitFor 'the task is done' 120 { (Get-ScheduledTask -TaskName 'Nectarlink Update').State -ne 'Running' }
}
# Exactly the files of a version are there, and nothing of another.
function CheckWhole([string]$version) {
    $only = @(Get-ChildItem $dir -Filter 'only-in-*' | ForEach-Object Name)
    Check "every file is $version's" ((Get-Content (Join-Path $dir 'version.txt')) -eq $version -and
        (Get-Content (Join-Path $dir 'Qt6Core.dll')) -eq "core of $version" -and
        (Get-Content (Join-Path $dir 'platforms\qwindows.dll')) -eq "platform of $version" -and
        $only.Count -eq 1 -and $only[0] -eq "only-in-$version.dll")
    $left = @('new', 'new.version', 'undone', 'update.busy' | Where-Object { Test-Path (Join-Path $dir $_) })
    Check "nothing is left over ($($left -join ', '))" ($left.Count -eq 0 -and -not (HasTask 'Nectarlink Finish Update') -and $null -eq (Value 'Updating'))
}
# What makes the next update possible, and the way back.
function CheckRegistered {
    $updater = Value 'Updater'
    Check 'its updater is registered' ($updater -and (Test-Path $updater) -and (HasTask 'Nectarlink Update'))
}
function CheckOldStays([string]$what) {
    Check "${what}: $old is still installed" ((Installed) -eq $old)
    CheckWhole $old
    Check 'and still runs' ((Running).Count -ge 1)
    Check 'its data is as it was' ((Get-Content (Join-Path $data 'data.txt')) -eq 'mine' -and -not (Test-Path (Join-Path $data 'trial')))
}

switch ($Part) {
    'trial' {
        foreach ($case in @(
                @{ Name = 'a build that crashes at once'; Args = @{ trial = 'crash' } },
                @{ Name = 'a build that hangs'; Args = @{ trial = 'hang' } },
                @{ Name = "a build that can't upgrade the data"; Args = @{ trial = 'database' } },
                @{ Name = 'a build that misses a DLL'; Args = @{ MissingDll = $true } })) {
            Write-Host "== $($case.Name)"
            Fresh
            $arguments = $case.Args
            Offer (Setup '0.1.10' @arguments)
            Update
            Check 'the result says so' ((Result).outcome -eq 'trial' -and (Result).to -eq '0.1.10')
            CheckOldStays $case.Name
        }
        Write-Host '== nobody there to try it'
        Fresh
        Offer (Setup '0.1.10')
        Start-ScheduledTask -TaskName 'Nectarlink Update'
        WaitFor 'it is unpacked' 60 { (Result).outcome -eq 'unpacked' }
        WaitFor 'the task gives up' 240 { (Result).outcome -eq 'no_answer' }
        WaitFor 'and is done' 30 { (Get-ScheduledTask -TaskName 'Nectarlink Update').State -ne 'Running' }
        CheckOldStays 'nobody there'
    }
    'return' {
        foreach ($run in 'crash', 'hang') {
            Write-Host "== a build that passes its trial and then: $run"
            Fresh
            Offer (Setup '0.1.10' -run $run)
            Update
            WaitFor "$old comes back by itself" 180 { (Result).outcome -eq 'went_back' }
            WaitFor 'and is recorded' 30 { (Installed) -eq $old -and $null -eq (Value 'Updating') }
            WaitFor 'and opened' 60 { (Running).Count -ge 1 }
            Start-Sleep 3
            CheckOldStays 'after going back'
            $starts = @(Get-Content (Join-Path $data 'starts.txt') | Where-Object { $_ -like '0.1.10 *' })
            Check "after three starts ($($starts.Count))" ($starts.Count -eq 3)
            AskTask ''
            Check 'nothing watches any more' (-not (HasTask 'Nectarlink Watch Update'))
            Check "the bad version isn't installed again" ((Result).outcome -eq 'refused' -and (Installed) -eq $old)
        }
        Write-Host '== and the next one is'
        Offer (Setup '0.1.11')
        Update
        Check '0.1.11 is installed' ((Installed) -eq '0.1.11' -and (Result).outcome -eq 'worked')
        CheckWhole '0.1.11'
        WaitFor 'it runs well, and nothing watches it any more' 60 { (Value 'RanWell') -eq 1 -and -not (HasTask 'Nectarlink Watch Update') }
        Check "$old is kept" ((Value 'Previous') -eq $old -and (Get-Content (Join-Path $dir 'previous\version.txt')) -eq $old)

        Write-Host '== Go back'
        AskTask "back $old"
        Check "$old is back because the user wanted it" ((Result).outcome -eq 'taken_back' -and (Installed) -eq $old)
        CheckWhole $old

        Write-Host '== nightlies of one version'
        $old = '0.1.9-nightly.1'
        Fresh
        Offer (Setup '0.1.9-nightly.2' -run 'crash')
        Update
        WaitFor "$old comes back by itself" 180 { (Result).outcome -eq 'went_back' }
        WaitFor 'and is recorded' 30 { (Installed) -eq $old -and $null -eq (Value 'Updating') }
        WaitFor 'and opened' 60 { (Running).Count -ge 1 }
        CheckOldStays 'after going back'
        Offer (Setup '0.1.9-nightly.3')
        Update
        WaitFor '0.1.9-nightly.3 runs well' 60 { (Installed) -eq '0.1.9-nightly.3' -and (Value 'RanWell') -eq 1 }
        AskTask "back $old"
        Check "$old is back because the user wanted it" ((Result).outcome -eq 'taken_back' -and (Installed) -eq $old)
        CheckWhole $old
        $old = '0.1.9'

        Write-Host "== the version before can't use the data"
        Fresh -canUse '1'
        Offer (Setup '0.1.10' -run 'crash')
        Update
        WaitFor 'it gives up' 120 { $s = Get-Content (Join-Path $data 'update-watch.json') -Raw -ErrorAction SilentlyContinue; $s -and ($s | ConvertFrom-Json).no_way_back }
        Check 'and the new version stays' ((Installed) -eq '0.1.10')
    }
    'refused' {
        Fresh
        Offer (Setup '0.1.10')
        Update
        WaitFor 'it runs well' 60 { (Value 'RanWell') -eq 1 }
        function Refused($what) {
            Check "$what is refused" ((Installed) -eq '0.1.10' -and (Get-Content (Join-Path $dir 'version.txt')) -eq '0.1.10')
        }
        foreach ($ask in 'back 0.1.7', 'back 0.1.8', 'back 0.1.10', "failed $old", 'back ..\..\x', ('back ' + '0' * 500)) {
            AskTask $ask
            Refused "'$($ask.Substring(0, [Math]::Min(20, $ask.Length)))'"
        }
        Write-Host '== below oldest_ok'
        Offer (Setup '0.1.10') '0.1.10'
        AskTask "back $old"
        Refused 'a version with a hole that was fixed since'
        # An older feed that doesn't say so any more changes nothing.
        Offer (Setup '0.1.10') '0.1.9'
        AskTask "back $old"
        Refused 'also after the feed forgets it'
        Remove-ItemProperty $key OldestOk

        Write-Host '== asked too long ago'
        $ask = Join-Path $shared 'update-ask'
        Set-Content $ask "back $old" -NoNewline
        (Get-Item $ask).LastWriteTimeUtc = [DateTime]::UtcNow.AddMinutes(-5)
        AskTask ''
        Refused 'a question nobody waits for any more'
        Check 'and it is gone' (-not (Test-Path $ask))

        Write-Host '== another account may ask, for the same and no more'
        $password = "Nl-$([Guid]::NewGuid())"
        New-LocalUser 'nltest' -Password (ConvertTo-SecureString $password -AsPlainText -Force) | Out-Null
        Add-LocalGroupMember -SID 'S-1-5-32-545' -Member 'nltest' -ErrorAction SilentlyContinue
        $other = [pscredential]::new('nltest', (ConvertTo-SecureString $password -AsPlainText -Force))
        function AsOther([string]$command) {
            $run = Start-Process cmd.exe -ArgumentList "/d /c $command" -Credential $other -WorkingDirectory 'C:\' -Wait -PassThru
            $run.ExitCode
        }
        Check "it can't change what's installed" ((AsOther "echo x > `"$dir\version.txt`"") -ne 0)
        Check "nor what's kept" ((AsOther "echo x > `"$dir\previous\version.txt`"") -ne 0)
        Check 'nor what the updater goes by' ((AsOther 'reg add HKLM\Software\Nectarlink /v Previous /d 0.1.7 /f /reg:64') -ne 0)
        AsOther "echo back 0.1.7> `"$shared\update-ask`" & schtasks /Run /TN `"Nectarlink Update`"" | Out-Null
        Start-Sleep 2
        WaitFor 'the task is done' 60 { (Get-ScheduledTask -TaskName 'Nectarlink Update').State -ne 'Running' }
        Refused 'another version asked for by another account'

        Write-Host '== after its time'
        Set-ItemProperty $key PreviousUntil ([string]([DateTimeOffset]::UtcNow.ToUnixTimeSeconds() - 1))
        AskTask "back $old"
        Refused 'after 14 days'
        Check 'and the old version is gone' (-not (Test-Path (Join-Path $dir 'previous')) -and $null -eq (Value 'Previous'))

        Write-Host '== a fixed version installed by hand, with no feed to read'
        Fresh
        StopApps
        Start-Process (Setup '0.1.10' -oldest '0.1.10') -ArgumentList '/S' -Wait
        Check "0.1.10 is installed and $old is kept" ((Installed) -eq '0.1.10' -and (Value 'Previous') -eq $old)
        Remove-Item (Join-Path $feedDir '*.sig.json') -ErrorAction SilentlyContinue
        AskTask "back $old"
        Refused 'the version with the hole'
    }
    'cut-off' {
        # The app is stopped first: what's tested is the updater, ended with nothing cleaned up.
        function CutOff([string]$what, [scriptblock]$start, [string]$then, [int[]]$steps = 0..39) {
            foreach ($step in $steps) {
                Fresh *> $null
                & $before
                Set-Content (Join-Path $feedDir 'stop-after') $step
                & $start
                $stopped = -not (Test-Path (Join-Path $feedDir 'stop-after'))
                Remove-Item (Join-Path $feedDir 'stop-after') -ErrorAction SilentlyContinue
                if ($stopped) {
                    Check "$what cut off at step ${step}: the task that finishes it is there" (HasTask 'Nectarlink Finish Update')
                    StopApps
                    Start-ScheduledTask -TaskName 'Nectarlink Finish Update'
                    WaitFor 'it is finished' 60 { $null -eq (Value 'Updating') -and -not (HasTask 'Nectarlink Finish Update') }
                }
                Check "$then is recorded" ((Installed) -eq $then)
                CheckWhole $then
                CheckRegistered
                if (-not $stopped) { Write-Host "$what has $step steps"; return }
            }
            if ($steps.Count -eq 40) { throw 'it never came to the end' }
        }
        $new = Setup '0.1.10'
        $before = {}
        CutOff 'the swap' { StopApps; Start-Process $new -ArgumentList '/S' -Wait } '0.1.10'
        $before = {
            StopApps
            Start-Process $new -ArgumentList '/S' -Wait
            Check '0.1.10 is installed' ((Installed) -eq '0.1.10')
        }
        CutOff 'the way back' { AskTask "back $old" } $old

        Write-Host '== from a PC that has no updater yet, as 0.1.7 and Nightly 9 leave it'
        $before = {
            StopApps
            Remove-ItemProperty $key Updater, UpdaterLevel
            Unregister-ScheduledTask 'Nectarlink Update' -Confirm:$false
            Remove-Item -Recurse -Force (Join-Path $dir 'updater'), (Join-Path $dir 'files.txt')
            # With no list of its files, this one would stay.
            Remove-Item (Join-Path $dir "only-in-$old.dll")
            Set-ItemProperty $uninstallKey DisplayVersion '0.1.7'
        }
        CutOff 'the first swap' { StopApps; Start-Process $new -ArgumentList '/S' -Wait } '0.1.10' (0, 4, 9)
        Check '0.1.7 is not kept' ($null -eq (Value 'Previous'))

        Write-Host '== cut off, and then a file is held'
        Fresh
        StopApps
        Set-Content (Join-Path $feedDir 'stop-after') 4
        Start-Process $new -ArgumentList '/S' -Wait
        Check 'it is cut off, and no file was in use' ((Value 'Updating') -eq 1 -and (Result).outcome -eq 'other')
        $held = [IO.File]::Open((Join-Path $dir 'version.txt'), 'Open', 'Read', 'Read')
        try {
            Start-ScheduledTask -TaskName 'Nectarlink Finish Update'
            Start-Sleep 2
            WaitFor 'the task gives up for now' 90 { (Get-ScheduledTask -TaskName 'Nectarlink Finish Update').State -ne 'Running' }
        } finally { $held.Dispose() }
        Check 'it is still to be finished' ((Value 'Updating') -eq 1 -and (HasTask 'Nectarlink Finish Update') -and
            (Test-Path (Join-Path $dir 'new\nectarlink-desktop.exe')) -and (Installed) -eq $old)
        Start-ScheduledTask -TaskName 'Nectarlink Finish Update'
        WaitFor 'it is finished' 60 { $null -eq (Value 'Updating') -and -not (HasTask 'Nectarlink Finish Update') }
        Check '0.1.10 is recorded' ((Installed) -eq '0.1.10' -and (Result).outcome -eq 'worked')
        CheckWhole '0.1.10'
        CheckRegistered

        Write-Host '== setup ends after the swap, before its own last steps'
        Fresh
        StopApps
        $hold = Join-Path $feedDir 'hold-register'
        Set-Content $hold ''
        $run = Start-Process $new -ArgumentList '/S' -PassThru
        WaitFor 'the files are in place' 60 { (Value 'Updating') -eq 4 }
        Check "Windows' list names 0.1.10 already" ((Installed) -eq '0.1.10')
        # Setup, and the copy of the updater it waits for: not the one that just swapped the files.
        Start-Sleep 2
        WaitFor 'setup got to its last steps' 60 { Get-Process updater -ErrorAction SilentlyContinue }
        $run | Stop-Process -Force
        Get-Process updater -ErrorAction SilentlyContinue | Stop-Process -Force
        Remove-Item $hold
        Start-ScheduledTask -TaskName 'Nectarlink Finish Update'
        WaitFor 'it is finished' 60 { $null -eq (Value 'Updating') -and -not (HasTask 'Nectarlink Finish Update') }
        CheckWhole '0.1.10'
        CheckRegistered
        Check "$old is kept and the new version watched" ((Value 'Previous') -eq $old -and (HasTask 'Nectarlink Watch Update'))
        # What that task runs at the next sign-in.
        Start-Process $exe
        Start-Process (Value 'Updater') -ArgumentList '--watch'
        WaitFor 'it runs well' 60 { (Value 'RanWell') -eq 1 }
        Start-Sleep 5
        Check 'and 0.1.10 stays' ((Installed) -eq '0.1.10' -and (Running).Count -eq 1)
    }
    'held' {
        Write-Host '== a file another program has open'
        Fresh
        Offer (Setup '0.1.10')
        $held = [IO.File]::Open((Join-Path $dir 'Qt6Core.dll'), 'Open', 'Read', 'Read')
        try { Update } finally { $held.Dispose() }
        Check 'the result says so' ((Result).outcome -eq 'in_use')
        WaitFor "$old is opened again" 60 { (Running).Count -ge 1 }
        CheckOldStays 'a held file'
        Update
        Check 'the next try works' ((Installed) -eq '0.1.10' -and (Result).outcome -eq 'worked')
        CheckWhole '0.1.10'

        Write-Host '== held on the way back'
        $held = [IO.File]::Open((Join-Path $dir 'Qt6Core.dll'), 'Open', 'Read', 'Read')
        try { AskTask "back $old" } finally { $held.Dispose() }
        Check '0.1.10 stays' ((Installed) -eq '0.1.10')
        CheckWhole '0.1.10'
        Check "$old is still kept" ((Get-Content (Join-Path $dir 'previous\version.txt')) -eq $old)

        Write-Host '== a full drive'
        Fresh
        # A build that says it needs more than any runner has.
        Offer (Setup '0.1.10' -megabytes 900000)
        Update
        Check 'the result says so' ((Result).outcome -eq 'no_space')
        CheckOldStays 'a full drive'
    }
}
Write-Host "Passed: $Part"
exit 0
