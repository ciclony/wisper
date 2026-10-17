param([string]$Title = "Wisper", [string]$Out, [int]$ClickX = -1, [int]$ClickY = -1, [int]$Wheel = 0)
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public class W {
  [DllImport("user32.dll")] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(int f, int x, int y, int d, int e);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int s);
  public struct RECT { public int L, T, R, B; }
}
"@
$h = (Get-Process wisper -ErrorAction SilentlyContinue | Select-Object -First 1).MainWindowHandle; if (-not $h) { $h = [IntPtr]::Zero }
if ($h -eq [IntPtr]::Zero) { Write-Output "window not found"; exit 1 }
[W]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 300
$r = New-Object W+RECT
[W]::DwmGetWindowAttribute($h, 9, [ref]$r, 16) | Out-Null
if ($Wheel -ne 0) {
  [W]::SetCursorPos($r.L + 660, $r.T + 400) | Out-Null
  [W]::mouse_event(0x0800, 0, 0, $Wheel, 0)
  Start-Sleep -Milliseconds 500
}
if ($ClickX -ge 0) {
  [W]::SetCursorPos($r.L + $ClickX, $r.T + $ClickY) | Out-Null
  [W]::mouse_event(2,0,0,0,0); [W]::mouse_event(4,0,0,0,0)
  Start-Sleep -Milliseconds 600
}
$w = $r.R - $r.L; $hh = $r.B - $r.T
$bmp = New-Object System.Drawing.Bitmap $w, $hh
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($r.L, $r.T, 0, 0, $bmp.Size)
$bmp.Save($Out)
Write-Output "saved $w x $hh"
