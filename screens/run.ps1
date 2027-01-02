# Opens each build on a runner without Razer devices and photographs pages.
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class W {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int t, bool r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
}
'@
New-Item -ItemType Directory -Force shots, old, new | Out-Null
$plan = Get-Content screens/plan.json -Raw | ConvertFrom-Json
Set-DisplayResolution -Width 1920 -Height 1080 -Force -ErrorAction SilentlyContinue
function Shot($name) {
  $b = New-Object Drawing.Rectangle 0, 0, 1280, 910
  $i = New-Object Drawing.Bitmap $b.Width, $b.Height
  $g = [Drawing.Graphics]::FromImage($i); $g.CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
  $i.Save("$PWD/shots/$name.png"); $g.Dispose(); $i.Dispose()
}
# The runner has no GPU. Mesa draws OpenGL on the processor there.
gh release download -R pal1000/mesa-dist-win -p 'mesa3d-*-release-msvc.7z' -D mesa
7z x (Get-ChildItem mesa/*.7z).FullName -omesa -y | Out-Null
$env:GALLIUM_DRIVER = 'llvmpipe'
foreach ($build in $plan) {
  $dir = "build-$($build.name)"; New-Item -ItemType Directory -Force $dir | Out-Null
  if ($build.release) {
    gh release download $build.release -p '*.zip' -D $dir; Expand-Archive "$dir/*.zip" $dir -Force
  } else { gh run download $build.run -n candidates-Windows -D $dir }
  $exe = Get-ChildItem $dir -Recurse -Filter *.exe | Select-Object -First 1
  Copy-Item mesa/x64/*.dll $exe.DirectoryName -Force
  $settings = "$env:LOCALAPPDATA/UnSynapsed"; Remove-Item $settings -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Force $settings | Out-Null
  '{"welcome_complete":true}' | Set-Content "$settings/desktop.json" -Encoding ascii
  $p = Start-Process $exe.FullName -PassThru -RedirectStandardError "shots/$($build.name)-errors.txt"
  Start-Sleep 15; $p.Refresh()
  "$($build.name) exited=$($p.HasExited) window=$($p.MainWindowHandle)"
  if ($p.MainWindowHandle -ne 0) { [W]::MoveWindow($p.MainWindowHandle, 0, 0, 1280, 910, $true) | Out-Null; [W]::SetForegroundWindow($p.MainWindowHandle) | Out-Null }
  Start-Sleep 3; Shot "$($build.name)-0"
  $n = 1
  foreach ($step in $build.steps) {
    [W]::SetCursorPos($step.x, $step.y) | Out-Null; Start-Sleep -Milliseconds 300
    [W]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 80
    # A step with tox and toy drags there, with one picture before the release.
    if ($step.tox) {
      1..20 | ForEach-Object {
        [W]::SetCursorPos($step.x + ($step.tox - $step.x) * $_ / 20, $step.y + ($step.toy - $step.y) * $_ / 20) | Out-Null
        Start-Sleep -Milliseconds 60
      }
      Start-Sleep 2; Shot "$($build.name)-$n-$($step.name)-held"
    }
    [W]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
    if ($step.type) { Start-Sleep -Milliseconds 500; [Windows.Forms.SendKeys]::SendWait($step.type) }
    Start-Sleep $(if ($step.quick) { 1 } else { 3 }); Shot "$($build.name)-$n-$($step.name)"; $n++
  }
  if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }; Start-Sleep 2
}
