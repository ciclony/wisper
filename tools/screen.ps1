param([string]$Out, [int]$W = 520, [int]$H = 170)
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type @"
using System; using System.Runtime.InteropServices;
public class D { [DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); }
"@
[D]::SetProcessDPIAware() | Out-Null
$wa = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$x = [int]($wa.Left + $wa.Width / 2 - $W / 2); $y = $wa.Bottom - $H
$bmp = New-Object System.Drawing.Bitmap $W, $H
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($x, $y, 0, 0, $bmp.Size)
$bmp.Save($Out)
