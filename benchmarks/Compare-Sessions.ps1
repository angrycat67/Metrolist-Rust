#requires -Version 5.1
[CmdletBinding()]
param(
    [string] $Directory = (Join-Path $PSScriptRoot 'runs')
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
            $row.Metric -notmatch '^[a-zA-Z0-9_-]+$' -or $row.Build -notin 'Reference','Rust' -or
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

foreach ($group in ($rows | Group-Object -Property Session, Scenario, Metric)) {
    $paired = @(foreach ($pair in ($group.Group | Group-Object -Property Pair | Sort-Object { [int]$_.Name })) {
        $reference = @($pair.Group | Where-Object Build -EQ Reference)
        $rust = @($pair.Group | Where-Object Build -EQ Rust)
        if ($reference.Count -ne 1 -or $rust.Count -ne 1) {
            throw "Need exactly one measurement per build in $($group.Name), pair $($pair.Name)."
        }
        [pscustomobject]@{
            Pair = $pair.Name
            Reference = $reference[0].Value
            Rust = $rust[0].Value
            Difference = $reference[0].Value - $rust[0].Value
        }
    })
    $first = $group.Group[0]
    [pscustomobject]@{
        Session = $first.Session
        Scenario = $first.Scenario
        Metric = $first.Metric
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
