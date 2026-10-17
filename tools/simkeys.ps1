# Simula teclas com o marcador aceito pelo hook em builds de debug.
# Uso: simkeys.ps1 [-HoldMs 1500] [-Alt]            (Ctrl+Win [+Alt])
#      simkeys.ps1 -Keys "0xA2,0xA0,0x20" [-HoldMs 200]   (combinação arbitrária)
param([int]$HoldMs = 1500, [switch]$Alt, [string]$Keys = "")
Add-Type @"
using System; using System.Runtime.InteropServices;
public class K {
  [StructLayout(LayoutKind.Sequential)] public struct KI { public ushort vk; public ushort scan; public uint flags; public uint time; public UIntPtr extra; }
  [StructLayout(LayoutKind.Sequential)] public struct INPUT { public uint type; public KI ki; public ulong pad; }
  [DllImport("user32.dll", SetLastError=true)] public static extern uint SendInput(uint n, INPUT[] i, int size);
  public static void Key(ushort vk, bool up) {
    var i = new INPUT[1]; i[0].type = 1; i[0].ki.vk = vk; i[0].ki.flags = up ? 2u : 0u;
    if (vk == 0x5B || vk == 0x5C || vk == 0xA3 || vk == 0xA5) i[0].ki.flags |= 1u; // tecla estendida
    i[0].ki.extra = (UIntPtr)0x57495350u;
    uint r = SendInput(1, i, Marshal.SizeOf(typeof(INPUT))); if (r != 1) Console.WriteLine("SendInput falhou: err=" + Marshal.GetLastWin32Error() + " size=" + Marshal.SizeOf(typeof(INPUT)));
  }
}
"@
if ($Keys -ne "") { $list = $Keys.Split(",") | ForEach-Object { [Convert]::ToUInt16($_.Trim(), 16) } }
else { $list = @(0xA2, 0x5B); if ($Alt) { $list += 0xA4 } }
foreach ($k in $list) { [K]::Key($k, $false); Start-Sleep -Milliseconds 40 }
Start-Sleep -Milliseconds $HoldMs
[array]::Reverse($list)
foreach ($k in $list) { [K]::Key($k, $true); Start-Sleep -Milliseconds 20 }
