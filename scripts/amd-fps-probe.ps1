<#
.SYNOPSIS
    Read-only FPS, VRAM, hitch, and GPU pass-time analyzer for Vodka_AMD logs.

.DESCRIPTION
    Parses a Vodka_AMD launcher.log (or vodka.exe stderr log) and summarizes:
      - Gameplay FPS, ms/frame, CPU preparing ms, and draw calls
      - VRAM usage vs target_mb, over_target_samples, pool_mb, heap free space, and RT slabs
      - Hitch counts and breakdown (dt_ms, prep_ms, thin_wait_ms, gpu_wait_ms, pso_wait_ms)
      - Detailed submission sub-phases when LARP_LOG_HITCH_DETAIL=1 is enabled
      - Top GPU passes and shader programs when LARP_CARD_TIMES=all (or 1) is enabled
      - AnyX AOT Layer A (DXIL) and Layer B (PSO blob) hit/miss stats

    Supports A/B comparison between two logs with -Compare, and prints safe
    one-variable-at-a-time RX 6600 XT profiling commands with -PrintProbeCommands.

.EXAMPLE
    .\scripts\amd-fps-probe.ps1 -Log "G:\VODKA-AMD\logs\launcher.log"
    .\scripts\amd-fps-probe.ps1 -Log "baseline.log" -Compare "trim640.log"
    .\scripts\amd-fps-probe.ps1 -PrintProbeCommands
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [string]$Log = "G:\VODKA-AMD\logs\launcher.log",

    [string]$Compare,

    [int]$Session = 0,

    [switch]$AllSessions,

    [int]$TopPasses = 12,

    [switch]$PrintProbeCommands
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ($PrintProbeCommands) {
    Write-Host @"
=== Safe 1-Variable-At-A-Time RX 6600 XT Profiling Commands ===
Run each test in the SAME spot (same save, ~60-90 seconds of gameplay),
then copy G:\VODKA-AMD\logs\launcher.log before starting the next run.

1. Baseline + GPU/CPU Profiler (measures exact pass ms + CPU prep breakdown):
   `$env:LARP_CARD_TIMES = "all"
   `$env:LARP_LOG_HITCH_DETAIL = "1"
   & "G:\VODKA-AMD\vodka-launcher.exe"

2. Test Pool Floor Trim 640 MiB (either in Launcher: Settings -> Advanced -> Memory -> Pool floor trim = 640, or env):
   `$env:LARP_CARD_TIMES = "all"
   `$env:LARP_LOG_HITCH_DETAIL = "1"
   `$env:LARP_POOL_FLOOR_TRIM_MB = "640"
   & "G:\VODKA-AMD\vodka-launcher.exe"

3. Isolated A/B driver switch tests (ONLY test one at a time, clear others first!):
   # 3a) Barrier folding (check for visual artifacts / TDR):
   Remove-Item Env:LARP_ASYNC_COMPUTE, Env:LARP_RT_GLOBAL_BARRIERS -ErrorAction SilentlyContinue
   `$env:LARP_FOLD_BARRIERS = "1"

   # 3b) Async compute queue (check compute overlap vs TDR):
   Remove-Item Env:LARP_FOLD_BARRIERS, Env:LARP_RT_GLOBAL_BARRIERS -ErrorAction SilentlyContinue
   `$env:LARP_ASYNC_COMPUTE = "1"

   # 3c) Scoped RT barriers instead of global barriers (check RT reflections/shadows stability):
   Remove-Item Env:LARP_FOLD_BARRIERS, Env:LARP_ASYNC_COMPUTE -ErrorAction SilentlyContinue
   `$env:LARP_RT_GLOBAL_BARRIERS = "0"

4. Compare two captured logs:
   .\scripts\amd-fps-probe.ps1 -Log "baseline.log" -Compare "test.log"
"@
    exit 0
}

function Get-Percentile {
    param([double[]]$Values, [double]$Pct)
    if (-not $Values -or $Values.Count -eq 0) { return 0.0 }
    $sorted = $Values | Sort-Object
    $idx = [Math]::Floor(($sorted.Count - 1) * $Pct)
    return [double]$sorted[$idx]
}

function Get-Avg {
    param([double[]]$Values)
    if (-not $Values -or $Values.Count -eq 0) { return 0.0 }
    $sum = 0.0
    foreach ($v in $Values) { $sum += $v }
    return $sum / $Values.Count
}

