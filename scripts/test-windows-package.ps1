#requires -Version 7.4
param([Parameter(Mandatory)][string] $ExecutablePath, [switch] $PublicMapsOnly)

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
    if ($status.mode -ne 'live') { throw 'The portable dashboard must start in live preview mode.' }
    $preview = Invoke-RestMethod -Uri ($url + 'api/maps/upcoming?at=2026-03-12T12:00:00Z') -NoProxy -TimeoutSec 5
    if ($preview.circuit_key -ne 49) { throw 'The standalone pre-race Shanghai map is unavailable.' }
    $map = Invoke-WebRequest -Uri ($url + 'api/maps/layout?year=2026&circuit_key=49&at=2026-03-12T23:00:00Z') -SkipHttpErrorCheck -NoProxy -TimeoutSec 5
    if ($map.StatusCode -eq 200) {
        if (($map.Content | ConvertFrom-Json).corners.Count -ne 16) { throw 'The Shanghai map is missing its corners.' }
    } elseif (!$PublicMapsOnly -or $map.StatusCode -ne 404) { throw 'Cannot read the expected map catalog.' }
    $status = Invoke-RestMethod -Method Post -Uri ($url + 'api/replay/load') -ContentType 'application/json' -Body '{"path":"fixtures/session.jsonl.zst"}' -NoProxy -TimeoutSec 15
    if ($status.phase -ne 'paused' -or $status.duration_ms -ne 3000) { throw 'The bundled demo could not be loaded.' }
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
