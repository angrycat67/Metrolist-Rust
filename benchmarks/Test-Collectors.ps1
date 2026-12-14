#requires -Version 5.1
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$bench = $PSScriptRoot
$run = Join-Path $bench ("runs\synthetic-" + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $run -Force
function Assert-Scenario([bool]$Condition,[string]$Message) {
    if (!$Condition) { throw $Message }
}
function Assert-InvalidScenario([scriptblock]$Action, [string]$Pattern) {
    try { & $Action | Out-Null } catch {
        if ($_.Exception.Message -notmatch $Pattern) { throw }
        return
    }
    throw "Expected an exception matching $Pattern"
}

# Only the synthetic collector test below shadows this cmdlet in its own scope.
& {
    $clock = @{Tick=0; Churn=$false}
    function Get-CimInstance {
        param([string] $ClassName, [string[]] $Property)
        if ($ClassName -eq 'Win32_Process') { $clock.Tick += 1 }
        elseif ($ClassName -ne 'Win32_PerfRawData_PerfProc_Process') { throw 'Unknown fixture' }
        foreach ($p in @(
            @(21,20,11,8), @(11,10,11,2), @(10,1,10,1), @(12,10,1,16), @(20,1,10,4), @(30,1,10,32)
        )) {
            if ($clock.Churn -and $clock.Tick -gt 1 -and $p[0] -eq 11) {continue}
            [pscustomobject]@{
                ProcessId = $p[0]; ParentProcessId = $p[1]; Name = "Test$($p[0]).exe"
                CreationDate = [datetime]::new(2020,1,1,0,0,$p[2],[DateTimeKind]::Utc)
                UserModeTime = $clock.Tick * 100000; KernelModeTime=10000
                IDProcess = $p[0]; WorkingSetPrivate = $p[3] * 1MB
            }
        }
    }
    foreach ($build in 'Reference','Limusic','Rust') {
        $args1 = @{ Directory=$run; Session='session'; Pair=1; Build=$build; Scenario='Idle'; Seconds=1; IntervalSeconds=1; RootProcessId=10 }
        if ($build -eq 'Limusic') { $args1.AdditionalRootProcessId = @(11,20,20) }
        $results = @(& "$bench\Measure-Session.ps1" @args1)
        $raw = @(Import-Csv -LiteralPath "$run\session-Idle-1-$build.samples.csv")
        $expectedMiB = if ($build -eq 'Limusic') { 15 } else { 3 }
        Assert-Scenario ([double]($results | Where-Object Metric -eq 'PrivateWorkingSetMiB').Value -eq $expectedMiB) "Incorrect private MiB sum for $build"
        Assert-Scenario ([double]($results | Where-Object Metric -eq 'CpuSecondsPerMinute').Value -gt 0) 'CPU metric missing'
        $expectedPids = if ($build -eq 'Limusic') { '10,11,20,21' } else { '10,11' }
        Assert-Scenario ((($raw.ProcessId | Sort-Object -Unique) -join ',') -eq $expectedPids) 'Wrong process membership'
        if ($build -eq 'Limusic') {
            Assert-Scenario (($raw | Where-Object ProcessId -eq '21' | Select-Object -First 1).SuppliedRoot -eq 'False') 'Wrong root flag'
            Assert-Scenario (($raw | Where-Object ProcessId -eq '20' | Select-Object -First 1).ProcessName -eq 'Test20.exe') 'Missing detached process name'
        }
    }
    $args1.Pair = 2
    $args1.AdditionalRootProcessId = @(99)
    Assert-InvalidScenario { & "$bench\Measure-Session.ps1" @args1 } 'Root PID 99 exited'
    $args1.Remove('AdditionalRootProcessId')
    $clock.Churn=$true
    $clock.Tick=0
    Assert-InvalidScenario { & "$bench\Measure-Session.ps1" @args1 } 'Process tree changed'
    Assert-Scenario (!(Test-Path "$run\session-Idle-2-Rust.metrics.csv")) 'Changed tree left invalid metrics'
}
foreach ($build in 'Reference','Limusic','Rust') {
    $long = @{Reference='33.3';Limusic='50';Rust='16.6'}[$build]
    $trace = Join-Path $run "$build.csv"
    $lines = @('ProcessID,SwapChainAddress,DisplayedTime','99,0x01,NA') + @('99,0x01,16.6') * 18 + @("99,0x01,$long") * 2
    $lines | Set-Content -LiteralPath $trace -Encoding ASCII
    & "$bench\Measure-Scroll.ps1" -Trace $trace -RefreshHz 60 -Directory $run -Session session -Pair 1 -Build $build | Out-Null
}
@'
Session,Scenario,Pair,Build,Metric,Value
session,Launch,1,Reference,Time,500
session,Launch,1,Limusic,Time,400
session,Launch,1,Rust,Time,450
session,Launch,10,Reference,Time,490
session,Launch,10,Limusic,Time,390
session,Launch,10,Rust,Time,410
session,Launch,2,Rust,Time,420
session,Launch,2,Reference,Time,440
session,Launch,2,Limusic,Time,380
session,Smoke,2,Limusic,Time,99
session,Legacy,1,Reference,Time,400
session,Legacy,1,Rust,Time,410
session,Independent,1,Limusic,Time,411
session,Independent,1,Rust,Time,401
'@ | Set-Content -LiteralPath "$run\manual.metrics.csv" -Encoding ASCII
$all = @(& "$bench\Compare-Sessions.ps1" -Directory $run)
$base = @(& "$bench\Compare-Sessions.ps1" -Directory $run -ReferenceBuild Reference)
$alt = @(& "$bench\Compare-Sessions.ps1" -Directory $run -ReferenceBuild Limusic)
Assert-Scenario ($all.Count -eq 12 -and $base.Count -eq 6 -and $alt.Count -eq 6) 'Unexpected grouping'
Assert-Scenario (($alt | Where-Object Metric -eq 'FrameP95Ms').PairedMedian -eq 33.4) 'P95 formula changed'
Assert-Scenario (($alt | Where-Object Metric -eq 'EstimatedMissedRefreshes').PairedMedian -eq 4) 'Missed refreshes'
Assert-Scenario (($alt | Where-Object Metric -eq 'PrivateWorkingSetMiB').PairedMedian -eq 12) 'Private memory pair'
$r = $base | Where-Object Scenario -eq 'Launch'
$l = $alt | Where-Object Scenario -eq 'Launch'
Assert-Scenario ($r.PairedMedian -eq 50 -and $r.PairedIQR -eq 30 -and $r.ReferenceMedian -eq 490 -and $r.RustMedian -eq 420) 'Reference calculation'
Assert-Scenario ($l.PairedMedian -eq -40 -and $l.PairedIQR -eq 15 -and $l.Pairs -eq 3 -and $l.DifferencesByPair -eq '1=-50 2=-40 10=-20') 'Limusic calculations or numeric sort'
$invalid = Join-Path $run 'invalid.metrics.csv'
foreach ($bad in @(
    @('session,Launch,1,Limusic,Time,4','Duplicate Limusic'),
    @('session,Launch,1,Reference,Time,4','Duplicate Reference'),
    @('session,Launch,1,Rust,Time,4','Need one Rust'),
    @('session,Launch,7,Rust,Time,4','Need one Rust'),
    @('session,Launch,7,Limusic,Time,4','Need one Rust'),
    @('session,Launch,1,Unknown,Time,4','Invalid run identifier')
)) {
    @('Session,Scenario,Pair,Build,Metric,Value',$bad[0]) | Set-Content -LiteralPath $invalid -Encoding ASCII
    Assert-InvalidScenario { & "$bench\Compare-Sessions.ps1" -Directory $run } $bad[1]
}
# Smoke rows are always excluded. Leave the generated data valid for inspection.
@('Session,Scenario,Pair,Build,Metric,Value','session,Smoke,3,Rust,Time,3') | Set-Content -LiteralPath $invalid -Encoding ASCII
$all | Where-Object { $_.Scenario -ne 'Idle' } | Format-Table Scenario,ReferenceBuild,Metric,Pairs,PairedMedian,PairedIQR
"Passed synthetic checks in PowerShell $($PSVersionTable.PSVersion), $run"
