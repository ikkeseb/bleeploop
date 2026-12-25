# Play a WAV round and round into the wave device whose name holds $Device, until killed.
param([string]$Wav, [string]$Device, [int]$Nth = 0)
Add-Type -TypeDefinition @"
using System; using System.IO; using System.Runtime.InteropServices; using System.Collections.Generic;
public static class Tone {
  [StructLayout(LayoutKind.Sequential, Pack = 1)] struct Fmt { public ushort tag, ch; public uint rate, bps; public ushort align, bits, cb; }
  [StructLayout(LayoutKind.Sequential)] struct Hdr { public IntPtr data; public uint len, rec; public IntPtr user; public uint flags, loops; public IntPtr next, res; }
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct Caps { public ushort mid, pid; public uint ver; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string name; public uint formats; public ushort ch, r; public uint support; }
  [DllImport("winmm.dll")] static extern uint waveOutGetNumDevs();
  [DllImport("winmm.dll", CharSet = CharSet.Unicode)] static extern uint waveOutGetDevCapsW(IntPtr id, out Caps c, uint size);
  [DllImport("winmm.dll")] static extern uint waveOutOpen(out IntPtr h, uint id, ref Fmt f, IntPtr cb, IntPtr inst, uint flags);
  [DllImport("winmm.dll")] static extern uint waveOutPrepareHeader(IntPtr h, IntPtr hdr, int size);
  [DllImport("winmm.dll")] static extern uint waveOutWrite(IntPtr h, IntPtr hdr, int size);
  public static string Play(string path, string device, int nth) {
    var hits = new List<uint>(); var all = new List<string>();
    for (uint i = 0; i < waveOutGetNumDevs(); i++) { Caps c; waveOutGetDevCapsW((IntPtr)i, out c, (uint)Marshal.SizeOf(typeof(Caps))); all.Add(i + ": " + c.name); if (c.name.Contains(device)) hits.Add(i); }
    if (hits.Count <= nth) return "no wave device like " + device + " (" + string.Join("; ", all) + ")";
    var b = File.ReadAllBytes(path); int n = b.Length - 44;
    var f = new Fmt { tag = 1, ch = 2, rate = 48000, bps = 192000, align = 4, bits = 16, cb = 0 };
    IntPtr h; uint e = waveOutOpen(out h, hits[nth], ref f, IntPtr.Zero, IntPtr.Zero, 0); if (e != 0) return "waveOutOpen " + e;
    var mem = Marshal.AllocHGlobal(n); Marshal.Copy(b, 44, mem, n);
    var hdr = new Hdr { data = mem, len = (uint)n }; int size = Marshal.SizeOf(typeof(Hdr));
    var p = Marshal.AllocHGlobal(size); Marshal.StructureToPtr(hdr, p, false);
    e = waveOutPrepareHeader(h, p, size); if (e != 0) return "prepare " + e;
    hdr = (Hdr)Marshal.PtrToStructure(p, typeof(Hdr)); hdr.flags |= 4 | 8; hdr.loops = 100000; Marshal.StructureToPtr(hdr, p, false);
    e = waveOutWrite(h, p, size); return (e != 0 ? "write " + e : "playing") + " into " + hits[nth] + " (" + string.Join("; ", all) + ")";
  }
}
"@
[Tone]::Play((Resolve-Path $Wav).Path, $Device, $Nth)
[Console]::Out.Flush()
while ($true) { Start-Sleep 3600 }