function Get-Max {
    param([double[]]$Values)
    if (-not $Values -or $Values.Count -eq 0) { return 0.0 }
    $m = [double]$Values[0]
    foreach ($v in $Values) { if ($v -gt $m) { $m = $v } }
    return $m
}

function Get-Min {
    param([double[]]$Values)
    if (-not $Values -or $Values.Count -eq 0) { return 0.0 }
    $m = [double]$Values[0]
    foreach ($v in $Values) { if ($v -lt $m) { $m = $v } }
    return $m
}

function Parse-LogFile {
    param([string]$Path, [int]$SessionIndex, [bool]$IncludeAll)

    if (-not (Test-Path -LiteralPath $Path)) {
        throw "Log file not found: $Path"
    }

    $lines = [System.IO.File]::ReadAllLines($Path)
    $sessionStarts = New-Object System.Collections.Generic.List[int]
    for ($i = 0; $i -lt $lines.Count; $i++) {
        if ($lines[$i] -match 'vodka build version|vodka\.exe run|Starting game\.\.\.|larp_gpu::host: adapter ') {
            if ($sessionStarts.Count -eq 0 -or ($i - $sessionStarts[$sessionStarts.Count - 1]) -gt 20) {
                $sessionStarts.Add($i)
            }
        }
    }

    $startLine = 0
    $endLine = $lines.Count - 1
    $selectedLabel = "full log"
    if (-not $IncludeAll -and $sessionStarts.Count -gt 0) {
        if ($SessionIndex -le 0) {
            $idx = $sessionStarts.Count - 1
        } else {
            $idx = [Math]::Min($SessionIndex - 1, $sessionStarts.Count - 1)
        }
        $startLine = $sessionStarts[$idx]
        if ($idx + 1 -lt $sessionStarts.Count) {
            $endLine = $sessionStarts[$idx + 1] - 1
        }
        $selectedLabel = "session $($idx + 1) of $($sessionStarts.Count) (lines $($startLine + 1)..$($endLine + 1))"
    }

    $fpsAll = New-Object System.Collections.Generic.List[double]
    $fpsGame = New-Object System.Collections.Generic.List[double]
    $msGame = New-Object System.Collections.Generic.List[double]
    $prepGame = New-Object System.Collections.Generic.List[double]
    $drawsGame = New-Object System.Collections.Generic.List[double]

    $cardMb = New-Object System.Collections.Generic.List[double]
    $targetMb = New-Object System.Collections.Generic.List[double]
    $headroomMb = New-Object System.Collections.Generic.List[double]
    $poolMb = New-Object System.Collections.Generic.List[double]
    $poolBudgetMb = New-Object System.Collections.Generic.List[double]
    $freeHeapMb = New-Object System.Collections.Generic.List[double]
    $smallTilesFreeMb = New-Object System.Collections.Generic.List[double]
    $rtSlabsMb = New-Object System.Collections.Generic.List[double]
    $overTargetTotal = 0L
    $atBudgetTotal = 0L
    $maxAbandoned = 0L

    $hitchDt = New-Object System.Collections.Generic.List[double]
    $hitchPrep = New-Object System.Collections.Generic.List[double]
    $hitchThin = New-Object System.Collections.Generic.List[double]
    $hitchGpu = New-Object System.Collections.Generic.List[double]
    $hitchPso = New-Object System.Collections.Generic.List[double]
    $hitchRes = New-Object System.Collections.Generic.List[double]

    $detailSetup = New-Object System.Collections.Generic.List[double]
    $detailRefresh = New-Object System.Collections.Generic.List[double]
    $detailSend = New-Object System.Collections.Generic.List[double]
    $detailMips = New-Object System.Collections.Generic.List[double]
    $detailCard = New-Object System.Collections.Generic.List[double]
    $detailSync = New-Object System.Collections.Generic.List[double]
    $detailRelay = New-Object System.Collections.Generic.List[double]

    $gfxQueueMs = New-Object System.Collections.Generic.List[double]
    $cmpQueueMs = New-Object System.Collections.Generic.List[double]
    $passSums = @{}
    $passCounts = @{}
    $progSums = @{}
    $progCounts = @{}

    $buildLine = $null
    $trimLine = $null
    $anyxLines = New-Object System.Collections.Generic.List[string]

    for ($i = $startLine; $i -le $endLine; $i++) {
        $line = $lines[$i]

        if (-not $buildLine -and $line -match 'vodka build version.*') {
            $buildLine = $Matches[0]
        }
        if ($line -match 'LARP_POOL_FLOOR_TRIM_MB.*') {
            $trimLine = $Matches[0]
        }
        if ($line -match 'anyx-aot:.*') {
            $anyxLines.Add($Matches[0])
        }

        # Frame summary line:
        # 35.3 fps, 28.4 ms/frame (4.7 ms preparing: copies 0.1 ms 0.1 MB; ...), 5253 draws/frame
        if ($line -match 'larp_gpu::host:\s+([0-9.]+)\s+fps,\s+([0-9.]+)\s+ms/frame\s+\(([0-9.]+)\s+ms\s+preparing:.*?\),\s+(\d+)\s+draws/frame') {
            $fps = [double]$Matches[1]
            $ms = [double]$Matches[2]
            $prep = [double]$Matches[3]
            $draws = [double]$Matches[4]
            $fpsAll.Add($fps)
            if ($draws -ge 500) {
                $fpsGame.Add($fps)
                $msGame.Add($ms)
                $prepGame.Add($prep)
                $drawsGame.Add($draws)
            }
            continue
        }

        # Card memory summary line (active gameplay when card_mb >= 3500)
        if ($line -match 'card memory summary' -and $line -match 'card_mb=(\d+)') {
            $cMb = [double]$Matches[1]
            if ($cMb -ge 3500) {
                $cardMb.Add($cMb)
                if ($line -match 'target_mb=(\d+)') { $targetMb.Add([double]$Matches[1]) }
                if ($line -match 'min_headroom_mb=(-?\d+)') { $headroomMb.Add([double]$Matches[1]) }
                if ($line -match 'over_target_samples=(\d+)') { $overTargetTotal += [long]$Matches[1] }
                if ($line -match 'at_budget_samples=(\d+)') { $atBudgetTotal += [long]$Matches[1] }
                if ($line -match 'pool_mb=(\d+)') { $poolMb.Add([double]$Matches[1]) }
                if ($line -match 'pool_budget_mb=(\d+)') { $poolBudgetMb.Add([double]$Matches[1]) }
                if ($line -match 'free_in_layer_heaps_mb=(\d+)') { $freeHeapMb.Add([double]$Matches[1]) }
                if ($line -match 'placed_small_tiles_free_mb=(\d+)') { $smallTilesFreeMb.Add([double]$Matches[1]) }
                if ($line -match 'rt_slabs=(\d+)') { $rtSlabsMb.Add([double]$Matches[1]) }
                if ($line -match 'compactions_abandoned=(\d+)') {
                    $ab = [long]$Matches[1]
                    if ($ab -gt $maxAbandoned) { $maxAbandoned = $ab }
                }
            }
            continue
        }

        # Hitch line
        if ($line -match 'hitch: frame interval exceeded threshold' -and $line -match 'dt_ms=([0-9.]+)') {
            $hitchDt.Add([double]$Matches[1])
            if ($line -match '\bprep_ms=([0-9.]+)') { $hitchPrep.Add([double]$Matches[1]) }
            if ($line -match '\bthin_wait_ms=([0-9.]+)') { $hitchThin.Add([double]$Matches[1]) }
            if ($line -match '\bgpu_wait_ms=([0-9.]+)') { $hitchGpu.Add([double]$Matches[1]) }
            if ($line -match '\bpso_wait_ms=([0-9.]+)') { $hitchPso.Add([double]$Matches[1]) }
            if ($line -match '\bresidency_ms=([0-9.]+)') { $hitchRes.Add([double]$Matches[1]) }
            continue
        }

        # LARP_LOG_HITCH_DETAIL=1 line
        if ($line -match 'submission detail for long frame') {
            if ($line -match '\bprep_setup_ms=([0-9.]+)') { $detailSetup.Add([double]$Matches[1]) }
            if ($line -match '\bprep_refresh_ms=([0-9.]+)') { $detailRefresh.Add([double]$Matches[1]) }
            if ($line -match '\bprep_send_ms=([0-9.]+)') { $detailSend.Add([double]$Matches[1]) }
            if ($line -match '\bsend_mips_ms=([0-9.]+)') { $detailMips.Add([double]$Matches[1]) }
            if ($line -match '\bsend_card_ms=([0-9.]+)') { $detailCard.Add([double]$Matches[1]) }
            if ($line -match '\bsync_submit_ms=([0-9.]+)') { $detailSync.Add([double]$Matches[1]) }
            if ($line -match '\brelay_wait_ms=([0-9.]+)') { $detailRelay.Add([double]$Matches[1]) }
            continue
        }

        # LARP_CARD_TIMES line
        if ($line -match 'the card''s time by what ran \(LARP_CARD_TIMES\).*graphics queue ([0-9.]+) ms in \d+ kinds, compute queue ([0-9.]+) ms') {
            $gfxQueueMs.Add([double]$Matches[1])
            $cmpQueueMs.Add([double]$Matches[2])

            if ($line -match 'longest stretch in ms\): (.+?); the draws of all pipelines') {
                $items = $Matches[1] -split '; '
                foreach ($item in $items) {
                    if ($item -match '^(.+?)\s+([0-9.]+)\s+\([0-9.]+,\s+[0-9.]+\)$') {
                        $name = $Matches[1].Trim()
                        $val = [double]$Matches[2]
                        if (-not $passSums.ContainsKey($name)) {
                            $passSums[$name] = 0.0
                            $passCounts[$name] = 0
                        }
                        $passSums[$name] += $val
                        $passCounts[$name] += 1
                    }
                }
            }
            if ($line -match 'as ms a frame: (.+)$') {
                $items = $Matches[1] -split '; '
                foreach ($item in $items) {
                    if ($item -match '^(.+?)\s+([0-9.]+)$') {
                        $name = $Matches[1].Trim()
                        $val = [double]$Matches[2]
                        if (-not $progSums.ContainsKey($name)) {
                            $progSums[$name] = 0.0
                            $progCounts[$name] = 0
                        }
                        $progSums[$name] += $val
                        $progCounts[$name] += 1
                    }
                }
            }
        }
    }

    $topPassList = @()
    foreach ($k in $passSums.Keys) {
        $topPassList += [PSCustomObject]@{
            Name = $k
            AvgMs = $passSums[$k] / $passCounts[$k]
            Samples = $passCounts[$k]
        }
    }
    $topPassList = @($topPassList | Sort-Object -Property AvgMs -Descending)

    $topProgList = @()
    foreach ($k in $progSums.Keys) {
        $topProgList += [PSCustomObject]@{
            Name = $k
            AvgMs = $progSums[$k] / $progCounts[$k]
            Samples = $progCounts[$k]
        }
    }
    $topProgList = @($topProgList | Sort-Object -Property AvgMs -Descending)

    return [PSCustomObject]@{
        Path = $Path
        Scope = $selectedLabel
        BuildLine = $buildLine
        TrimLine = $trimLine
        FpsSamples = $fpsGame.Count
        FpsAllSamples = $fpsAll.Count
        AvgFps = Get-Avg $fpsGame.ToArray()
        MinFps = Get-Min $fpsGame.ToArray()
        MaxFps = Get-Max $fpsGame.ToArray()
        P10Fps = Get-Percentile $fpsGame.ToArray() 0.10
        AvgMs = Get-Avg $msGame.ToArray()
        AvgPrepMs = Get-Avg $prepGame.ToArray()
        AvgDraws = Get-Avg $drawsGame.ToArray()

        MemSamples = $cardMb.Count
        AvgCardMb = Get-Avg $cardMb.ToArray()
        MaxCardMb = Get-Max $cardMb.ToArray()
        AvgTargetMb = Get-Avg $targetMb.ToArray()
        MinHeadroomMb = Get-Min $headroomMb.ToArray()
        OverTargetSamples = $overTargetTotal
        AtBudgetSamples = $atBudgetTotal
        MaxPoolMb = Get-Max $poolMb.ToArray()
        AvgPoolBudgetMb = Get-Avg $poolBudgetMb.ToArray()
        AvgFreeHeapMb = Get-Avg $freeHeapMb.ToArray()
        AvgSmallTilesFreeMb = Get-Avg $smallTilesFreeMb.ToArray()
        MaxRtSlabsMb = Get-Max $rtSlabsMb.ToArray()
        MaxAbandoned = $maxAbandoned

        HitchCount = $hitchDt.Count
        HitchAvgDt = Get-Avg $hitchDt.ToArray()
        HitchP95Dt = Get-Percentile $hitchDt.ToArray() 0.95
        HitchMaxDt = Get-Max $hitchDt.ToArray()
        HitchAvgPrep = Get-Avg $hitchPrep.ToArray()
        HitchAvgThin = Get-Avg $hitchThin.ToArray()
        HitchAvgGpu = Get-Avg $hitchGpu.ToArray()
        HitchAvgPso = Get-Avg $hitchPso.ToArray()
        HitchAvgRes = Get-Avg $hitchRes.ToArray()

        DetailSamples = $detailSend.Count
        DetailSetup = Get-Avg $detailSetup.ToArray()
        DetailRefresh = Get-Avg $detailRefresh.ToArray()
        DetailSend = Get-Avg $detailSend.ToArray()
        DetailMips = Get-Avg $detailMips.ToArray()
        DetailCard = Get-Avg $detailCard.ToArray()
        DetailSync = Get-Avg $detailSync.ToArray()
        DetailRelay = Get-Avg $detailRelay.ToArray()

        CardTimeSamples = $gfxQueueMs.Count
        AvgGfxQueueMs = Get-Avg $gfxQueueMs.ToArray()
        AvgCmpQueueMs = Get-Avg $cmpQueueMs.ToArray()
        TopPasses = $topPassList
        TopPrograms = $topProgList
        AnyxLines = $anyxLines.ToArray()
    }
}

