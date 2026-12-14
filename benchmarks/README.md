# Windows listening comparison

Run the packaged x64 applications on the same PC, one at a time. The scripts observe an existing process or read saved data. They leave app launches, music selection and power settings to the tester.

| Build label | Project | What to include |
| --- | --- | --- |
| `Reference` | [Metrolist](https://github.com/MetrolistGroup/Metrolist) | Desktop app and dedicated helpers |
| `Limusic` | [Limusic](https://github.com/SimoHypers/limusic) | Desktop app and its dedicated WebView and playback processes |
| `Rust` | [Metrolist Rust](https://github.com/angrycat67/Metrolist-Rust) | Desktop app and any dedicated helpers |

Limusic is a feature and performance reference. Compare the same search, queue and playback tasks on each client. For memory comparisons, attribute the whole process tree. Keep sign-in, video, lyrics and other optional features in the same state across builds.

## Reproduce the large-library workload

For a Rust-only regression check, run these commands at the workspace root with Cargo on PATH. The example requires a new directory and creates a local library and paused queue of 50,000 synthetic entries. The file paths are placeholders for navigation and memory checks. Use real audio fixtures for listening tests.

```powershell
$profilePath = Join-Path (Get-Location) "target\profile-$([guid]::NewGuid())"
cargo run --release --locked -p metro-library --example seed_profile -- $profilePath
if ($LASTEXITCODE) { throw 'Profile generation failed' }
$env:METROLIST_RUST_PROFILE = $profilePath
.\target\release\metrolist-rust.exe
```

Use a dedicated shell so the profile override ends when you close it. Preserve one copy of the database before launching the app to repeat the same workload across builds. The script for collecting metrics runs in a separate shell.

## Prepare matched runs

1. Record the upstream release and commit, Rust commit and lockfile, package SHA-256 hashes, Windows build, hardware, GPU driver and rendering backend, display scaling and fixed refresh rate, window size, power plan, AC or battery state, audio device, quality and volume. Record the library and playlist counts, workload identifiers and cache state. Omit account identifiers and secrets.
2. Use an isolated writable copy of the [upstream portable package](https://github.com/MetrolistGroup/Metrolist/blob/8d437c7da00713286edada215d6b93e4e9646516/docs/desktop.md) with `portable.txt` beside its executable. Some WebView and credential state still lives in the Windows user profile. In a separate PowerShell session set `$env:METROLIST_RUST_PROFILE` to a dedicated absolute directory before starting the Rust build. Use the same test account, ordered playlist, artwork and audio. Use separate Windows test profiles for genuine first-run comparisons. Keep personal profiles untouched.
3. Freeze the test script and variation rule before tuning. Measure the reference against itself across repeated runs first. Record its interquartile range (IQR) and the timer resolution per metric. One conservative rule is to require median paired improvement greater than both values in **two separate sessions**, with no regression of comparable size in secondary measures. Repeat noisy runs. Ties, missing evidence or unsupported capture remain inconclusive.
4. For each reference, alternate reference then Rust for odd pairs, Rust then reference for even pairs. Start with ten pairs per launch and scrolling condition, plus three pairs of at least ten minutes for sustained listening. Repeat the entire comparison in another session. Keep the assignment of each pair even when a run fails and record the failure. Document any rerun under a fresh ID.

## Measure idle and playback

Run these commands from `benchmarks` in PowerShell. Replace the example PIDs with the actual long-lived root from Task Manager. Allow the helper processes to settle before starting. Run each command during its corresponding test, closing that build before opening the next.

```powershell
.\Measure-Session.ps1 -RootProcessId 1234 -Build Reference -Session day1 -Pair 1 -Scenario Smoke
.\Measure-Session.ps1 -RootProcessId 1234 -Build Reference -Session day1 -Pair 1 -Scenario Playback
.\Measure-Session.ps1 -RootProcessId 4321 -Build Limusic -Session day1 -Pair 1 -Scenario Playback
.\Measure-Session.ps1 -RootProcessId 5678 -Build Rust -Session day1 -Pair 1 -Scenario Playback
```

`Smoke` defaults to five seconds and is excluded from comparison. Use `Idle` with playback stopped for a separate CPU check. Playback and idle default to 600 seconds, sampled every five seconds. Keep the interval and duration the same within a condition.

The sampler follows parent PIDs from [Win32_Process](https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-process), checks creation times, and sums the private resident working set from `Win32_PerfRawData_PerfProc_Process.WorkingSetPrivate`. It reports the mean of these sums in MiB. CPU seconds per minute use the combined change in user and kernel time over the measured wall time. Multiple cores can contribute simultaneously. Raw samples include PIDs, process start ticks, private resident bytes and cumulative CPU ticks.

Verify that the sampled PIDs include every dedicated helper. Use `-AdditionalRootProcessId 111,222` for detached helpers that belong exclusively to the measured app. The collector counts overlapping trees once. Use an ETW trace with explicit process attribution for shared hosts or helpers that start and exit between samples. A visible tree change or missing counter stops the script and leaves partial samples for inspection.

## Measure speed and smoothness

- Time from process creation to the first successful selection of the same library row. Use a synchronized trace or frame recording showing the input and its effect. An open window alone is insufficient. Record first and repeat starts separately. If onboarding intervenes, record it separately and leave the first selectable row time unverified unless both flows are comparable.
- Measure input to actual audio onset and next-track onset using a time-aligned output recording. Separate cached and uncached streams. Count audible interruptions and input delays during the same sequence. For battery checks use repeated unplugged sessions with comparable starting charge and thermal state.
- While playing the same track, continuously scroll the same section of a long playlist for the same duration at the same rate. Keep the queue and artwork cache in identical states. Capture the displayed frame intervals for the main scrolling window. Check [PresentMon's backend limitations](https://github.com/GameTechDev/PresentMon#analyzing-opengl-and-vulkan-applications) and confirm that the trace follows visible motion. A software renderer or an untracked compositor may need external high-speed video.

For a valid [PresentMon CSV](https://github.com/GameTechDev/PresentMon/blob/main/README-ConsoleApplication.md#csv-columns), retain the raw trace and export a copy trimmed to continuous motion on a single PID and swap chain. Use the actual fixed refresh rate. Keep variable refresh off for this estimate.

```powershell
.\Measure-Scroll.ps1 -Trace .\runs\day1-ref-1.csv -RefreshHz 60 -Build Reference -Session day1 -Pair 1
.\Measure-Scroll.ps1 -Trace .\runs\day1-rust-1.csv -RefreshHz 60 -Build Rust -Session day1 -Pair 1
```

The script uses `DisplayedTime` in milliseconds, excluding `NA` frames that were never displayed. Each displayed interval contributes its nearest whole number of refresh periods minus one, floored at zero. These are **estimated missed refreshes**. Validate them against visible motion before drawing conclusions. When both builds miss zero, use the nearest-rank 95th percentile displayed interval. A tie cannot demonstrate a gain.

## Compare observations

Run `.\Test-Collectors.ps1` to check process attribution, grouping and calculations with synthetic data in an isolated subdirectory of `runs`. This check uses no real account or playback session.

Put externally timed results in `runs/*.metrics.csv`, one row per measurement, using the schema below. The example is synthetic. Use a separate scenario for each cache state and workload, invariant decimal points and consistent units. Omit unavailable values and list those gaps in the report. Keep raw traces private.

```csv
Session,Scenario,Pair,Build,Metric,Value
day1,RepeatLaunch,1,Reference,SelectableRowMs,470
day1,RepeatLaunch,1,Rust,SelectableRowMs,450
```

```powershell
.\Compare-Sessions.ps1 | Format-List
.\Compare-Sessions.ps1 -ReferenceBuild Limusic | Format-List
.\Compare-Sessions.ps1 | Export-Csv -LiteralPath .\runs\report.csv
```

For each session, scenario, metric and pair, supply exactly one Rust row and one row for each reference under test. Two references may share the Rust measurement. Use distinct session IDs for separate Rust runs. The report groups each comparison by `ReferenceBuild` and keeps Metrolist and Limusic results separate. All measures use lower values for better outcomes, so a positive paired difference favors Rust. The output shows each difference, its median and IQR, and both builds' medians and IQRs using interpolated quartiles. Check planned pair counts and secondary outcomes before interpreting results.
