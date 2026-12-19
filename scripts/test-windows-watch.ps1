#Requires -Version 5.1
#Requires -RunAsAdministrator
param(
    [string]$WatchExe,
    [string]$CatalogTool,
    [string]$DataPrefix = $env:IMDEX_TEST_DATA_PREFIX,
    [string]$FixtureRoot,
    [string]$ImdexExe
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$name = 'imdex-watch'
$script:registeredCommand = $null
$overwriteFailed = $false

$bin = Join-Path $PSScriptRoot '..\target\op5-ms2-validation\windows\x86_64-pc-windows-msvc\debug'
if (-not $WatchExe) { $WatchExe = Join-Path $bin 'imdex-watch.exe' }
if (-not $CatalogTool) { $CatalogTool = Join-Path $bin 'examples\service_test_catalog.exe' }
if (-not $ImdexExe) { $ImdexExe = Join-Path $bin 'imdex.exe' }
if (-not $FixtureRoot) { $FixtureRoot = Read-Host 'Folder containing the test JPEGs' }
if (-not $FixtureRoot) { throw 'The test image folder is required.' }
if (-not $DataPrefix) { $DataPrefix = [IO.Path]::GetTempPath() }
$prefix = [IO.Path]::GetFullPath($DataPrefix)
$drive = New-Object IO.DriveInfo([IO.Path]::GetPathRoot($prefix))
if ($drive.DriveType -notin @('Fixed', 'Removable') -or $drive.DriveFormat -ne 'NTFS') {
    throw "The test workspace must be on a Windows-local NTFS disk: $prefix"
}
if (Get-Service -Name $name -ErrorAction SilentlyContinue) {
    throw "The service $name already exists. Use a test host without that service."
}

$images = @(Get-ChildItem -LiteralPath $FixtureRoot -File -Recurse |
    Where-Object { $_.Extension -in @('.jpg', '.jpeg') } |
    Sort-Object -Property FullName | Select-Object -First 3)
if ($images.Count -ne 3) { throw "Three fixture JPEGs are required under $FixtureRoot." }
$run = Join-Path $prefix ('op4 watch ' + [char]0x8A66 + [char]0x9A13 + '-' + [Guid]::NewGuid().ToString('N'))
$evidence = Join-Path $run 'evidence'
$root = Join-Path $run ('catalog ' + [char]0x5199 + [char]0x771F)
$config = Join-Path $run 'watch config.toml'
$exe = Join-Path $run 'imdex-watch.exe'
New-Item -ItemType Directory -Path $evidence, $root | Out-Null
$startedAt = Get-Date

function Invoke-Native([string]$File, [string[]]$Arguments) {
    $result = & $File @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$File failed with exit code $LASTEXITCODE." }
    $result
}

function Grant-LocalService([string]$Path, [string]$Rights) {
    Invoke-Native 'icacls.exe' @($Path, '/grant', "*S-1-5-19:(OI)(CI)($Rights)") | Out-Null
}

function Get-TestService {
    Get-CimInstance -ClassName Win32_Service -Filter "Name='$name'"
}

function Wait-Check([scriptblock]$Condition, [string]$Description, [int]$PollMilliseconds = 200) {
    $deadline = (Get-Date).AddSeconds(60)
    do {
        if (& $Condition) { return }
        Start-Sleep -Milliseconds $PollMilliseconds
    } while ((Get-Date) -lt $deadline)
    throw "Timed out: $Description"
}

function Read-State {
    $raw = (Invoke-Native $helper @('state', $root)) -join [Environment]::NewLine
    foreach ($row in (ConvertFrom-Json -InputObject $raw)) { $row }
}

function Find-Row([string]$Path, [bool]$Present = $true) {
    Read-State | Where-Object { $_.path -ceq $Path -and $_.present -eq $Present }
}

function Set-ImageContents([string]$Source, [string]$Destination) {
    $stamp = [IO.File]::GetLastWriteTimeUtc($Destination).AddSeconds(3)
    # Update the existing file rather than relying on the copy command's replacement semantics.
    [IO.File]::WriteAllBytes($Destination, [IO.File]::ReadAllBytes($Source))
    [IO.File]::SetLastWriteTimeUtc($Destination, $stamp)
}

function Get-ReconcileEntries {
    # The product log message is UTF-8. Keep the script itself readable by PowerShell 5.1.
    $marker = -join [char[]]@(0x5168,0x4F53,0x306E,0x518D,0x7167,0x5408,0x304C,0x5B8C,0x4E86)
    Get-ChildItem -LiteralPath (Join-Path $root '.imdex\log') -Filter 'log_*.txt' |
        Select-String -SimpleMatch $marker -Encoding UTF8
}

function Get-ReconcileCount {
    @(Get-ReconcileEntries).Count
}

function Assert-Moved($Before, $After) {
    if (-not $Before -or -not $After -or $Before.id -ne $After.id -or
        $Before.generation -ne $After.generation -or
        $Before.skipped -ne $After.skipped -or $Before.reason -cne $After.reason) {
        throw 'Rename did not retain the expected ID, generation and skip settings.'
    }
}

function Record([string]$Case, [string]$Status, $State = $null) {
    $svc = Get-TestService
    [ordered]@{ Case = $Case; Status = $Status; Timestamp = (Get-Date).ToString('o')
        Service = ($svc | Select-Object State, ExitCode, ServiceSpecificExitCode)
        State = @($State) } | ConvertTo-Json -Depth 8 |
        Set-Content -LiteralPath (Join-Path $evidence "$Case.json") -Encoding UTF8
}

function Install-TestService([string]$CatalogArgument) {
    $command = '"{0}" --win-service' -f $exe
    if ($CatalogArgument) { $command += ' "{0}"' -f $CatalogArgument }
    $response = Invoke-CimMethod -ClassName Win32_Service -MethodName Create -Arguments @{
        Name = $name; DisplayName = 'imdex-watch OP4 test'; PathName = $command
        ServiceType = [byte]16; ErrorControl = [byte]1; StartMode = 'Manual'
        DesktopInteract = $false; StartName = 'NT AUTHORITY\LocalService'; StartPassword = ''
    }
    if ($response.ReturnValue -ne 0) {
        throw "Win32_Service.Create failed: $($response.ReturnValue)"
    }
    $script:registeredCommand = $command
}

function Stop-TestService {
    if (-not $script:registeredCommand) { return }
    $svc = Get-TestService
    if (-not $svc) { return }
    if ($svc.PathName -cne $script:registeredCommand) {
        throw 'The registered service command changed; refusing to stop or delete it.'
    }
    if ($svc.State -eq 'Start Pending') {
        Wait-Check { (Get-TestService).State -ne 'Start Pending' } 'Service initialization'
        $svc = Get-TestService
    }
    if ($svc.State -eq 'Running') { Stop-Service -Name $name }
    Wait-Check { (Get-TestService).State -eq 'Stopped' } 'SCM Stopped'
}

function Remove-TestService {
    if (-not $script:registeredCommand) { return }
    Stop-TestService
    $svc = Get-TestService
    if ($svc) {
        $result = Invoke-CimMethod -InputObject $svc -MethodName Delete
        if ($result.ReturnValue -ne 0) { throw "Service deletion failed: $($result.ReturnValue)" }
        Wait-Check { -not (Get-TestService) } 'Service deletion'
    }
    $script:registeredCommand = $null
}

function Start-TestService([switch]$DuringReconciliation) {
    if ($DuringReconciliation) {
        Invoke-Native 'sc.exe' @('start', $name) | Out-Null
        Wait-Check { (Get-Service -Name $name).Status -eq 'Running' } 'SCM Running' 20
    } else {
        Start-Service -Name $name
        Wait-Check { (Get-TestService).State -eq 'Running' } 'SCM Running'
    }
}

function Check-ProductOutput([string]$Case, [string]$Relative, [string]$Previous) {
    $skips = @(Invoke-Native $ImdexExe @('image','skip','list','--format','jsonl',$config) |
        ForEach-Object { $_ | ConvertFrom-Json })
    $found = @(Invoke-Native $ImdexExe @('search','--tag','op4-service-fixture',$config))
    [ordered]@{ skip = $skips; search = $found } | ConvertTo-Json -Depth 8 |
        Set-Content -LiteralPath (Join-Path $evidence "$Case-product.json") -Encoding UTF8
    $paths = @($found | ForEach-Object {
        if ($_.StartsWith('\\?\')) { $_.Substring(4) } else { $_ }
    })
    $skipPaths = @($skips | ForEach-Object { $_.relative_path.Replace('\', '/') })
    if ($skipPaths -cnotcontains $Relative -or $skipPaths -ccontains $Previous -or
        $paths -cnotcontains (Join-Path $root $Relative.Replace('/', '\')) -or
        $paths -ccontains (Join-Path $root $Previous.Replace('/', '\'))) {
        throw "Product skip list or search did not move from $Previous to $Relative."
    }
}

function Get-WatchEvents([datetime]$Since, [int[]]$EventIds) {
    # The insertion string identifies imdex-watch even without a registered source.
    Get-WinEvent -FilterHashtable @{
        LogName = 'Application'; Id = $EventIds; StartTime = $Since
    } -ErrorAction SilentlyContinue | Where-Object {
        $_.Properties.Count -gt 0 -and $_.Properties[0].Value -clike "$name (*): *"
    }
}

function Check-FailedStartup([string]$Argument, [string]$Case, [int]$FailureCode, [string]$ExpectedPath) {
    $failureStart = Get-Date
    Install-TestService $Argument
    try {
        try { Start-Service -Name $name } catch {
            $_.ToString() | Set-Content (Join-Path $evidence "$Case-error.txt") -Encoding UTF8
        }
        Wait-Check { (Get-TestService).State -eq 'Stopped' } "$Case stopped"
        $svc = Get-TestService
        if ($svc.ExitCode -eq 0 -or $svc.ServiceSpecificExitCode -ne $FailureCode) {
            throw "$Case returned unexpected SCM status $($svc.ExitCode)/$($svc.ServiceSpecificExitCode)."
        }
        $eventId = 0x1100 + $FailureCode
        Wait-Check {
            Get-WatchEvents $failureStart $eventId | Select-Object -First 1
        } "$Case diagnostic event $eventId"
        if ($ExpectedPath) {
            $event = Get-WatchEvents $failureStart $eventId | Select-Object -First 1
            $detail = [string]$event.Properties[0].Value
            if ($detail.IndexOf($ExpectedPath, [StringComparison]::OrdinalIgnoreCase) -lt 0) {
                throw "$Case did not report the expected path $ExpectedPath. Event data: $detail"
            }
        }
        Record $Case 'pass'
    } finally {
        Remove-TestService
    }
}

function Test-InitialReconciliation {
    # A small JPEG keeps the startup scan long enough without copying gigabytes.
    $jpeg = [Convert]::FromBase64String('/9j/4AAQSkZJRgABAgAAAQABAAD//gAQTGF2YzYxLjE5LjEwMQD/2wBDAAgEBAQEBAUFBQUFBQYGBgYGBgYGBgYHBwcICAgHBwcGBgcHCAgICAkJCQgICAgJCQoKCgwMCwsODg4RERT/xABLAAEBAAAAAAAAAAAAAAAAAAAABwEBAAAAAAAAAAAAAAAAAAAAABABAAAAAAAAAAAAAAAAAAAAABEBAAAAAAAAAAAAAAAAAAAAAP/AABEIABAAEAMBIgACEQADEQD/2gAMAwEAAhEDEQA/AL+AD//Z')
    $load = Join-Path $root 'scan-load'
    foreach ($batch in 1..32) {
        $directory = Join-Path $load ('batch-{0:D2}' -f $batch)
        New-Item -ItemType Directory -Path $directory -Force | Out-Null
        foreach ($index in 1..32) {
            [IO.File]::WriteAllBytes((Join-Path $directory "photo-$index.jpg"), $jpeg)
        }
    }

    Install-TestService $config
    $completed = Get-ReconcileCount
    Start-TestService -DuringReconciliation
    [IO.File]::WriteAllBytes((Join-Path $root 'W02-during-reconcile.jpg'), $jpeg)
    $added = [DateTimeOffset]::Now
    Wait-Check { (Get-ReconcileCount) -gt $completed -and (Find-Row 'W02-during-reconcile.jpg') } 'W02 initial reconciliation and image addition'
    $line = (Get-ReconcileEntries | Select-Object -Last 1).Line
    $finished = [DateTimeOffset]::Parse($line.Substring(1, $line.IndexOf(']') - 1), [Globalization.CultureInfo]::InvariantCulture)
    @("added=$($added.ToString('o'))", "reconcile_finished=$($finished.ToString('o'))") |
        Set-Content -LiteralPath (Join-Path $evidence 'W02-during-reconcile-times.txt') -Encoding UTF8
    if ($added -ge $finished) { throw 'W02 initial reconciliation finished before the image was added.' }
    Record 'W02-during-reconcile' 'pass' (Find-Row 'W02-during-reconcile.jpg')

    Stop-TestService
    $before = @(Read-State)
    $changed = Find-Row 'from/moved/RENAMED.jpg'
    Set-ImageContents (Join-Path $root 'from\moved\b.jpg') (Join-Path $root 'from\moved\RENAMED.jpg')
    Move-Item -LiteralPath (Join-Path $root 'after-restart.jpg') -Destination (Join-Path $run 'W03-removed.jpg')
    [IO.File]::WriteAllBytes((Join-Path $root 'W03-offline-added.jpg'), $jpeg)
    $completed = Get-ReconcileCount
    Start-TestService -DuringReconciliation
    $stopRequested = Get-Date
    Invoke-Native 'sc.exe' @('stop', $name) |
        Set-Content -LiteralPath (Join-Path $evidence 'W03-sc-stop.txt') -Encoding UTF8
    $stopRequested.ToString('o') | Set-Content -LiteralPath (Join-Path $evidence 'W03-stop-time.txt') -Encoding UTF8
    Wait-Check { (Get-TestService).State -eq 'Stopped' } 'W03 SCM Stopped'
    $afterStop = @(Read-State)
    ConvertTo-Json -InputObject $before -Depth 8 |
        Set-Content -LiteralPath (Join-Path $evidence 'W03-before-offline.json') -Encoding UTF8
    ConvertTo-Json -InputObject $afterStop -Depth 8 |
        Set-Content -LiteralPath (Join-Path $evidence 'W03-after-stop.json') -Encoding UTF8
    $svc = Get-TestService
    if ((Get-ReconcileCount) -ne $completed -or $svc.ExitCode -ne 0 -or
        ($before | ConvertTo-Json -Depth 8 -Compress) -cne ($afterStop | ConvertTo-Json -Depth 8 -Compress)) {
        throw 'W03 initial reconciliation was not interrupted before the database changes were committed.'
    }

    Start-TestService
    Wait-Check { (Get-ReconcileCount) -gt $completed -and (Find-Row 'W03-offline-added.jpg') } 'W03 reconciliation after restart'
    $updated = Find-Row 'from/moved/RENAMED.jpg'
    if ($updated.id -ne $changed.id -or $updated.generation -le $changed.generation -or
        -not (Find-Row 'after-restart.jpg' $false)) {
        throw 'W03 restart did not reconcile the offline changes.'
    }
    Record 'W03-during-reconcile-stop' 'pass' (Read-State)
    Remove-TestService
}

Write-Host "Evidence: $evidence"
try {
    $helper = (Resolve-Path -LiteralPath $CatalogTool).Path
    $ImdexExe = (Resolve-Path -LiteralPath $ImdexExe).Path
    Copy-Item -LiteralPath $WatchExe -Destination $exe
    Get-FileHash -LiteralPath $exe, $helper, $ImdexExe | ConvertTo-Json |
        Set-Content -LiteralPath (Join-Path $evidence 'binaries.json') -Encoding UTF8
    Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, OSArchitecture |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $evidence 'windows.json') -Encoding UTF8
    Invoke-Native $exe @('--version') | Set-Content (Join-Path $evidence 'version.txt') -Encoding UTF8
    Invoke-Native $ImdexExe @('--version') | Set-Content (Join-Path $evidence 'imdex-version.txt') -Encoding UTF8
    Set-Content -LiteralPath (Join-Path $evidence 'paths.txt') -Encoding UTF8 -Value @(
        "fixture=$FixtureRoot", "root=$root", "config=$config", 'account=NT AUTHORITY\LocalService'
    )
    Invoke-Native $helper @('init', $root)
    $rootJson = ConvertTo-Json -InputObject $root -Compress
    [IO.File]::WriteAllText($config, "[catalog]" + [Environment]::NewLine + "root = $rootJson")
    Grant-LocalService $run 'RX'
    Grant-LocalService (Join-Path $root '.imdex') 'M'
    New-Item -ItemType Directory -Path (Join-Path $root 'from'), (Join-Path $root 'into') | Out-Null
    Copy-Item -LiteralPath $images[0].FullName -Destination (Join-Path $root 'from\a.jpg')
    Copy-Item -LiteralPath $images[1].FullName -Destination (Join-Path $root 'from\b.jpg')
    Copy-Item -LiteralPath $images[2].FullName -Destination (Join-Path $root 'missing.jpg')
    Install-TestService $config
    Start-TestService
    Wait-Check { (Get-ReconcileCount) -ge 1 -and @(Read-State | Where-Object present).Count -eq 3 } 'Initial reconciliation'
    Record 'W01' 'pass' (Read-State)

    Stop-TestService
    $offlineBefore = Find-Row 'from/b.jpg'
    Remove-Item -LiteralPath (Join-Path $root 'missing.jpg')
    Copy-Item -LiteralPath $images[0].FullName -Destination (Join-Path $root 'added.jpg')
    Set-ImageContents $images[2].FullName (Join-Path $root 'from\b.jpg')
    $reconciles = Get-ReconcileCount
    Start-TestService
    Wait-Check {
        (Get-ReconcileCount) -gt $reconciles -and (Find-Row 'added.jpg') -and
        (Find-Row 'missing.jpg' $false) -and (Find-Row 'from/b.jpg').generation -gt $offlineBefore.generation
    } 'Offline changes'
    Record 'W02-offline' 'pass' (Read-State)

    Copy-Item -LiteralPath $images[1].FullName -Destination (Join-Path $root 'online.jpg')
    Wait-Check { Find-Row 'online.jpg' } 'Online file addition'
    $previous = Find-Row 'online.jpg'
    Set-ImageContents $images[2].FullName (Join-Path $root 'online.jpg')
    Wait-Check { (Find-Row 'online.jpg').generation -gt $previous.generation } 'Online file update'
    Remove-Item -LiteralPath (Join-Path $root 'online.jpg')
    Wait-Check { Find-Row 'online.jpg' $false } 'Online file deletion'
    Record 'W04' 'pass' (Read-State)

    Invoke-Native $helper @('seed', $root, 'from/a.jpg')
    $before = Find-Row 'from/a.jpg'
    Move-Item -LiteralPath (Join-Path $root 'from\a.jpg') -Destination (Join-Path $root 'into\renamed.jpg')
    Wait-Check { Find-Row 'into/renamed.jpg' } 'File rename and move'
    Assert-Moved $before (Find-Row 'into/renamed.jpg')
    Check-ProductOutput 'W05' 'into/renamed.jpg' 'from/a.jpg'
    Record 'W05' 'pass' (Read-State)

    Move-Item -LiteralPath (Join-Path $root 'from\b.jpg') -Destination (Join-Path $root 'into\b.jpg')
    Wait-Check { Find-Row 'into/b.jpg' } 'Second file moved'
    $second = Find-Row 'into/b.jpg'
    Rename-Item -LiteralPath (Join-Path $root 'into') -NewName 'moved'
    Wait-Check { (Find-Row 'moved/renamed.jpg') -and (Find-Row 'moved/b.jpg') } 'Directory rename'
    Assert-Moved $before (Find-Row 'moved/renamed.jpg')
    Assert-Moved $second (Find-Row 'moved/b.jpg')
    Move-Item -LiteralPath (Join-Path $root 'moved') -Destination (Join-Path $root 'from\moved')
    Wait-Check { (Find-Row 'from/moved/renamed.jpg') -and (Find-Row 'from/moved/b.jpg') } 'Directory move'
    Assert-Moved $before (Find-Row 'from/moved/renamed.jpg')
    Assert-Moved $second (Find-Row 'from/moved/b.jpg')
    Check-ProductOutput 'W06-move' 'from/moved/renamed.jpg' 'moved/renamed.jpg'

    # Use one Windows rename operation so the destination is replaced atomically.
    if (-not ('ImdexWatchTestMove' -as [type])) {
        Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;
public static class ImdexWatchTestMove {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true, ExactSpelling = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool MoveFileExW(string source, string destination, uint flags);
}
'@
    }
    $caseSource = Join-Path $root 'from\moved\renamed.jpg'
    $caseDestination = Join-Path $root 'from\moved\RENAMED.jpg'
    if (-not [ImdexWatchTestMove]::MoveFileExW($caseSource, $caseDestination, 0)) {
        throw (New-Object ComponentModel.Win32Exception([Runtime.InteropServices.Marshal]::GetLastWin32Error()))
    }
    Wait-Check { Find-Row 'from/moved/RENAMED.jpg' } 'Case-only rename'
    Assert-Moved $before (Find-Row 'from/moved/RENAMED.jpg')
    Check-ProductOutput 'W06-case' 'from/moved/RENAMED.jpg' 'from/moved/renamed.jpg'
    Record 'W06' 'pass' (Read-State)
    $replacement = Find-Row 'added.jpg'
    $oldDestination = Find-Row 'from/moved/b.jpg'
    if (-not [ImdexWatchTestMove]::MoveFileExW(
            (Join-Path $root 'added.jpg'), (Join-Path $root 'from\moved\b.jpg'), 1)) {
        throw (New-Object ComponentModel.Win32Exception([Runtime.InteropServices.Marshal]::GetLastWin32Error()))
    }
    try {
        Wait-Check { (Find-Row 'from/moved/b.jpg').id -eq $replacement.id } 'Atomic replacement'
        Assert-Moved $replacement (Find-Row 'from/moved/b.jpg')
        if (-not (Find-Row 'from/moved/b.jpg' $false | Where-Object id -eq $oldDestination.id)) {
            throw 'The overwritten destination was not marked as absent.'
        }
        Record 'W07-overwrite' 'pass' (Read-State)
    } catch {
        $_.ToString() | Set-Content (Join-Path $evidence 'W07-overwrite-error.txt') -Encoding UTF8
        Record 'W07-overwrite' 'fail' (Read-State)
        $overwriteFailed = $true
    }

    Set-ImageContents $images[2].FullName $caseDestination
    Wait-Check { (Find-Row 'from/moved/RENAMED.jpg').generation -gt $before.generation } 'Moved image updated'
    $changed = Find-Row 'from/moved/RENAMED.jpg'
    if ($changed.id -ne $before.id -or $changed.skipped) { throw 'The content update changed the ID or retained the old skip.' }
    Record 'W07-content' 'pass' (Read-State)

    Invoke-Native $helper @('seed', $root, 'from/moved/b.jpg')
    $beforeOutside = Find-Row 'from/moved/b.jpg'
    Move-Item -LiteralPath (Join-Path $root 'from\moved\b.jpg') -Destination (Join-Path $run 'outside.jpg')
    Wait-Check { Find-Row 'from/moved/b.jpg' $false | Where-Object id -eq $beforeOutside.id } 'File moved outside the managed root'
    Copy-Item -LiteralPath $images[1].FullName -Destination (Join-Path $root 'from\moved\b.jpg')
    Wait-Check { Find-Row 'from/moved/b.jpg' } 'File recreated under its old name'
    $recreated = Find-Row 'from/moved/b.jpg'
    if ($recreated.id -eq $beforeOutside.id -or $recreated.skipped) { throw 'The recreated file retained the old ID or skip.' }
    Record 'W08-files' 'pass' (Read-State)

    $outside = Join-Path $run 'outside'
    New-Item -ItemType Directory -Path $outside | Out-Null
    Copy-Item -LiteralPath $images[0].FullName -Destination (Join-Path $outside 'external.jpg')
    New-Item -ItemType Junction -Path (Join-Path $root 'junction') -Target $outside | Out-Null
    Stop-TestService
    Record 'W03-stop' 'pass' (Read-State)
    $reconciles = Get-ReconcileCount
    Start-TestService
    Copy-Item -LiteralPath $images[2].FullName -Destination (Join-Path $root 'after-restart.jpg')
    Wait-Check { (Get-ReconcileCount) -gt $reconciles -and (Find-Row 'after-restart.jpg') } 'Watch resumes after service restart'
    if (Find-Row 'junction/external.jpg') { throw 'Watch crossed a reparse point.' }
    Record 'W11' 'pass' (Read-State)
    Record 'W03-restart' 'pass' (Read-State)
    Remove-TestService

    Check-FailedStartup '' 'W01-omitted' 1
    Check-FailedStartup 'relative.toml' 'W01-relative' 1
    $missingConfig = Join-Path $run 'missing.toml'
    Check-FailedStartup $missingConfig 'W10-missing-config' 1 $missingConfig
    $deniedConfig = Join-Path $run 'denied.toml'
    Copy-Item -LiteralPath $config -Destination $deniedConfig
    Invoke-Native 'icacls.exe' @($deniedConfig, '/deny', '*S-1-5-19:(R)') | Out-Null
    Check-FailedStartup $deniedConfig 'W10-config-access' 1 $deniedConfig
    $faultRoot = Join-Path $run 'fault-root'
    New-Item -ItemType Directory -Path $faultRoot | Out-Null
    Invoke-Native $helper @('init', $faultRoot)
    $faultWork = Join-Path $faultRoot '.imdex'
    Grant-LocalService $faultWork 'M'
    $faultConfig = Join-Path $run 'fault.toml'
    $faultRootJson = ConvertTo-Json -InputObject $faultRoot -Compress
    [IO.File]::WriteAllText($faultConfig, "[catalog]`nroot = $faultRootJson`n")
    $faultDb = Join-Path $faultWork 'database.sqlite3'
    Remove-Item -LiteralPath $faultDb
    Check-FailedStartup $faultConfig 'W10-db-missing' 3 $faultDb
    [IO.File]::WriteAllText($faultDb, 'invalid SQLite database')
    Check-FailedStartup $faultConfig 'W10-db-invalid' 3 $faultDb
    $faultLog = Join-Path $faultWork 'log'
    Remove-Item -LiteralPath $faultLog -Recurse
    New-Item -ItemType File -Path $faultLog | Out-Null
    Check-FailedStartup $faultConfig 'W10-log' 2 $faultLog
    Test-InitialReconciliation
    Record 'W12' 'pass'
} catch {
    $_ | Out-String | Set-Content (Join-Path $evidence 'run-error.txt') -Encoding UTF8
    throw
} finally {
    try {
        Remove-TestService
    } finally {
        $events = @(Get-WatchEvents $startedAt (0x1101..0x1106) |
            Select-Object TimeCreated, Id, ProviderName, @{N='Data';E={ $_.Properties.Value }})
        ConvertTo-Json -InputObject $events -Depth 6 |
            Set-Content (Join-Path $evidence 'application-events.json') -Encoding UTF8
        $watchLog = Join-Path $root '.imdex\log'
        if (Test-Path -LiteralPath $watchLog -PathType Container) {
            Get-ChildItem -LiteralPath $watchLog -Filter 'log_*.txt' |
                Copy-Item -Destination $evidence
        }
    }
}
if ($overwriteFailed) { throw "W07 overwrite failed. Return the evidence from $evidence." }
Write-Host "Test complete. Return $evidence."
