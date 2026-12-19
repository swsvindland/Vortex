# Draws the Vortex RS icon and writes assets/vortex-rs.ico (and a 256 px PNG
# preview next to it). The icon is original artwork, not derived from Vortex's
# logo: an orange swirl on a dark tile, with an "RS" badge from 48 px up.
#
#   ./scripts/make-icon.ps1
#
# Windows only (System.Drawing). The .ico is committed; run this again only to
# change the artwork.

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$root = Split-Path -Parent $PSScriptRoot
$assets = Join-Path $root 'assets'
New-Item -ItemType Directory -Force $assets | Out-Null

function New-IconBitmap([int]$size) {
    $bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    $g.Clear([System.Drawing.Color]::Transparent)
    $s = [double]$size

    # Dark rounded tile.
    $r = $s * 0.2
    $tile = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = [float]($r * 2)
    $w = [float]($s - 1)
    $tile.AddArc(0, 0, $d, $d, 180, 90)
    $tile.AddArc($w - $d, 0, $d, $d, 270, 90)
    $tile.AddArc($w - $d, $w - $d, $d, $d, 0, 90)
    $tile.AddArc(0, $w - $d, $d, $d, 90, 90)
    $tile.CloseFigure()
    $bg = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        (New-Object System.Drawing.PointF(0, 0)), (New-Object System.Drawing.PointF($s, $s)),
        [System.Drawing.Color]::FromArgb(255, 0x2a, 0x2a, 0x30), [System.Drawing.Color]::FromArgb(255, 0x10, 0x10, 0x13))
    $g.FillPath($bg, $tile)

    # The swirl: three arms, each an arc that tightens towards the middle.
    $c = $s / 2
    $badge = $size -ge 48
    $cy = if ($badge) { $c - $s * 0.03 } else { $c }
    $colors = @(
        [System.Drawing.Color]::FromArgb(255, 0xfb, 0x92, 0x3c),
        [System.Drawing.Color]::FromArgb(255, 0xf9, 0x73, 0x16),
        [System.Drawing.Color]::FromArgb(255, 0xfd, 0xba, 0x74)
    )
    for ($arm = 0; $arm -lt 3; $arm++) {
        $points = New-Object 'System.Collections.Generic.List[System.Drawing.PointF]'
        $start = $arm * 120.0
        for ($t = 0.0; $t -le 1.0001; $t += 0.02) {
            $angle = ($start + $t * 200.0) * [Math]::PI / 180.0
            $radius = $s * (0.36 - 0.25 * $t)
            $points.Add((New-Object System.Drawing.PointF([float]($c + $radius * [Math]::Cos($angle)), [float]($cy + $radius * [Math]::Sin($angle)))))
        }
        $width = [float]([Math]::Max(1.6, $s * 0.085))
        $pen = New-Object System.Drawing.Pen($colors[$arm], $width)
        $pen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
        $pen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
        $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
        $g.DrawCurve($pen, $points.ToArray(), 0.5)
        $pen.Dispose()
    }
    $dot = [float]($s * 0.07)
    $g.FillEllipse((New-Object System.Drawing.SolidBrush($colors[1])), [float]($c - $dot), [float]($cy - $dot), $dot * 2, $dot * 2)

    if ($badge) {
        # "RS" in the lower right corner.
        $fontSize = [float]($s * 0.2)
        $font = New-Object System.Drawing.Font('Segoe UI', $fontSize, [System.Drawing.FontStyle]::Bold, [System.Drawing.GraphicsUnit]::Pixel)
        $text = 'RS'
        $measure = $g.MeasureString($text, $font, [int]$s, [System.Drawing.StringFormat]::GenericTypographic)
        $padX = $s * 0.035
        $bw = $measure.Width + $padX * 2
        $bh = $measure.Height + $s * 0.01
        $bx = $s - $bw - $s * 0.07
        $by = $s - $bh - $s * 0.07
        $pill = New-Object System.Drawing.Drawing2D.GraphicsPath
        $pr = [float]($bh / 2)
        $pill.AddArc([float]$bx, [float]$by, $pr * 2, $pr * 2, 90, 180)
        $pill.AddArc([float]($bx + $bw - $pr * 2), [float]$by, $pr * 2, $pr * 2, 270, 180)
        $pill.CloseFigure()
        $g.FillPath((New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 0xf4, 0xf4, 0xf5))), $pill)
        $g.DrawString($text, $font, (New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 0x18, 0x18, 0x1b))),
            [float]($bx + $padX), [float]($by + $s * 0.005), [System.Drawing.StringFormat]::GenericTypographic)
    }
    $g.Dispose()
    return $bmp
}

# A 32-bit DIB as an icon frame: header with double height, BGRA rows bottom
# up, then an all-zero AND mask (the alpha channel does the work).
function ConvertTo-IconDib([System.Drawing.Bitmap]$bmp) {
    $size = $bmp.Width
    $ms = New-Object System.IO.MemoryStream
    $w = New-Object System.IO.BinaryWriter($ms)
    $w.Write([uint32]40); $w.Write([int32]$size); $w.Write([int32]($size * 2))
    $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]0)
    $w.Write([uint32]($size * $size * 4)); $w.Write([int32]0); $w.Write([int32]0); $w.Write([uint32]0); $w.Write([uint32]0)
    for ($y = $size - 1; $y -ge 0; $y--) {
        for ($x = 0; $x -lt $size; $x++) {
            $p = $bmp.GetPixel($x, $y)
            $w.Write([byte]$p.B); $w.Write([byte]$p.G); $w.Write([byte]$p.R); $w.Write([byte]$p.A)
        }
    }
    $maskRow = [int]([Math]::Ceiling($size / 32.0) * 4)
    $w.Write((New-Object byte[] ($maskRow * $size)))
    $w.Flush()
    return , $ms.ToArray()
}

# BMP frames up to 128 px (every reader handles them), PNG at 256 px.
$sizes = 16, 20, 24, 32, 40, 48, 64, 128, 256
$images = foreach ($size in $sizes) {
    $bmp = New-IconBitmap $size
    if ($size -ge 256) {
        $ms = New-Object System.IO.MemoryStream
        $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        $bmp.Save((Join-Path $assets 'vortex-rs-256.png'), [System.Drawing.Imaging.ImageFormat]::Png)
        $bytes = $ms.ToArray()
    } else {
        $bytes = ConvertTo-IconDib $bmp
    }
    $bmp.Dispose()
    , $bytes
}
$out = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter($out)
$bw.Write([uint16]0); $bw.Write([uint16]1); $bw.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $dim = if ($sizes[$i] -ge 256) { 0 } else { $sizes[$i] }
    $bw.Write([byte]$dim); $bw.Write([byte]$dim); $bw.Write([byte]0); $bw.Write([byte]0)
    $bw.Write([uint16]1); $bw.Write([uint16]32)
    $bw.Write([uint32]$images[$i].Length); $bw.Write([uint32]$offset)
    $offset += $images[$i].Length
}
foreach ($img in $images) { $bw.Write($img) }
$bw.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $assets 'vortex-rs.ico'), $out.ToArray())
Write-Host "Wrote $(Join-Path $assets 'vortex-rs.ico') ($($out.Length) bytes)"
