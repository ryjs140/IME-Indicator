# 位置一致性探针：把程序日志里的插入符位置与 Indicator_Caret 窗口的实际位置对齐
# 用法：pwsh -File tools\probe_dot_align.ps1
# 判定：圆点中心 X 应等于日志里的插入符 X（水平居中），窗口宽高必须为偶数
Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices; using System.Text;
public class A {
    public delegate bool EnumProc(IntPtr h, IntPtr p);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L,T,R,B; }
}
'@
[void][A]::SetProcessDpiAwarenessContext([IntPtr](-4))

$log = Join-Path $PSScriptRoot '..\rust_indicator\target\release\latest.log'
$app = Get-Process IME-Indicator -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $app) { Write-Output 'NO_PROCESS'; exit 1 }

function Get-CaretWindow([int]$procId) {
    $script:box = $null
    $cb = [A+EnumProc]{
        param($h, $p)
        $wpid = 0
        [void][A]::GetWindowThreadProcessId($h, [ref]$wpid)
        if ($wpid -eq $procId) {
            $sb = New-Object System.Text.StringBuilder 128
            [void][A]::GetWindowTextW($h, $sb, 128)
            if ($sb.ToString() -eq 'Indicator_Caret') {
                $r = New-Object A+RECT
                [void][A]::GetWindowRect($h, [ref]$r)
                $script:box = [pscustomobject]@{ L=$r.L; T=$r.T; R=$r.R; B=$r.B; Vis=[A]::IsWindowVisible($h) }
            }
        }
        return $true
    }
    [void][A]::EnumWindows($cb, [IntPtr]::Zero)
    return $script:box
}

for ($i = 0; $i -lt 3; $i++) {
    $before = (Get-Content $log -Tail 1)
    $b1 = Get-CaretWindow $app.Id
    Start-Sleep -Milliseconds 120
    $after = (Get-Content $log -Tail 1)
    $b2 = Get-CaretWindow $app.Id
    $stable = ($before -eq $after) -and ($b1.L -eq $b2.L) -and ($b1.T -eq $b2.T)
    $m = [regex]::Match($before, '位置=Some\(\((-?\d+), (-?\d+)\)\)')
    if (-not $m.Success) { Write-Output "skip(no caret): $before"; continue }
    $cx = [int]$m.Groups[1].Value
    $cy = [int]$m.Groups[2].Value
    $w = $b1.R - $b1.L; $h = $b1.B - $b1.T
    $centerX = $b1.L + ($w / 2.0)
    $centerY = $b1.T + ($h / 2.0)
    $line = "caret=($cx,$cy) window=($($b1.L),$($b1.T)) ${w}x${h} vis=$($b1.Vis) centerX=$centerX dX=$($centerX - $cx) caretH=$($centerY - $cy) stable=$stable"
    Write-Output $line
    if ($stable) { break }
    Start-Sleep -Milliseconds 300
}
