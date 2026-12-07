# Saves the whole virtual screen as a PNG every 2 seconds while a process
# named -Process runs, until -StopFile exists, -MaxFiles frames are saved or
# -MaxMinutes pass. CI's test-windows-native job runs it next to the Windows
# integration tests, to show what the desktop composed: whether the
# transparent Flutter window shows the mpv host window behind it.
#
# Graphics.CopyFromScreen reads the desktop as DWM composed it, so a window
# the compositor drew black shows black here too. A failed capture is
# logged and skipped: this must never fail the tests it watches.
param(
  [Parameter(Mandatory)] [string] $Dir,
  [Parameter(Mandatory)] [string] $StopFile,
  [string] $Process = 'mydia-player',
  [int] $MaxFiles = 120,
  [int] $MaxMinutes = 25
)

$ErrorActionPreference = 'Continue'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
# Without this the bounds and the copy are in scaled pixels on a high-DPI
# screen, and the capture is cropped.
Add-Type -Namespace MydiaCapture -Name Dpi -MemberDefinition `
  '[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();'
[void][MydiaCapture.Dpi]::SetProcessDPIAware()

New-Item -ItemType Directory -Force -Path $Dir | Out-Null
$deadline = (Get-Date).AddMinutes($MaxMinutes)
$saved = 0
while ($saved -lt $MaxFiles -and -not (Test-Path $StopFile) -and (Get-Date) -lt $deadline) {
  if (Get-Process -Name $Process -ErrorAction SilentlyContinue) {
    try {
      $bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
      $bitmap = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
      $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
      try {
        $graphics.CopyFromScreen($bounds.Left, $bounds.Top, 0, 0, $bitmap.Size)
        $name = '{0:D3}-{1:HHmmss.fff}Z.png' -f $saved, [DateTime]::UtcNow
        $bitmap.Save((Join-Path $Dir $name), [System.Drawing.Imaging.ImageFormat]::Png)
        $saved++
      } finally {
        $graphics.Dispose()
        $bitmap.Dispose()
      }
    } catch {
      Write-Host "screen capture failed: $_"
    }
  }
  Start-Sleep -Seconds 2
}
Write-Host "screen capture saved $saved frame(s) to $Dir"
