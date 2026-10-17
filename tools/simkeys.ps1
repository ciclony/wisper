# Simula Ctrl+Win (segurar N ms) com o marcador aceito pelo hook em builds de debug.
param([int]$HoldMs = 1500, [switch]$Alt)
Add-Type @"
using System; using System.Runtime.InteropServices;
public class K {
  [StructLayout(LayoutKind.Sequential)] public struct KI { public ushort vk; public ushort scan; public uint flags; public uint time; public UIntPtr extra; }
  [StructLayout(LayoutKind.Sequential)] public struct INPUT { public uint type; public KI ki; public ulong pad; }
  [DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] i, int size);
  public static void Key(ushort vk, bool up) {
    var i = new INPUT[1]; i[0].type = 1; i[0].ki.vk = vk; i[0].ki.flags = up ? 2u : 0u;
    if (vk == 0x5B) i[0].ki.flags |= 1u; // tecla estendida
    i[0].ki.extra = (UIntPtr)0x57495350u;
    SendInput(1, i, Marshal.SizeOf(typeof(INPUT)));
  }
}
"@
[K]::Key(0xA2, $false); Start-Sleep -Milliseconds 40; [K]::Key(0x5B, $false)
if ($Alt) { Start-Sleep -Milliseconds 40; [K]::Key(0xA4, $false) }
Start-Sleep -Milliseconds $HoldMs
if ($Alt) { [K]::Key(0xA4, $true) }
[K]::Key(0x5B, $true); Start-Sleep -Milliseconds 20; [K]::Key(0xA2, $true)
