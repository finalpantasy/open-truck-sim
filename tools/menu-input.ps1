# Drives `ots menu` through its real window with posted Win32 messages (WM_KEYDOWN/WM_CHAR/WM_LBUTTON*): the
# same events a person at the PC makes. Usage: menu-input.ps1 -Exe ots.exe -Root DIR -Out DIR -Steps "type:Test Driver,click:180x266,shot:a"
# Whole new-career path at 1280x720, no profile yet (Steps value):
#   type:Test;click:181x266;click:640x678;click:806x678;wait:1000;click:747x320;wait:1000;click:250x314;wait:1000;
#   click:640x277;wait:1000;click:871x683;wait:2000;click:640x434;wait:20000;click:640x686;wait:3000;
#   click:640x668;wait:2000;click:532x434;wait:70000;child
# "child" prints the drive process and its window title; that line is the pass. shot:NAME saves a menu frame (F12).
param([string]$Exe, [string]$Root, [string]$Out, [string]$Steps, [int]$W = 1280, [int]$H = 720, [int]$WaitMs = 600, [string]$Cwd = ".")
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public class W {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
}
"@
[W]::SetProcessDPIAware() | Out-Null
New-Item -ItemType Directory -Force $Out | Out-Null
New-Item -ItemType Directory -Force "$Root\profiles" | Out-Null
$env:OTS_SHOT_DIR = $Out
$p = Start-Process -PassThru -RedirectStandardOutput "$Out/out.log" -RedirectStandardError "$Out/err.log" -WorkingDirectory $Cwd $Exe -ArgumentList @("menu", "--profiles", "$Root\profiles", "--size", "${W}x${H}")
$h = [IntPtr]::Zero
for ($i = 0; $i -lt 300 -and $h -eq [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 200; $p.Refresh(); $h = $p.MainWindowHandle }
if ($h -eq [IntPtr]::Zero) { "no window"; Stop-Process -Id $p.Id; exit 1 }
Start-Sleep -Milliseconds 2500
function Get-LParam($x, $y) { [IntPtr](($y -shl 16) -bor ($x -band 0xFFFF)) }
function Click($x, $y) {
  [W]::PostMessage($h, 0x200, [IntPtr]::Zero, (Get-LParam $x $y)) | Out-Null; Start-Sleep -Milliseconds 80
  [W]::PostMessage($h, 0x201, [IntPtr]1, (Get-LParam $x $y)) | Out-Null; Start-Sleep -Milliseconds 60
  [W]::PostMessage($h, 0x202, [IntPtr]::Zero, (Get-LParam $x $y)) | Out-Null
}
function Chr([char]$c) {
  $vk = [int][char]::ToUpper($c); if ($c -eq ' ') { $vk = 0x20 }
  [W]::PostMessage($h, 0x100, [IntPtr]$vk, [IntPtr]1) | Out-Null
  [W]::PostMessage($h, 0x102, [IntPtr][int]$c, [IntPtr]1) | Out-Null
  [W]::PostMessage($h, 0x101, [IntPtr]$vk, [IntPtr]0xC0000001) | Out-Null
}
function Vk($vk) {
  [W]::PostMessage($h, 0x100, [IntPtr]$vk, [IntPtr]1) | Out-Null
  [W]::PostMessage($h, 0x101, [IntPtr]$vk, [IntPtr]0xC0000001) | Out-Null
}
function Shot($name) {
  Vk 0x7B; Start-Sleep -Milliseconds 1200
  $f = Get-ChildItem -Path $Out -Filter "menu-*.png" | Sort-Object LastWriteTime | Select-Object -Last 1
  if ($f) { Move-Item -Force $f.FullName (Join-Path $Out ($name + ".png")) } else { "no picture for $name" }
}
try {
foreach ($s in $Steps.Split(';')) {
  $v, $a = $s.Split(':', 2)
  switch ($v) {
    "type" { foreach ($c in $a.ToCharArray()) { Chr $c; Start-Sleep -Milliseconds 40 } }
    "click" { $xy = $a.Split('x'); Click ([int]$xy[0]) ([int]$xy[1]) }
    "vk" { Vk ([int]$a) }
    "wait" { Start-Sleep -Milliseconds ([int]$a) }
    "shot" { Shot $a }
    "child" {
      $c = Get-CimInstance Win32_Process -Filter "ParentProcessId=$($p.Id) AND Name='ots.exe'" | Select-Object -First 1
      if ($c) { $cp = Get-Process -Id $c.ProcessId; $h = $cp.MainWindowHandle; "child pid $($c.ProcessId) title $($cp.MainWindowTitle)" } else { "no play process" }
    }
  }
  Start-Sleep -Milliseconds $WaitMs
}
} finally { if (-not $p.HasExited) { taskkill /PID $p.Id /T /F | Out-Null } }
