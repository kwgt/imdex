#Requires -Version 5.1
param([string]$Evidence)

$ErrorActionPreference = 'Stop'
if (-not $Evidence) { $Evidence = Read-Host 'Evidence folder from the administrator test' }
if (-not $Evidence) { throw 'The evidence folder is required.' }
$evidence = (Get-Item -LiteralPath $Evidence).FullName
$run = Split-Path -Parent $evidence
$paths = Get-Content -LiteralPath (Join-Path $evidence 'paths.txt') -Encoding UTF8
$catalog = ($paths | Where-Object { $_.StartsWith('root=') }).Substring(5)
$config = ($paths | Where-Object { $_.StartsWith('config=') }).Substring(7)
$exe = Join-Path $run 'imdex-watch.exe'
$log = Join-Path $catalog '.imdex\log\log_rCURRENT.txt'
$service = Get-Service -Name imdex-watch -ErrorAction SilentlyContinue
if ($service) { throw 'Remove the administrator test service first.' }

$marker = -join [char[]]@(0x76E3,0x8996,0x3092,0x958B,0x59CB,0x3057,0x307E,0x3057,0x305F)
$before = @(Select-String -LiteralPath $log -SimpleMatch $marker -Encoding UTF8).Count
$process = $null
try {
    $argument = '"{0}"' -f $config
    $process = Start-Process -FilePath $exe -ArgumentList $argument -WorkingDirectory $run -NoNewWindow -PassThru
    $deadline = (Get-Date).AddSeconds(30)
    do {
        if ($process.HasExited) { throw "imdex-watch exited: $($process.ExitCode)" }
        $entries = @(Select-String -LiteralPath $log -SimpleMatch $marker -Encoding UTF8)
        if ($entries.Count -gt $before) { break }
        Start-Sleep -Milliseconds 200
    } while ((Get-Date) -lt $deadline)
    if ($entries.Count -le $before) { throw 'Timed out waiting for the interactive watch startup log.' }
    @{ Case = 'W01-interactive'; Status = 'pass'; StartupLog = $entries[-1].Line } |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $evidence 'W01-interactive.json') -Encoding UTF8
} catch {
    $_ | Out-String | Set-Content -LiteralPath (Join-Path $evidence 'W01-interactive-error.txt') -Encoding UTF8
    throw
} finally {
    if ($process -and -not $process.HasExited) { Stop-Process -InputObject $process }
    Copy-Item -LiteralPath $log -Destination (Join-Path $evidence 'W01-interactive-watch.log')
}
Write-Host "W01 interactive startup passed. Evidence: $evidence"
