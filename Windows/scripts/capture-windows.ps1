<#
  Launches Stillleaf, waits, and saves a PNG of each of ITS OWN top-level windows. Never captures the
  desktop: if the app has no visible window, it fails instead.

  capture-windows.ps1 -Exe <path to stillleaf.exe> -Out <folder> [-Seconds 8] [-Env @{NAME="value"}]
#>
param(
  [Parameter(Mandatory)] [string] $Exe,
  [Parameter(Mandatory)] [string] $Out,
  [int] $Seconds = 8,
  [hashtable] $Env = @{}
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public static class StillleafCapture {
  public delegate bool EnumProc(IntPtr hwnd, IntPtr lParam);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, System.Text.StringBuilder s, int n);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
  public static List<IntPtr> WindowsOf(uint pid) {
    var found = new List<IntPtr>();
    EnumWindows((h, l) => { uint owner; GetWindowThreadProcessId(h, out owner);
      if (owner == pid && IsWindowVisible(h)) found.Add(h); return true; }, IntPtr.Zero);
    return found;
  }
}
"@
# Physical pixels, so a scaled display does not crop the capture.
[void][StillleafCapture]::SetProcessDPIAware()
New-Item -ItemType Directory -Force $Out | Out-Null
foreach ($key in $Env.Keys) { Set-Item "env:$key" $Env[$key] }
$process = Start-Process -FilePath $Exe -PassThru
try {
  Start-Sleep -Seconds $Seconds
  if ($process.HasExited) { throw "Stillleaf exited early with code $($process.ExitCode)." }
  $windows = [StillleafCapture]::WindowsOf([uint32]$process.Id)
  if ($windows.Count -eq 0) { throw "Stillleaf has no visible window to capture." }
  $index = 0
  foreach ($hwnd in $windows) {
    $rect = New-Object StillleafCapture+RECT
    [void][StillleafCapture]::GetWindowRect($hwnd, [ref]$rect)
    $width = $rect.Right - $rect.Left; $height = $rect.Bottom - $rect.Top
    if ($width -le 0 -or $height -le 0) { continue }
    $title = New-Object System.Text.StringBuilder 256
    [void][StillleafCapture]::GetWindowText($hwnd, $title, 256)
    $bitmap = New-Object System.Drawing.Bitmap $width, $height
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $hdc = $graphics.GetHdc()
    # PW_RENDERFULLCONTENT (2) includes WebView2's composited content.
    [void][StillleafCapture]::PrintWindow($hwnd, $hdc, 2)
    $graphics.ReleaseHdc($hdc); $graphics.Dispose()
    $file = Join-Path $Out ("window-{0}.png" -f $index)
    $bitmap.Save($file); $bitmap.Dispose()
    "{0}  {1}x{2}  {3}" -f $file, $width, $height, $title.ToString()
    $index++
  }
} finally {
  # Close the way a person would, so WebView2 releases its data folder; force only as a last resort,
  # and then also stop Stillleaf's own WebView2 helpers (never other apps').
  if (-not $process.HasExited) { [void]$process.CloseMainWindow(); [void]$process.WaitForExit(5000) }
  if (-not $process.HasExited) {
    Stop-Process -Id $process.Id -Force
    Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" |
      Where-Object { $_.CommandLine -like "*--webview-exe-name=stillleaf.exe*" } |
      ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
  }
}
