# Sample memory and CPU of a running desktop app, for manual comparisons.
# Example: .\scripts\sample-process.ps1 -Name WhatsApp -Seconds 10
# Run it yourself. It reads process counters only and opens no window.
param(
    [Parameter(Mandatory = $true)][string]$Name,
    [int]$Seconds = 10
)

$procs = Get-Process -Name $Name -ErrorAction Stop
$cores = (Get-CimInstance Win32_Processor | Measure-Object NumberOfLogicalProcessors -Sum).Sum
$cpu0 = ($procs | ForEach-Object { $_.TotalProcessorTime.TotalSeconds } | Measure-Object -Sum).Sum
Start-Sleep -Seconds $Seconds
$procs = Get-Process -Name $Name
$cpu1 = ($procs | ForEach-Object { $_.TotalProcessorTime.TotalSeconds } | Measure-Object -Sum).Sum
$ws = ($procs | Measure-Object WorkingSet64 -Sum).Sum / 1MB
$private = ($procs | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB

[pscustomobject]@{
    Name             = $Name
    Processes        = $procs.Count
    WorkingSetMB     = [math]::Round($ws, 1)
    PrivateBytesMB   = [math]::Round($private, 1)
    CpuPercentOfAll  = [math]::Round(($cpu1 - $cpu0) / $Seconds / $cores * 100, 2)
} | Format-List
