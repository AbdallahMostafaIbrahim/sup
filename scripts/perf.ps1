# Measure a release build against the performance targets, offline.
#
# Seeds a synthetic archive, then launches `sup.exe --mock` several times
# with SUP_PERF. Each run waits for the cached inbox, idles, switches
# chats, types, scrolls, closes to the tray and restores. The last run
# also takes a burst of mock messages. Prints the hardware, the dataset
# and typical and slow values per target, and writes summary.md.
#
# Build first:
#   cargo build --release --locked -p sup -p sup-bench --example perf_seed
# Then:
#   .\scripts\perf.ps1 -Runs 5
#
# No WhatsApp account is involved. A Sup window opens for each run; leave
# it in front and do not touch the mouse or keyboard while it runs.
param(
    [int]$Runs = 5,
    [int]$Chats = 400,
    [int]$Messages = 200000,
    [int]$Idle = 10,
    [int]$Tray = 10,
    [int]$Burst = 2000,
    [string]$Exe = "target\release\sup.exe",
    [string]$Seeder = "target\release\examples\perf_seed.exe",
    [string]$Out = ""
)

$ErrorActionPreference = "Stop"
if (-not $Out) { $Out = Join-Path $env:TEMP "sup-perf" }
New-Item -ItemType Directory -Force $Out | Out-Null
$data = Join-Path $Out "data"
$exePath = (Resolve-Path $Exe).Path

function Get-Hardware {
    $cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
    $cs = Get-CimInstance Win32_ComputerSystem
    $gpus = Get-CimInstance Win32_VideoController
    $os = Get-CimInstance Win32_OperatingSystem
    $battery = Get-CimInstance Win32_Battery
    $scheme = (powercfg /getactivescheme) -replace '^.*\((.*)\)\s*$', '$1'
    $load = (Get-Counter '\Processor(_Total)\% Processor Time' -SampleInterval 2 -MaxSamples 3).CounterSamples |
        Measure-Object CookedValue -Average
    [ordered]@{
        "CPU"            = "$($cpu.Name.Trim()), $($cpu.NumberOfCores) cores, $($cpu.NumberOfLogicalProcessors) threads"
        "Memory"         = "{0:N0} GB" -f ($cs.TotalPhysicalMemory / 1GB)
        "GPU"            = ($gpus | ForEach-Object { "$($_.Name) (driver $($_.DriverVersion))" }) -join "; "
        "Displays"       = ($gpus | Where-Object CurrentRefreshRate | ForEach-Object { "$($_.CurrentHorizontalResolution)x$($_.CurrentVerticalResolution) at $($_.CurrentRefreshRate) Hz" }) -join "; "
        "Windows"        = "$($os.Caption) $($os.Version)"
        "Power plan"     = $scheme
        "Power source"   = $(if ($battery) { "Battery present, status $($battery.BatteryStatus)" } else { "Mains, no battery" })
        "Machine load"   = "{0:N0}% of all cores busy before the runs" -f $load.Average
    }
}

$hw = Get-Hardware
$hw.GetEnumerator() | ForEach-Object { "{0}: {1}" -f $_.Key, $_.Value }

if ($Chats -gt 0 -and -not (Test-Path (Join-Path $data "mock\accounts\mock-you"))) {
    Write-Host "Seeding $Chats chats and $Messages messages in $data"
    & (Resolve-Path $Seeder).Path $data $Chats $Messages
    if ($LASTEXITCODE -ne 0) { throw "seeding failed" }
}

