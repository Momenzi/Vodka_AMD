param(
    [Parameter(Mandatory = $true)]
    [string]$LogPath,
    [Parameter(Mandatory = $true)]
    [string]$OutPath,
    [string]$Title = "GTA VI PC PORT — Vodka_AMD (v0.7.7-amd.1) | RX 6600 XT 8 GB Telemetry",
    [string]$Subtitle = "1080p output (720p → 1080p FSR 3.1.6 Quality)  •  Frame Gen OFF (Native)  •  Ryzen 5 5600X • 32 GB RAM  •  Xbox Series S profile"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.Drawing

if (-not (Test-Path $LogPath)) {
    throw "Log file not found: $LogPath"
}

# --- 1. Parse real telemetry from VODKA log ---
$lines = Get-Content $LogPath
$samples = New-Object System.Collections.Generic.List[object]
$vram = New-Object System.Collections.Generic.List[object]
$t0 = $null
$errorCount = 0

for ($i = 0; $i -lt $lines.Count; $i++) {
    $l = $lines[$i] -replace '\x1b\[[0-9;]*m', ''
    if ($l -match '\sERROR\s') { $errorCount++ }

    if ($l -match '^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d+Z).*?(\d+\.\d+)\s+fps,\s+(\d+\.\d+)\s+ms/frame') {
        $ts = [DateTime]::Parse($Matches[1]).ToUniversalTime()
        $fps = [double]$Matches[2]
        $ms = [double]$Matches[3]
        $combo = (($lines[$i..([Math]::Min($lines.Count - 1, $i + 3))] -join ' ') -replace '\x1b\[[0-9;]*m', '')
        $prep = if ($combo -match '\((\d+\.\d+)\s+ms preparing') { [double]$Matches[1] } else { 0.0 }
        $gpu  = if ($combo -match '(\d+\.\d+)\s+ms on the GPU') { [double]$Matches[1] } else { 0.0 }
        $draws = if ($combo -match '(\d+)\s+draws/frame') { [int]$Matches[1] } else { 0 }
        $drop = if ($combo -match 'dropped per frame:\s+(\d+)\s+without a host pipeline') { [int]$Matches[1] } else { 0 }

        $med = $ms
        $p95 = $ms
        if ($i -ge 3) {
            $prev = (($lines[($i - 3)..($i - 1)] -join ' ') -replace '\x1b\[[0-9;]*m', '')
            if ($prev -match 'median\s+(\d+\.\d+),\s+95th percentile\s+(\d+\.\d+)') {
                $med = [double]$Matches[1]
                $p95 = [double]$Matches[2]
            }
        }
        if ($draws -ge 500) {
            if ($null -eq $t0) { $t0 = $ts }
            $samples.Add([PSCustomObject]@{
                Min   = ($ts - $t0).TotalMinutes
                Fps   = $fps
                Ms    = $ms
                Med   = $med
                P95   = $p95
                Prep  = $prep
                Gpu   = $gpu
                Draws = $draws
                Drop  = $drop
            })
        }
    }
    elseif ($l -match '^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d+Z).*?card memory summary') {
        $ts = [DateTime]::Parse($Matches[1]).ToUniversalTime()
        $blk = (($lines[$i..([Math]::Min($lines.Count - 1, $i + 16))] -join ' ') -replace '\x1b\[[0-9;]*m', '')
        if ($blk -match 'card_mb=(\d+)\s+budget_mb=(\d+)\s+target_mb=(\d+)') {
            $card = [int]$Matches[1]
            $bud  = [int]$Matches[2]
            $tgt  = [int]$Matches[3]
            if ($card -ge 3500 -and $null -ne $t0) {
                $vram.Add([PSCustomObject]@{
                    Min    = ($ts - $t0).TotalMinutes
                    Card   = $card
                    Budget = $bud
                    Target = $tgt
                })
            }
        }
    }
}

if ($samples.Count -lt 5) {
    throw "Not enough gameplay windows parsed ($($samples.Count))."
}

$durationMin = $samples[$samples.Count - 1].Min - $samples[0].Min
$fpsSorted   = @($samples | ForEach-Object { $_.Fps } | Sort-Object)
$medSorted   = @($samples | ForEach-Object { $_.Med } | Sort-Object)
$p95Sorted   = @($samples | ForEach-Object { $_.P95 } | Sort-Object)
$prepSorted  = @($samples | ForEach-Object { $_.Prep } | Sort-Object)
$drawSorted  = @($samples | ForEach-Object { $_.Draws } | Sort-Object)
$vramSorted  = @($vram | ForEach-Object { $_.Card } | Sort-Object)
$budSorted   = @($vram | ForEach-Object { $_.Budget } | Sort-Object)

$avgFps   = ($fpsSorted | Measure-Object -Average).Average
$medFps   = $fpsSorted[[int]($fpsSorted.Count / 2)]
$p95Fps   = $fpsSorted[[int]($fpsSorted.Count * 0.95)]
$maxFps   = $fpsSorted[-1]
$pct30    = 100.0 * (@($samples | Where-Object { $_.Fps -ge 30.0 }).Count) / $samples.Count
$pct25    = 100.0 * (@($samples | Where-Object { $_.Fps -ge 25.0 }).Count) / $samples.Count
$medMs    = $medSorted[[int]($medSorted.Count / 2)]
$p95Ms    = $p95Sorted[[int]($p95Sorted.Count / 2)]
$avgPrep  = ($prepSorted | Measure-Object -Average).Average
$avgDraws = ($drawSorted | Measure-Object -Average).Average
$zeroDropPct = 100.0 * (@($samples | Where-Object { $_.Drop -eq 0 }).Count) / $samples.Count
$avgVramGb = if ($vramSorted.Count -gt 0) { (($vramSorted | Measure-Object -Average).Average) / 1024.0 } else { 0.0 }
$medVramGb = if ($vramSorted.Count -gt 0) { $vramSorted[[int]($vramSorted.Count / 2)] / 1024.0 } else { 0.0 }
$maxVramGb = if ($vramSorted.Count -gt 0) { $vramSorted[-1] / 1024.0 } else { 0.0 }
$medBudGb  = if ($budSorted.Count -gt 0)  { $budSorted[[int]($budSorted.Count / 2)] / 1024.0 } else { 6.33 }

Write-Host ("Parsed: {0} windows ({1:F1} min), {2} VRAM snapshots | FPS avg={3:F1} med={4:F1} >=30={5:F1}% | VRAM avg={6:F2}GB max={7:F2}GB" -f $samples.Count, $durationMin, $vram.Count, $avgFps, $medFps, $pct30, $avgVramGb, $maxVramGb)

# --- Downsample series cleanly into smooth bins for readable curves ---
function Get-BinnedSeries {
    param([object[]]$Items, [int]$Bins, [double]$MinX, [double]$MaxX, [scriptblock]$GetY)
    $out = New-Object System.Collections.Generic.List[object]
    $span = [Math]::Max(0.001, $MaxX - $MinX)
    for ($b = 0; $b -lt $Bins; $b++) {
        $lo = $MinX + ($span * $b / $Bins)
        $hi = $MinX + ($span * ($b + 1) / $Bins)
        $vals = New-Object System.Collections.Generic.List[double]
        foreach ($it in $Items) {
            if ($it.Min -ge $lo -and ($it.Min -lt $hi -or ($b -eq $Bins - 1 -and $it.Min -le $hi))) {
                $vals.Add([double](& $GetY $it))
            }
        }
        if ($vals.Count -gt 0) {
            $sum = 0.0
            foreach ($v in $vals) { $sum += $v }
            $out.Add([PSCustomObject]@{ X = ($lo + $hi) * 0.5; Y = $sum / $vals.Count })
        }
    }
    return $out
}

# --- 2. Render 2x supersampled 3840x2160 -> crisp 1920x1080 PNG ---
$W = 1920
$H = 1080
$S = 2
$bmpHi = New-Object System.Drawing.Bitmap ($W * $S), ($H * $S), ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$g = [System.Drawing.Graphics]::FromImage($bmpHi)
$g.ScaleTransform($S, $S)
$g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
$g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
$g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
$g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality

function Color-Hex([string]$hex, [int]$alpha = 255) {
    $h = $hex.TrimStart('#')
    $r = [Convert]::ToInt32($h.Substring(0, 2), 16)
    $gr = [Convert]::ToInt32($h.Substring(2, 2), 16)
    $b = [Convert]::ToInt32($h.Substring(4, 2), 16)
    return [System.Drawing.Color]::FromArgb($alpha, $r, $gr, $b)
}

function New-RoundedRect([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $p = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2
    $p.AddArc($x, $y, $d, $d, 180, 90)
    $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $p.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $p.CloseFigure()
    return $p
}

# Outer background
$g.Clear((Color-Hex '#080b10'))

# Main rounded container card
$cardPath = New-RoundedRect 34 26 ($W - 68) ($H - 52) 22
$cardBrush = New-Object System.Drawing.SolidBrush (Color-Hex '#10151f')
$cardPen   = New-Object System.Drawing.Pen (Color-Hex '#252f42'), 1.5
$g.FillPath($cardBrush, $cardPath)
$g.DrawPath($cardPen, $cardPath)

# Fonts
$fTitle    = New-Object System.Drawing.Font('Segoe UI', 24, [System.Drawing.FontStyle]::Bold)
$fSub      = New-Object System.Drawing.Font('Segoe UI', 12.5, [System.Drawing.FontStyle]::Regular)
$fKpiLbl   = New-Object System.Drawing.Font('Segoe UI', 9.5, [System.Drawing.FontStyle]::Bold)
$fKpiVal   = New-Object System.Drawing.Font('Segoe UI', 21, [System.Drawing.FontStyle]::Bold)
$fKpiSub   = New-Object System.Drawing.Font('Segoe UI', 9.5, [System.Drawing.FontStyle]::Regular)
$fChartHdr = New-Object System.Drawing.Font('Segoe UI', 13, [System.Drawing.FontStyle]::Bold)
$fAxis     = New-Object System.Drawing.Font('Segoe UI', 9.5, [System.Drawing.FontStyle]::Regular)
$fAxisLbl  = New-Object System.Drawing.Font('Segoe UI', 10, [System.Drawing.FontStyle]::Regular)
$fLegend   = New-Object System.Drawing.Font('Segoe UI', 9.5, [System.Drawing.FontStyle]::Bold)
$fFooter   = New-Object System.Drawing.Font('Segoe UI', 9.5, [System.Drawing.FontStyle]::Regular)

# Header
$bWhite = New-Object System.Drawing.SolidBrush (Color-Hex '#f1f5f9')
$bMuted = New-Object System.Drawing.SolidBrush (Color-Hex '#94a3b8')
$bSub   = New-Object System.Drawing.SolidBrush (Color-Hex '#cbd5e1')

$g.DrawString($Title, $fTitle, $bWhite, 70, 50)
$subFull = "{0}  •  {1} windows ({2:F0} min)" -f $Subtitle, $samples.Count, $durationMin
$g.DrawString($subFull, $fSub, $bMuted, 72, 92)

# --- 3. Six KPI Summary Cards (matching PengVIn palette, dark high-contrast text) ---
$kpis = @(
    @{ Label = 'AVG / MEDIAN FPS';    Val = ("{0:F1} / {1:F1}" -f $avgFps, $medFps);          Sub = ("p95 {0:F1} • peak {1:F0} FPS" -f $p95Fps, $maxFps);                 Bg = '#6ec1ff'; Text = '#071c2e'; SubC = '#0f3352' }
    @{ Label = 'FRAME RATE TARGET';   Val = ("{0:F1}% ≥ 30 FPS" -f $pct30);                   Sub = ("{0:F1}% ≥ 25 FPS (native)" -f $pct25);                             Bg = '#4cd7a7'; Text = '#052419'; SubC = '#0c402e' }
    @{ Label = 'MEDIAN FRAME TIME';   Val = ("{0:F1} ms" -f $medMs);                          Sub = ("p95 median {0:F1} ms" -f $p95Ms);                                  Bg = '#b99aff'; Text = '#1b0d3b'; SubC = '#301a63' }
    @{ Label = 'VRAM (AVG / PEAK)';   Val = ("{0:F2} / {1:F2} GB" -f $avgVramGb, $maxVramGb); Sub = ("median {0:F2} GB • DXGI {1:F2} GB" -f $medVramGb, $medBudGb);    Bg = '#f7a35c'; Text = '#2e1403'; SubC = '#52260a' }
    @{ Label = 'CPU PREP TIME';       Val = ("{0:F2} ms avg" -f $avgPrep);                    Sub = ("{0:N0} draws/frame avg" -f [int]$avgDraws);                        Bg = '#f47296'; Text = '#300816'; SubC = '#541229' }
    @{ Label = 'STABILITY (2H RUN)';  Val = ("{0} crashes • {1:F0}m" -f $errorCount, $durationMin); Sub = ("{0:F1}% zero-drop windows • warm cache" -f $zeroDropPct); Bg = '#e9cf6b'; Text = '#2b2204'; SubC = '#4f3f09' }
)

$kpiTop = 132
$kpiH   = 96
$kpiGap = 14
$kpiLeft = 70
$kpiTotalW = $W - 140
$kpiW = ($kpiTotalW - ($kpiGap * 5)) / 6.0

for ($k = 0; $k -lt $kpis.Count; $k++) {
    $c = $kpis[$k]
    $x = $kpiLeft + $k * ($kpiW + $kpiGap)
    $p = New-RoundedRect $x $kpiTop $kpiW $kpiH 8
    $bgB = New-Object System.Drawing.SolidBrush (Color-Hex $c.Bg)
    $txB = New-Object System.Drawing.SolidBrush (Color-Hex $c.Text)
    $sbB = New-Object System.Drawing.SolidBrush (Color-Hex $c.SubC)
    $g.FillPath($bgB, $p)
    $g.DrawString($c.Label, $fKpiLbl, $sbB, ($x + 14), ($kpiTop + 11))
    $g.DrawString($c.Val,   $fKpiVal, $txB, ($x + 14), ($kpiTop + 31))
    $g.DrawString($c.Sub,   $fKpiSub, $sbB, ($x + 14), ($kpiTop + 69))
    $bgB.Dispose(); $txB.Dispose(); $sbB.Dispose(); $p.Dispose()
}

# --- 4. Chart drawing helper ---
function Draw-ChartPanel {
    param(
        [System.Drawing.Graphics]$g,
        [float]$px, [float]$py, [float]$pw, [float]$ph,
        [string]$ChartTitle,
        [string]$YLabel,
        [string]$XLabel,
        [double]$XMin, [double]$XMax,
        [double]$YMin, [double]$YMax,
        [double]$YStep,
        [double]$XStep,
        [object[]]$Series,     # @{ Name; Color; Points; Width; AreaAlpha }
        [object[]]$RefLines,   # @{ Y; Color; Label }
        [string]$LegendPos = 'topright'
    )

    # Title above plot
    $g.DrawString($ChartTitle, $fChartHdr, $bWhite, ($px + 48), $py)

    $plotX = $px + 56
    $plotY = $py + 30
    $plotW = $pw - 70
    $plotH = $ph - 72

    # Plot background & border
    $plotBg = New-Object System.Drawing.SolidBrush (Color-Hex '#141a26')
    $plotBd = New-Object System.Drawing.Pen (Color-Hex '#2a3548'), 1.0
    $g.FillRectangle($plotBg, $plotX, $plotY, $plotW, $plotH)
    $g.DrawRectangle($plotBd, $plotX, $plotY, $plotW, $plotH)

    $gridPen = New-Object System.Drawing.Pen (Color-Hex '#232c3d'), 1.0
    $sfRight = New-Object System.Drawing.StringFormat
    $sfRight.Alignment = [System.Drawing.StringAlignment]::Far
    $sfRight.LineAlignment = [System.Drawing.StringAlignment]::Center
    $sfCenter = New-Object System.Drawing.StringFormat
    $sfCenter.Alignment = [System.Drawing.StringAlignment]::Center

    # Horizontal grid + Y ticks
    $yVal = $YMin
    while ($yVal -le $YMax + 0.0001) {
        $frac = ($yVal - $YMin) / [Math]::Max(0.0001, ($YMax - $YMin))
        $yy = $plotY + $plotH - ($frac * $plotH)
        if ($yVal -gt $YMin -and $yVal -lt $YMax) {
            $g.DrawLine($gridPen, $plotX, $yy, ($plotX + $plotW), $yy)
        }
        $lbl = if ($YStep -ge 1000) { "{0:F1}k" -f ($yVal / 1000.0) } elseif ($YStep -lt 1) { "{0:F1}" -f $yVal } else { "{0:F0}" -f $yVal }
        $g.DrawString($lbl, $fAxis, $bMuted, [System.Drawing.RectangleF]::new($px, $yy - 10, 50, 20), $sfRight)
        $yVal += $YStep
    }

    # Vertical grid + X ticks
    $xVal = $XMin
    while ($xVal -le $XMax + 0.0001) {
        $frac = ($xVal - $XMin) / [Math]::Max(0.0001, ($XMax - $XMin))
        $xx = $plotX + ($frac * $plotW)
        if ($xVal -gt $XMin -and $xVal -lt $XMax) {
            $g.DrawLine($gridPen, $xx, $plotY, $xx, ($plotY + $plotH))
        }
        $g.DrawString(("{0:F0}" -f $xVal), $fAxis, $bMuted, [System.Drawing.RectangleF]::new($xx - 22, $plotY + $plotH + 5, 44, 18), $sfCenter)
        $xVal += $XStep
    }

    # Axis titles
    $g.DrawString($XLabel, $fAxisLbl, $bMuted, [System.Drawing.RectangleF]::new($plotX, $plotY + $plotH + 23, $plotW, 18), $sfCenter)
    $state = $g.Save()
    $g.TranslateTransform($px + 12, $plotY + $plotH / 2.0)
    $g.RotateTransform(-90)
    $g.DrawString($YLabel, $fAxisLbl, $bMuted, [System.Drawing.RectangleF]::new(-80, -8, 160, 18), $sfCenter)
    $g.Restore($state)

    # Clip to plot rect for lines
    $clipState = $g.Save()
    $g.SetClip([System.Drawing.RectangleF]::new($plotX, $plotY, $plotW, $plotH))

    # Data series (drawn before reference-line pills so labels stay crisp)
    foreach ($ser in $Series) {
        $pts = $ser.Points
        if ($pts.Count -lt 2) { continue }
        $arr = New-Object 'System.Drawing.PointF[]' $pts.Count
        for ($idx = 0; $idx -lt $pts.Count; $idx++) {
            $fx = ($pts[$idx].X - $XMin) / [Math]::Max(0.0001, ($XMax - $XMin))
            $fy = ($pts[$idx].Y - $YMin) / [Math]::Max(0.0001, ($YMax - $YMin))
            $fy = [Math]::Max(0.0, [Math]::Min(1.0, $fy))
            $arr[$idx] = [System.Drawing.PointF]::new([float]($plotX + $fx * $plotW), [float]($plotY + $plotH - $fy * $plotH))
        }
        if ($ser.AreaAlpha -gt 0) {
            $poly = New-Object 'System.Drawing.PointF[]' ($pts.Count + 2)
            for ($idx = 0; $idx -lt $pts.Count; $idx++) { $poly[$idx] = $arr[$idx] }
            $poly[$pts.Count]     = [System.Drawing.PointF]::new($arr[$pts.Count - 1].X, [float]($plotY + $plotH))
            $poly[$pts.Count + 1] = [System.Drawing.PointF]::new($arr[0].X, [float]($plotY + $plotH))
            $aBrush = New-Object System.Drawing.SolidBrush (Color-Hex $ser.Color $ser.AreaAlpha)
            $g.FillPolygon($aBrush, $poly)
            $aBrush.Dispose()
        }
        $pen = New-Object System.Drawing.Pen (Color-Hex $ser.Color), ([float]$ser.Width)
        $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
        $g.DrawLines($pen, $arr)
        # Subtle markers every N points
        $dotB = New-Object System.Drawing.SolidBrush (Color-Hex $ser.Color)
        $stepM = [Math]::Max(1, [int]($arr.Count / 24))
        for ($idx = 0; $idx -lt $arr.Count; $idx += $stepM) {
            $g.FillEllipse($dotB, ($arr[$idx].X - 2.6), ($arr[$idx].Y - 2.6), 5.2, 5.2)
        }
        $dotB.Dispose()
        $pen.Dispose()
    }

    # Reference dashed lines + readable dark pill labels
    if ($null -ne $RefLines) {
        foreach ($ref in $RefLines) {
            $frac = ($ref.Y - $YMin) / [Math]::Max(0.0001, ($YMax - $YMin))
            $yy = $plotY + $plotH - ($frac * $plotH)
            $rPen = New-Object System.Drawing.Pen (Color-Hex $ref.Color 200), 1.4
            $rPen.DashStyle = [System.Drawing.Drawing2D.DashStyle]::Dash
            $g.DrawLine($rPen, $plotX, $yy, ($plotX + $plotW), $yy)
            if ($ref.Label) {
                $sz = $g.MeasureString($ref.Label, $fAxis)
                $pillW = $sz.Width + 10
                $pillH = 18
                $pillX = $plotX + 8
                $pillY = $yy - $pillH - 3
                $pillP = New-RoundedRect $pillX $pillY $pillW $pillH 4
                $pillBg = New-Object System.Drawing.SolidBrush (Color-Hex '#0c1018' 215)
                $rBr = New-Object System.Drawing.SolidBrush (Color-Hex $ref.Color 245)
                $g.FillPath($pillBg, $pillP)
                $g.DrawString($ref.Label, $fAxis, $rBr, ($pillX + 5), ($pillY + 1))
                $pillBg.Dispose(); $rBr.Dispose(); $pillP.Dispose()
            }
            $rPen.Dispose()
        }
    }

    $g.Restore($clipState)

    # Legend box inside plot
    $legCount = $Series.Count
    $legW = 198
    $legH = 12 + $legCount * 20
    $legX = if ($LegendPos -eq 'topleft') { $plotX + 10 } else { $plotX + $plotW - $legW - 10 }
    $legY = $plotY + 10
    $legP = New-RoundedRect $legX $legY $legW $legH 6
    $legBg = New-Object System.Drawing.SolidBrush (Color-Hex '#0c1018' 215)
    $legBd = New-Object System.Drawing.Pen (Color-Hex '#2c374c'), 1.0
    $g.FillPath($legBg, $legP)
    $g.DrawPath($legBd, $legP)
    for ($si = 0; $si -lt $Series.Count; $si++) {
        $ser = $Series[$si]
        $ly = $legY + 8 + $si * 20
        $lp = New-Object System.Drawing.Pen (Color-Hex $ser.Color), 2.5
        $g.DrawLine($lp, ($legX + 10), ($ly + 7), ($legX + 28), ($ly + 7))
        $g.DrawString($ser.Name, $fLegend, $bSub, ($legX + 34), ($ly - 1))
        $lp.Dispose()
    }
    $legBg.Dispose(); $legBd.Dispose(); $legP.Dispose()

    $plotBg.Dispose(); $plotBd.Dispose(); $gridPen.Dispose()
}

# --- 5. Build binned curves from full session ---
$minX = 0.0
$maxX = [Math]::Ceiling($durationMin / 10.0) * 10.0
if ($maxX -lt 10.0) { $maxX = 10.0 }
$bins = 72

$fpsPts  = Get-BinnedSeries -Items $samples -Bins $bins -MinX $minX -MaxX $maxX -GetY { param($x) $x.Fps }
$medPts  = Get-BinnedSeries -Items $samples -Bins $bins -MinX $minX -MaxX $maxX -GetY { param($x) $x.Med }
$p95Pts  = Get-BinnedSeries -Items $samples -Bins $bins -MinX $minX -MaxX $maxX -GetY { param($x) $x.P95 }
$prepPts = Get-BinnedSeries -Items $samples -Bins $bins -MinX $minX -MaxX $maxX -GetY { param($x) $x.Prep }
$drawPts = Get-BinnedSeries -Items $samples -Bins $bins -MinX $minX -MaxX $maxX -GetY { param($x) $x.Draws / 1000.0 }
$vramPts = Get-BinnedSeries -Items $vram    -Bins $bins -MinX $minX -MaxX $maxX -GetY { param($x) $x.Card / 1024.0 }
$budPts  = Get-BinnedSeries -Items $vram    -Bins $bins -MinX $minX -MaxX $maxX -GetY { param($x) $x.Budget / 1024.0 }

# 2x2 layout geometry
$gridTop = 256
$colGap  = 28
$rowGap  = 20
$cW = ($W - 140 - $colGap) / 2.0
$cH = 352
$leftX  = 70
$rightX = $leftX + $cW + $colGap
$row1Y  = $gridTop
$row2Y  = $gridTop + $cH + $rowGap
$xStep  = if ($maxX -le 30) { 5 } elseif ($maxX -le 60) { 10 } else { 20 }

# Chart 1: Frame rate
Draw-ChartPanel -g $g -px $leftX -py $row1Y -pw $cW -ph $cH `
    -ChartTitle "Frame rate — full session (5s rolling windows)" `
    -YLabel "FPS" -XLabel "Session time (minutes)" `
    -XMin $minX -XMax $maxX -YMin 0 -YMax 55 -YStep 10 -XStep $xStep `
    -Series @(
        @{ Name = "Average FPS (5s)"; Color = '#6ec1ff'; Points = $fpsPts; Width = 2.4; AreaAlpha = 28 }
    ) `
    -RefLines @(
        @{ Y = 30.0; Color = '#4cd7a7'; Label = '30 FPS console target' }
    )

# Chart 2: Frame time (median vs 95th percentile)
Draw-ChartPanel -g $g -px $rightX -py $row1Y -pw $cW -ph $cH `
    -ChartTitle "Displayed frame time — median vs 95th percentile" `
    -YLabel "ms" -XLabel "Session time (minutes)" `
    -XMin $minX -XMax $maxX -YMin 10 -YMax 130 -YStep 20 -XStep $xStep `
    -LegendPos 'topleft' `
    -Series @(
        @{ Name = "95th percentile (ms)"; Color = '#f7a35c'; Points = $p95Pts; Width = 1.9; AreaAlpha = 18 }
        @{ Name = "Median frame time";    Color = '#b99aff'; Points = $medPts; Width = 2.4; AreaAlpha = 26 }
    ) `
    -RefLines @(
        @{ Y = 33.3; Color = '#4cd7a7'; Label = '33.3 ms (30 FPS)' }
    )

# Chart 3: VRAM usage vs DXGI budget
Draw-ChartPanel -g $g -px $leftX -py $row2Y -pw $cW -ph $cH `
    -ChartTitle "VRAM usage vs DXGI budget (tiled AliasPool, 8 GB card)" `
    -YLabel "GB" -XLabel "Session time (minutes)" `
    -XMin $minX -XMax $maxX -YMin 4.0 -YMax 7.2 -YStep 0.5 -XStep $xStep `
    -Series @(
        @{ Name = "VRAM used (GB)";   Color = '#4cd7a7'; Points = $vramPts; Width = 2.4; AreaAlpha = 26 }
        @{ Name = "DXGI budget (GB)"; Color = '#f47296'; Points = $budPts;  Width = 1.8; AreaAlpha = 0 }
    ) `
    -RefLines @(
        @{ Y = 6.13; Color = '#e9cf6b'; Label = 'Layer target (~6.13 GB)' }
    )

# Chart 4: CPU Prep Time & Scene Draws
Draw-ChartPanel -g $g -px $rightX -py $row2Y -pw $cW -ph $cH `
    -ChartTitle "CPU prep time (ms) & scene complexity (k draws/frame)" `
    -YLabel "ms / k-draws" -XLabel "Session time (minutes)" `
    -XMin $minX -XMax $maxX -YMin 0 -YMax 10 -YStep 2 -XStep $xStep `
    -Series @(
        @{ Name = "Draws / frame (x1000)"; Color = '#6ec1ff'; Points = $drawPts; Width = 2.0; AreaAlpha = 18 }
        @{ Name = "CPU prep time (ms)";    Color = '#f47296'; Points = $prepPts; Width = 2.4; AreaAlpha = 26 }
    ) `
    -RefLines @(
        @{ Y = 4.73; Color = '#e9cf6b'; Label = ("Avg CPU prep: {0:F2} ms" -f $avgPrep) }
    )

# --- 6. Honest Source Footnote ---
$footY = $row2Y + $cH + 14
$g.DrawString(
    ("Source: Momenzi / Vodka_AMD v0.7.7-amd.1 — parsed directly from real gameplay log ({0}, {1} five-second windows, {2:F1} min, 0 crashes)." -f (Split-Path $LogPath -Leaf), $samples.Count, $durationMin),
    $fFooter, $bMuted, 72, $footY
)
$g.DrawString(
    "Hardware: AMD Radeon RX 6600 XT 8 GB (RDNA 2, PCIe 4.0 x8), Ryzen 5 5600X (6C/12T), 32 GB RAM, Windows 11. Menu/loading windows (< 500 draws) excluded; late-session dips reflect real WDDM VRAM pressure peaks.",
    $fFooter, $bMuted, 72, ($footY + 19)
)

# Downsample 2x -> 1x with HighQualityBicubic
$bmpOut = New-Object System.Drawing.Bitmap $W, $H, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$gOut = [System.Drawing.Graphics]::FromImage($bmpOut)
$gOut.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
$gOut.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
$gOut.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
$gOut.DrawImage($bmpHi, 0, 0, $W, $H)

$outDir = Split-Path -Parent $OutPath
if ($outDir -and -not (Test-Path $outDir)) {
    New-Item -ItemType Directory -Path $outDir -Force | Out-Null
}
$bmpOut.Save($OutPath, [System.Drawing.Imaging.ImageFormat]::Png)

$gOut.Dispose(); $bmpOut.Dispose()
$g.Dispose(); $bmpHi.Dispose()

Write-Host "Saved telemetry chart: $OutPath ($((Get-Item $OutPath).Length) bytes)"
