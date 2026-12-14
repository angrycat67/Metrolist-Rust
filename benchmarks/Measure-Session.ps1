#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [ValidateRange(1,2147483647)] [int] $RootProcessId,
    [Parameter(Mandatory)] [ValidateSet('Reference','Limusic','Rust')] [string] $Build,
    [Parameter(Mandatory)] [ValidatePattern('^[a-zA-Z0-9_-]+$')] [string] $Session,
    [Parameter(Mandatory)] [ValidateRange(1,99999)] [int] $Pair,
    [Parameter(Mandatory)] [ValidateSet('Idle','Playback','Smoke')] [string] $Scenario,
    [ValidateRange(1,86400)] [int] $Seconds = 600,
    [ValidateRange(1,60)] [int] $IntervalSeconds = 5,
    [string] $Directory = (Join-Path $PSScriptRoot 'runs'),
    # Include only detached helpers dedicated to this run. Shared hosts need a separate trace.
    [ValidateRange(1,2147483647)] [int[]] $AdditionalRootProcessId = @()
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$csv = @{ Encoding = 'UTF8' }
if ($PSVersionTable.PSVersion.Major -lt 6) { $csv.NoTypeInformation = $true }
if ($Scenario -eq 'Smoke' -and !$PSBoundParameters.ContainsKey('Seconds')) { $Seconds = 5 }
if ($Scenario -eq 'Playback' -and $Seconds -lt 600) {
    throw 'Use at least 600 seconds for playback or use Smoke for a collector check.'
}
if ($IntervalSeconds -gt $Seconds) { throw 'Interval exceeds the observation window.' }
$roots = @($RootProcessId) + $AdditionalRootProcessId
$null = New-Item -ItemType Directory -Force -Path $Directory
$prefix = Join-Path $Directory "$Session-$Scenario-$Pair-$Build"
$raw = "$prefix.samples.csv"
$metrics = "$prefix.metrics.csv"
if ((Test-Path -LiteralPath $raw) -or (Test-Path -LiteralPath $metrics)) {
    throw "Run already exists at $prefix. Choose another pair or session."
}

function Read-MetrolistTree {
    # A helper supplied explicitly may already be a descendant. Count each PID once.
    $processes = Get-CimInstance -ClassName Win32_Process -Property ProcessId,ParentProcessId,Name,CreationDate,KernelModeTime,UserModeTime
    $members = @{}
    foreach ($number in $roots) {
        $root = $processes | Where-Object ProcessId -EQ $number
        if (!$root -or $null -eq $root.CreationDate) { throw "Root PID $number exited or is unavailable." }
        $members[$number] = $root
    }
    do {
        $count = $members.Count
        foreach ($child in $processes) {
            $parent = $members[[int]$child.ParentProcessId]
            if ($parent -and $null -eq $child.CreationDate) {
                throw "Cannot determine start time of child PID $($child.ProcessId). Discard this run."
            }
            if ($parent -and $child.CreationDate -ge $parent.CreationDate) {
                $members[[int]$child.ProcessId] = $child
            }
        }
    } until ($members.Count -eq $count)

    $memory = @{}
    foreach ($item in Get-CimInstance -ClassName Win32_PerfRawData_PerfProc_Process -Property IDProcess,WorkingSetPrivate) {
        $memory[[int]$item.IDProcess] = $item.WorkingSetPrivate
    }
    foreach ($number in ($members.Keys | Sort-Object)) {
        $p = $members[$number]
        if ($null -eq $memory[$number] -or $null -eq $p.CreationDate -or
            $null -eq $p.UserModeTime -or $null -eq $p.KernelModeTime) {
            throw "Missing counters for PID $number. Discard this run and investigate."
        }
        [pscustomobject]@{
            ProcessId = $number
            Parent = [int]$p.ParentProcessId
            ProcessName = $p.Name
            SuppliedRoot = $number -in $roots
            Created = $p.CreationDate.ToUniversalTime().Ticks
            PrivateBytesResident = [long]$memory[$number]
            CpuTicks = [long]$p.UserModeTime + [long]$p.KernelModeTime
        }
    }
}

$watch = [Diagnostics.Stopwatch]::StartNew()
$started = [DateTime]::UtcNow.ToString('o')
$first = $null
$sum = 0.0
$count = 0
do {
    $sample = @(Read-MetrolistTree)
    $elapsed = $watch.Elapsed.TotalSeconds
    $sample | Select-Object @{n='StartedUtc'; e={$started}}, @{n='ElapsedSeconds'; e={$elapsed.ToString('R', [Globalization.CultureInfo]::InvariantCulture)}}, * |
        Export-Csv -LiteralPath $raw -Append @csv

    $keys = ($sample | ForEach-Object { "$($_.ProcessId)/$($_.Created)" }) -join ','
    $cpu = ($sample | Measure-Object -Property CpuTicks -Sum).Sum
    if ($null -eq $first) {
        $first = $elapsed
        $initialCpu = $cpu
        $expected = $keys
    } elseif ($keys -ne $expected) {
        throw 'Process tree changed. Retain the partial raw data and rerun after warm-up or use an ETW trace.'
    }
    $sum += ($sample | Measure-Object -Property PrivateBytesResident -Sum).Sum
    $count++
    $duration = $elapsed - $first
    if ($duration -ge $Seconds) { break }
    $deadline = $first + [Math]::Min([double]$Seconds, $count * $IntervalSeconds)
    $wait = [Math]::Ceiling(($deadline - $watch.Elapsed.TotalSeconds) * 1000)
    if ($wait -gt 0) { Start-Sleep -Milliseconds $wait }
} while ($true)

$values = [ordered]@{
    PrivateWorkingSetMiB = $sum / $count / 1MB
    CpuSecondsPerMinute = ($cpu - $initialCpu) / [TimeSpan]::TicksPerSecond * 60 / $duration
}
$values.GetEnumerator() | ForEach-Object {
    [pscustomobject]@{
        Session = $Session
        Scenario = $Scenario
        Pair = $Pair
        Build = $Build
        Metric = $_.Key
        Value = $_.Value.ToString('R', [Globalization.CultureInfo]::InvariantCulture)
    }
} | Export-Csv -LiteralPath $metrics -NoClobber @csv
Import-Csv -LiteralPath $metrics