$results = @()
for ($i = 1; $i -le $Runs; $i++) {
    $file = Join-Path $Out "run$i.txt"
    Remove-Item $file -ErrorAction SilentlyContinue
    $env:SUP_DATA_DIR = $data
    $env:SUP_PERF = $file
    $env:SUP_PERF_CHATS = "$([math]::Max(1, $Chats))"
    $env:SUP_PERF_IDLE = "$Idle"
    $env:SUP_PERF_TRAY = "$Tray"
    $env:SUP_PERF_BURST = $(if ($i -eq $Runs) { "$Burst" } else { "0" })
    $p = Start-Process -FilePath $exePath -ArgumentList "--mock" -PassThru
    $peakWs = 0; $peakPrivate = 0
    $deadline = (Get-Date).AddSeconds(240)
    while (-not $p.HasExited -and (Get-Date) -lt $deadline) {
        try {
            $p.Refresh()
            $peakWs = [math]::Max($peakWs, $p.WorkingSet64)
            $peakPrivate = [math]::Max($peakPrivate, $p.PrivateMemorySize64)
        } catch {}
        Start-Sleep -Milliseconds 250
    }
    if (-not $p.HasExited) { $p.Kill(); Write-Warning "run $i timed out" }
    foreach ($v in "SUP_DATA_DIR", "SUP_PERF", "SUP_PERF_CHATS", "SUP_PERF_IDLE", "SUP_PERF_TRAY", "SUP_PERF_BURST") {
        Remove-Item "Env:$v" -ErrorAction SilentlyContinue
    }
    if (-not (Test-Path $file)) { Write-Warning "run $i wrote no results"; continue }
    $r = @{}
    Get-Content $file -Encoding UTF8 | ForEach-Object {
        if ($_ -match '^([a-z0-9_]+)=(.*)$') { $r[$Matches[1]] = $Matches[2] }
    }
    $r["peak_ws_mb"] = "{0:N1}" -f ($peakWs / 1MB)
    $r["peak_private_mb"] = "{0:N1}" -f ($peakPrivate / 1MB)
    $results += , $r
    Write-Host ("Run {0}: launch {1} ms, switch {2} ms, key {3} ms, scroll {4} fps, idle {5}% CPU, {6} MB private, tray {7} MB private" -f `
            $i, $r.launch_ms, $r.switch_frame_p50, $r.key_frame_p50, $r.scroll_fps, $r.idle_cpu_pct, $r.idle_private_mb, $r.tray_private_mb)
    Start-Sleep -Seconds 2
}
if ($results.Count -eq 0) { throw "no run finished" }

function Get-Values($key) {
    $results | Where-Object { $_.ContainsKey($key) -and $_[$key] -match '^-?[0-9.]+$' } |
        ForEach-Object { [double]$_[$key] }
}
function Get-Median($key) {
    $v = @(Get-Values $key | Sort-Object)
    if ($v.Count -eq 0) { return $null }
    $v[[math]::Floor(($v.Count - 1) / 2)]
}
function Get-Max($key) {
    $v = @(Get-Values $key)
    if ($v.Count -eq 0) { return $null }
    ($v | Measure-Object -Maximum).Maximum
}
function Format-Ms($v) { if ($null -eq $v) { "n/a" } else { "{0:N1} ms" -f $v } }

$first = $results[0]
$last = $results[$results.Count - 1]
$hz = $first.refresh_hz
# Without reported frames, times include a full software render of the
# window instead of the next presented frame, and frame rates are unknown.
$snapshot = $first.timing -eq "snapshot"
$rows = @(
    @("Cold launch to usable cached inbox", "Under 500 ms", (Format-Ms (Get-Median launch_ms)), (Format-Ms (Get-Max launch_ms)), ((Get-Max launch_ms) -lt 500)),
    @("Switch to a cached chat", "Under 50 ms", (Format-Ms (Get-Median switch_frame_p50)), (Format-Ms (Get-Max switch_frame_p95)), ((Get-Max switch_frame_p95) -lt 50)),
    @("Input to visible change", "Under 16 ms", (Format-Ms (Get-Median key_frame_p50)), (Format-Ms (Get-Max key_frame_p95)), $(if ((Get-Max key_frame_p95) -lt 16) { $true } elseif ($snapshot) { $null } else { $false })),
    $(if ($snapshot) {
        @("Scrolling frame rate", "120 fps on a 120 Hz display", ("{0} per 24 px step" -f (Format-Ms (Get-Median scroll_snapshot_p50))), (Format-Ms (Get-Max scroll_snapshot_p95)), $null)
    } else {
        @("Scrolling frame rate", "120 fps on a 120 Hz display", ("{0:N0} fps" -f (Get-Median scroll_fps)), ("{0:N0} missed, {1} slow" -f (Get-Max scroll_missed), (Format-Ms (Get-Max scroll_slow_ms))), ((Get-Median scroll_fps) -ge [math]::Min(120, [double]$hz) * 0.95))
    }),
    @("Idle memory, window open", "Under 100 MB", ("{0:N0} MB private, {1:N0} MB working set" -f (Get-Median idle_private_mb), (Get-Median idle_ws_mb)), ("{0:N0} MB private" -f (Get-Max idle_private_mb)), ((Get-Max idle_private_mb) -lt 100 -and (Get-Max idle_ws_mb) -lt 100)),
    @("Tray memory, window closed", "Under 30 MB", ("{0:N0} MB private, {1:N0} MB working set" -f (Get-Median tray_private_mb), (Get-Median tray_ws_mb)), ("{0:N0} MB private" -f (Get-Max tray_private_mb)), ((Get-Max tray_private_mb) -lt 30 -and (Get-Max tray_ws_mb) -lt 30)),
    @("Idle CPU use", "Under 0.5%", ("{0:N3}%" -f (Get-Median idle_cpu_pct)), ("{0:N3}%" -f (Get-Max idle_cpu_pct)), ((Get-Max idle_cpu_pct) -lt 0.5))
)

$md = @()
$md += "# Sup performance run, $(Get-Date -Format 'yyyy-MM-dd HH:mm')"
$md += ""
$hw.GetEnumerator() | ForEach-Object { $md += "- $($_.Key): $($_.Value)" }
$md += "- Sup display: $hz Hz, timing: $($first.timing), power: $($first.power)"
$md += "- Dataset: $Chats chats, $Messages messages, $($first.messages_in_memory) messages in memory after launch"
$md += "- Runs: $($results.Count). Typical is the median across runs. Slow is the worst run's 95th percentile."
$md += ""
$md += "| Target | Goal | Typical | Slow | Result |"
$md += "| --- | --- | --- | --- | --- |"
foreach ($row in $rows) {
    $verdict = if ($null -eq $row[4]) { 'Unverified' } elseif ($row[4]) { 'Pass' } else { 'Miss' }
    $md += "| $($row[0]) | $($row[1]) | $($row[2]) | $($row[3]) | $verdict |"
}
$md += ""
$md += "| Detail | Typical | Slow |"
$md += "| --- | --- | --- |"
$startup = @($first.Keys | Where-Object { $_ -like "startup_*_ms" } | Sort-Object { [double]$first[$_] })
foreach ($k in @("process_to_main_ms") + $startup + @("event_loop_ms", "first_frame_ms", "switch_handler_p50", "switch_cold_frame_p50", "switch_cold_frame_p95", "key_handler_p50", "scroll_typical_ms", "scroll_draw_p50", "restore_ms")) {
    $md += "| $k | $(Format-Ms (Get-Median $k)) | $(Format-Ms (Get-Max $k)) |"
}
foreach ($k in "messages_in_memory", "messages_in_memory_settled", "idle_frames", "scroll_missed", "scroll_cpu_one_core_pct", "tray_cpu_pct", "peak_private_mb") {
    $md += "| $k | $(Get-Median $k) | $(Get-Max $k) |"
}
if ($last.burst_messages) {
    $md += ""
    $md += "Burst: $($last.burst_arrived) of $($last.burst_messages) mock messages shown in $($last.burst_ms) ms, $($last.burst_duplicates) duplicates, $($last.burst_fps) fps with $($last.burst_missed) missed frames, $($last.burst_cpu_one_core_pct)% of one core. Private bytes $($last.burst_before_private_mb) MB before, $($last.burst_after_private_mb) MB after."
}
$summary = Join-Path $Out "summary.md"
$md | Set-Content -Encoding utf8 $summary
$md
"Raw results: $Out"