function Write-Report {
    param($Stats, [string]$Title, [int]$Limit)

    Write-Host ""
    Write-Host "=== $Title ===" -ForegroundColor Cyan
    Write-Host ("File          : {0} ({1})" -f $Stats.Path, $Stats.Scope)
    if ($Stats.BuildLine) { Write-Host ("Build         : {0}" -f $Stats.BuildLine) }
    if ($Stats.TrimLine)  { Write-Host ("Pool Trim     : {0}" -f $Stats.TrimLine) }

    if ($Stats.FpsSamples -gt 0) {
        Write-Host ("Gameplay FPS  : avg {0:F1} | p10 {1:F1} | min {2:F1} | max {3:F1} ({4} intervals, draws>=500)" -f `
            $Stats.AvgFps, $Stats.P10Fps, $Stats.MinFps, $Stats.MaxFps, $Stats.FpsSamples)
        Write-Host ("Frame / CPU   : {0:F1} ms/frame | preparing {1:F1} ms | avg {2:F0} draws/frame" -f `
            $Stats.AvgMs, $Stats.AvgPrepMs, $Stats.AvgDraws)
    } else {
        Write-Host ("Gameplay FPS  : no gameplay intervals (draws>=500) found (total frame lines: {0})" -f $Stats.FpsAllSamples)
    }

    if ($Stats.MemSamples -gt 0) {
        Write-Host ("VRAM (active) : avg {0:F0} MiB | peak {1:F0} MiB | target {2:F0} MiB | min headroom {3:F0} MiB" -f `
            $Stats.AvgCardMb, $Stats.MaxCardMb, $Stats.AvgTargetMb, $Stats.MinHeadroomMb)
        Write-Host ("VRAM Pressure : over_target_samples={0} | at_budget_samples={1} | peak pool {2:F0}/{3:F0} MiB" -f `
            $Stats.OverTargetSamples, $Stats.AtBudgetSamples, $Stats.MaxPoolMb, $Stats.AvgPoolBudgetMb)
        Write-Host ("Heap / RT     : avg free_in_layer_heaps {0:F0} MiB | small_tiles_free {1:F0} MiB | peak rt_slabs {2:F0} MiB | abandoned {3}" -f `
            $Stats.AvgFreeHeapMb, $Stats.AvgSmallTilesFreeMb, $Stats.MaxRtSlabsMb, $Stats.MaxAbandoned)
    }

    if ($Stats.HitchCount -gt 0) {
        Write-Host ("Hitches       : count={0} | avg {1:F1} ms | p95 {2:F1} ms | max {3:F1} ms" -f `
            $Stats.HitchCount, $Stats.HitchAvgDt, $Stats.HitchP95Dt, $Stats.HitchMaxDt)
        Write-Host ("Hitch Causes  : avg prep {0:F1} | thin_wait {1:F1} | gpu_wait {2:F1} | pso_wait {3:F1} | residency {4:F1} ms" -f `
            $Stats.HitchAvgPrep, $Stats.HitchAvgThin, $Stats.HitchAvgGpu, $Stats.HitchAvgPso, $Stats.HitchAvgRes)
    } else {
        Write-Host "Hitches       : 0 logged"
    }

    if ($Stats.DetailSamples -gt 0) {
        Write-Host ("Hitch Detail  : ({0} samples) setup {1:F2} | refresh {2:F2} | send {3:F2} (mips {4:F2}, card {5:F2}) | sync {6:F2} | relay {7:F2} ms" -f `
            $Stats.DetailSamples, $Stats.DetailSetup, $Stats.DetailRefresh, $Stats.DetailSend, `
            $Stats.DetailMips, $Stats.DetailCard, $Stats.DetailSync, $Stats.DetailRelay)
    }

    if ($Stats.CardTimeSamples -gt 0) {
        Write-Host ("GPU Queues    : graphics {0:F2} ms | compute {1:F2} ms ({2} LARP_CARD_TIMES reports)" -f `
            $Stats.AvgGfxQueueMs, $Stats.AvgCmpQueueMs, $Stats.CardTimeSamples)
        Write-Host ("Top {0} GPU Kinds (avg ms/frame):" -f $Limit) -ForegroundColor Yellow
        $Stats.TopPasses | Select-Object -First $Limit | ForEach-Object {
            Write-Host ("  {0,7:F3} ms  {1}" -f $_.AvgMs, $_.Name)
        }
        if ($Stats.TopPrograms.Count -gt 0) {
            Write-Host ("Top {0} Draw/Shader Programs (avg ms/frame):" -f [Math]::Min($Limit, 10)) -ForegroundColor Yellow
            $Stats.TopPrograms | Select-Object -First ([Math]::Min($Limit, 10)) | ForEach-Object {
                Write-Host ("  {0,7:F3} ms  {1}" -f $_.AvgMs, $_.Name)
            }
        }
    }

    if ($Stats.AnyxLines.Count -gt 0) {
        Write-Host "AnyX AOT:" -ForegroundColor Green
        $Stats.AnyxLines | Select-Object -Last 4 | ForEach-Object {
            Write-Host ("  {0}" -f $_)
        }
    }
}

