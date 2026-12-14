#requires -Version 5.1
[CmdletBinding()]
param(
    [string] $Directory = (Join-Path $PSScriptRoot 'runs'),
    [ValidateSet('Reference','Limusic')] [string] $ReferenceBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Linear interpolation between adjacent ordered observations.
function Get-MetrolistQuantile([double[]] $Values, [double] $Probability) {
    $sorted = @($Values | Sort-Object)
    $index = ($sorted.Count - 1) * $Probability
    $lo = [int][Math]::Floor($index)
    $hi = [int][Math]::Ceiling($index)
    $sorted[$lo] + ($sorted[$hi] - $sorted[$lo]) * ($index - $lo)
}

function Get-MetrolistSpread([double[]] $Values) {
    (Get-MetrolistQuantile $Values 0.75) - (Get-MetrolistQuantile $Values 0.25)
}

$rows = foreach ($file in Get-ChildItem -LiteralPath $Directory -Filter '*.metrics.csv' -File) {
    foreach ($row in Import-Csv -LiteralPath $file.FullName) {
        if ($row.Scenario -eq 'Smoke') { continue }
        if ($row.Session -notmatch '^[a-zA-Z0-9_-]+$' -or $row.Scenario -notmatch '^[a-zA-Z0-9_-]+$' -or
            $row.Metric -notmatch '^[a-zA-Z0-9_-]+$' -or $row.Build -notin 'Reference','Limusic','Rust' -or
            $row.Pair -notmatch '^[1-9][0-9]*$') {
            throw "Invalid run identifier in $($file.Name)."
        }
        $value = [double]::Parse($row.Value, [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture)
        if ([double]::IsNaN($value) -or [double]::IsInfinity($value) -or $value -lt 0) {
            throw "Invalid $($row.Metric) value in $($file.Name)."
        }
        [pscustomobject]@{
            Session = $row.Session
            Scenario = $row.Scenario
            Metric = $row.Metric
            Pair = [int]$row.Pair
            Build = $row.Build
            Value = $value
        }
    }
}
if (!$rows) { throw 'No non-smoke observations found.' }

# Join within the original observation key first. Two named references can
# share a Rust observation, but their paired differences must never be pooled.
$observations = foreach ($pair in ($rows | Group-Object -Property Session, Scenario, Metric, Pair)) {
    $rust = @($pair.Group | Where-Object Build -EQ Rust)
    if ($rust.Count -ne 1 -or $pair.Count -lt 2) {
        throw "Need one Rust measurement and a reference in $($pair.Name)."
    }
    foreach ($name in 'Reference','Limusic') {
        $reference = @($pair.Group | Where-Object Build -EQ $name)
        if ($reference.Count -gt 1) { throw "Duplicate $name measurement in $($pair.Name)." }
        if (!$reference.Count -or ($ReferenceBuild -and $name -ne $ReferenceBuild)) { continue }
        [pscustomobject]@{
            Session = $rust[0].Session
            Scenario = $rust[0].Scenario
            Metric = $rust[0].Metric
            ReferenceBuild = $name
            Pair = $rust[0].Pair
            Reference = $reference[0].Value
            Rust = $rust[0].Value
            Difference = $reference[0].Value - $rust[0].Value
        }
    }
}
if (!$observations) { throw "No paired observations for $ReferenceBuild." }

foreach ($group in ($observations | Group-Object -Property Session, Scenario, Metric, ReferenceBuild)) {
    $paired = @($group.Group | Sort-Object -Property Pair)
    $first = $paired[0]
    [pscustomobject]@{
        Session = $first.Session
        Scenario = $first.Scenario
        Metric = $first.Metric
        ReferenceBuild = $first.ReferenceBuild
        Pairs = $paired.Count
        ReferenceMedian = Get-MetrolistQuantile $paired.Reference 0.5
        ReferenceIQR = Get-MetrolistSpread $paired.Reference
        RustMedian = Get-MetrolistQuantile $paired.Rust 0.5
        RustIQR = Get-MetrolistSpread $paired.Rust
        PairedMedian = Get-MetrolistQuantile $paired.Difference 0.5
        PairedIQR = Get-MetrolistSpread $paired.Difference
        DifferencesByPair = ($paired | ForEach-Object { "$($_.Pair)=$($_.Difference)" }) -join ' '
    }
}
