param([Parameter(Mandatory=$true)][string]$InputFile)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Drawing
$stream=[IO.File]::OpenRead($InputFile)
try {
    $image=[Drawing.Image]::FromStream($stream,$false,$true)
    try {
        if ($image.Width -lt 1 -or $image.Height -lt 1 -or ([long]$image.Width*$image.Height) -gt 12000000) {exit 2}
        $factor=[Math]::Min(112.0/$image.Width,72.0/$image.Height)
        $w=[Math]::Max(1,[int][Math]::Floor($image.Width*$factor))
        $h=[Math]::Max(1,[int][Math]::Floor($image.Height*$factor))
        $bitmap=[Drawing.Bitmap]::new($w,$h)
        try {
            $g=[Drawing.Graphics]::FromImage($bitmap)
            try {
                $g.Clear([Drawing.Color]::FromArgb(245,245,245))
                $g.InterpolationMode=[Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
                $g.DrawImage($image,0,0,$w,$h)
            } finally {$g.Dispose()}
            $hex=[Text.StringBuilder]::new(4+2*$w*$h)
            [void]$hex.Append($w.ToString('x2'))
            [void]$hex.Append($h.ToString('x2'))
            for ($y=0;$y -lt $h;$y++) {
                for ($x=0;$x -lt $w;$x++) {
                    $pixel=$bitmap.GetPixel($x,$y)
                    $color=($pixel.R -band 224) -bor (($pixel.G -band 224) -shr 3) -bor ($pixel.B -shr 6)
                    [void]$hex.Append($color.ToString('x2'))
                }
            }
            $hex.ToString()
        } finally {$bitmap.Dispose()}
    } finally {$image.Dispose()}
} finally {$stream.Dispose()}