$base = Parse-LogFile -Path $Log -SessionIndex $Session -IncludeAll:$AllSessions
Write-Report -Stats $base -Title "Vodka_AMD Performance Summary" -Limit $TopPasses

if ($Compare) {
    $cand = Parse-LogFile -Path $Compare -SessionIndex $Session -IncludeAll:$AllSessions
    Write-Report -Stats $cand -Title "Comparison Log Summary" -Limit $TopPasses

    Write-Host ""
    Write-Host "=== A/B Delta (Compare - Base) ===" -ForegroundColor Magenta
    $dFps = $cand.AvgFps - $base.AvgFps
    $pctFps = if ($base.AvgFps -gt 0) { ($dFps / $base.AvgFps) * 100.0 } else { 0.0 }
    Write-Host ("Avg FPS       : {0:+0.0;-0.0;0.0} fps ({1:+0.0;-0.0;0.0}%)" -f $dFps, $pctFps)
    Write-Host ("Avg ms/frame  : {0:+0.00;-0.00;0.00} ms" -f ($cand.AvgMs - $base.AvgMs))
    Write-Host ("Avg prep ms   : {0:+0.00;-0.00;0.00} ms" -f ($cand.AvgPrepMs - $base.AvgPrepMs))
    Write-Host ("Peak VRAM     : {0:+0;-0;0} MiB (over_target {1} -> {2})" -f ($cand.MaxCardMb - $base.MaxCardMb), $base.OverTargetSamples, $cand.OverTargetSamples)
    Write-Host ("Hitches       : {0} -> {1} (p95 {2:F1} -> {3:F1} ms)" -f $base.HitchCount, $cand.HitchCount, $base.HitchP95Dt, $cand.HitchP95Dt)
}
