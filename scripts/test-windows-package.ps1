#requires -Version 7.4
param([Parameter(Mandatory)][string] $ExecutablePath)

$ErrorActionPreference = 'Stop'
$source = Get-Item -LiteralPath $ExecutablePath
$directory = [System.IO.Directory]::CreateTempSubdirectory('pit-wall-test-')
$exe = Join-Path $directory.FullName 'PitWall.exe'
$app = [System.Diagnostics.Process]::new()
$started = $false
try {
    Copy-Item -LiteralPath $source.FullName -Destination $exe
    $app.StartInfo.FileName = $exe
    $app.StartInfo.WorkingDirectory = $directory.FullName
    $app.StartInfo.UseShellExecute = $false
    $app.StartInfo.CreateNoWindow = $true
    $app.StartInfo.RedirectStandardOutput = $true
    $started = $app.Start()
    $timeout = [TimeSpan]::FromSeconds(20)
    $banner = $app.StandardOutput.ReadLineAsync().WaitAsync($timeout).GetAwaiter().GetResult()
    $url = $app.StandardOutput.ReadLineAsync().WaitAsync($timeout).GetAwaiter().GetResult()
    if ($banner -ne 'F1 Pit Wall' -or $url -notmatch '^http://127\.0\.0\.1:[0-9]+/$') {
        throw "The executable failed to print its local dashboard address. Output: $banner $url"
    }

    $page = Invoke-WebRequest -Uri $url -NoProxy -TimeoutSec 5
    $entry = [regex]::Match($page.Content, '<script\b[^>]*\bsrc="(/assets/[^"]+\.js)"')
    if (!$entry.Success) {
        throw 'The embedded dashboard is missing its JavaScript entry point.'
    }
    $script = Invoke-WebRequest -Uri ([uri]::new([uri]$url, $entry.Groups[1].Value)) -NoProxy -TimeoutSec 5
    if ($script.RawContentLength -le 0 -or [string]$script.Headers['Content-Type'] -notmatch 'javascript') {
        throw 'The dashboard JavaScript failed to load.'
    }

    $statusUrl = $url + 'api/status'
    $status = Invoke-RestMethod -Uri $statusUrl -NoProxy -TimeoutSec 5
    if ($status.phase -ne 'paused' -or $status.position_ms -ne 0 -or $status.duration_ms -ne 3000) {
        throw 'The embedded demo was not ready at startup.'
    }
    Invoke-RestMethod -Method Post -Uri ($url + 'api/replay/play') -NoProxy -TimeoutSec 5 | Out-Null
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 100
        $status = Invoke-RestMethod -Uri $statusUrl -NoProxy -TimeoutSec 5
    } while ($status.phase -ne 'ended' -and $clock.Elapsed -lt $timeout)
    if ($status.phase -ne 'ended' -or $status.position_ms -ne $status.duration_ms) {
        throw 'The embedded demo did not play to the end.'
    }
    Write-Output 'The standalone dashboard and the 3-second demo both passed.'
}
finally {
    if ($started -and !$app.HasExited) {
        $app.Kill()
        $app.WaitForExit()
    }
    $app.Dispose()
    [System.IO.File]::Delete($exe)
    $directory.Delete()
}
