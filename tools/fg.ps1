Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices;
public class F { [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
 [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
 [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p); }
"@
$h = [F]::GetForegroundWindow(); $sb = New-Object Text.StringBuilder 256; [F]::GetWindowText($h, $sb, 256) | Out-Null
$p = 0; [F]::GetWindowThreadProcessId($h, [ref]$p) | Out-Null
"foreground: '" + $sb.ToString() + "' pid=" + $p + " (" + (Get-Process -Id $p).ProcessName + ")"
