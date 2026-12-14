#requires -Version 5.1
# Input is a PresentMon CSV trimmed to continuous scrolling on a fixed-refresh display.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Trace,
    [Parameter(Mandatory)] [ValidateRange(1,1000)] [double] $RefreshHz,
    [Parameter(Mandatory)] [ValidateSet('Reference','Limusic','Rust')] [string] $Build,
    [Parameter(Mandatory)] [ValidatePattern('^[a-zA-Z0-9_-]+$')] [string] $Session,
    [Parameter(Mandatory)] [ValidateRange(1,99999)] [int] $Pair,
    [string] $Directory = (Join-Path $PSScriptRoot 'runs')
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$culture = [Globalization.CultureInfo]::InvariantCulture
$source = $null
$missed = 0L
$intervals = @(foreach ($frame in Import-Csv -LiteralPath $Trace) {
    $key = "$($frame.ProcessID)/$($frame.SwapChainAddress)"
    if (!$source) { $source = $key }
    if ($source -ne $key) { throw 'Select a single process and the scrolling window swap chain.' }
    if ($frame.DisplayedTime -eq 'NA') { continue }
    $ms = [double]::Parse($frame.DisplayedTime, [Globalization.NumberStyles]::Float, $culture)
    if ($ms -le 0 -or [double]::IsNaN($ms) -or [double]::IsInfinity($ms)) {
        throw 'Invalid displayed frame duration.'
    }
    $missed += [Math]::Max(0.0, [Math]::Round($ms * $RefreshHz / 1000, [MidpointRounding]::AwayFromZero) - 1)
    $ms
})
if ($intervals.Count -lt 20) { throw 'Need at least 20 displayed intervals to calculate the 95th percentile.' }

$ordered = @($intervals | Sort-Object)
$rank = [int][Math]::Ceiling($ordered.Count * 0.95) - 1
$values = [ordered]@{
    EstimatedMissedRefreshes = [double]$missed
    FrameP95Ms = $ordered[$rank]
}
$null = New-Item -ItemType Directory -Force -Path $Directory
$metrics = Join-Path $Directory "$Session-Scroll-$Pair-$Build.metrics.csv"
$csv = @{ Encoding = 'UTF8' }
if ($PSVersionTable.PSVersion.Major -lt 6) { $csv.NoTypeInformation = $true }
$values.GetEnumerator() | ForEach-Object {
    [pscustomobject]@{
        Session = $Session
        Scenario = 'Scroll'
        Pair = $Pair
        Build = $Build
        Metric = $_.Key
        Value = $_.Value.ToString('R', $culture)
    }
} | Export-Csv -LiteralPath $metrics -NoClobber @csv
Import-Csv -LiteralPath $metrics
