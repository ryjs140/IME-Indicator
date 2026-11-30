# 鼠标指示器探针：把光标放到指定点，读 Indicator_Mouse 窗口矩形与中心像素，验证
#   1) 圆点中心 = 光标 + (offset_x, offset_y)（DPI 换算后）
#   2) 三态颜色（中文/英文/Caps）
#   3) 隐藏后无残留像素
# 用法：pwsh -File tools\probe_mouse_dot.ps1 [-X 800] [-Y 700] [-Hold 400]
param([int]$X = 800, [int]$Y = 700, [int]$Hold = 400)

Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices; using System.Text;
public class M {
    public delegate bool EnumProc(IntPtr h, IntPtr p);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern short GetKeyState(int v);
    [DllImport("user32.dll")] public static extern void keybd_event(byte v, byte s, uint f, UIntPtr e);
    [DllImport("user32.dll")] public static extern IntPtr GetDC(IntPtr h);
    [DllImport("user32.dll")] public static extern int ReleaseDC(IntPtr h, IntPtr dc);
    [DllImport("gdi32.dll")] public static extern uint GetPixel(IntPtr dc, int x, int y);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L,T,R,B; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X,Y; }
    public static string Pixel(int x, int y) {
        IntPtr dc = GetDC(IntPtr.Zero);
        uint c = GetPixel(dc, x, y);
        ReleaseDC(IntPtr.Zero, dc);
        int r = (int)(c & 0xFF), g = (int)((c >> 8) & 0xFF), b = (int)((c >> 16) & 0xFF);
        return string.Format("#{0:X2}{1:X2}{2:X2}", r, g, b);
    }
}
'@
[void][M]::SetProcessDpiAwarenessContext([IntPtr](-4))

function Get-Overlay([int]$procId, [string]$title) {
    $script:box = $null
    $cb = [M+EnumProc]{
        param($h, $p)
        $wp = 0; [void][M]::GetWindowThreadProcessId($h, [ref]$wp)
        if ($wp -eq $procId) {
            $sb = New-Object System.Text.StringBuilder 128
            [void][M]::GetWindowTextW($h, $sb, 128)
            if ($sb.ToString() -eq $title) {
                $r = New-Object M+RECT; [void][M]::GetWindowRect($h, [ref]$r)
                $script:box = [pscustomobject]@{ L=$r.L; T=$r.T; R=$r.R; B=$r.B; Vis=[M]::IsWindowVisible($h) }
            }
        }
        return $true
    }
    [void][M]::EnumWindows($cb, [IntPtr]::Zero)
    return $script:box
}

$app = Get-Process IME-Indicator -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $app) { Write-Output 'NO_PROCESS'; exit 1 }

$orig = New-Object M+POINT
[void][M]::GetCursorPos([ref]$orig)

[void][M]::SetCursorPos($X, $Y)
Start-Sleep -Milliseconds $Hold
$cur = New-Object M+POINT; [void][M]::GetCursorPos([ref]$cur)
$b = Get-Overlay $app.Id 'Indicator_Mouse'
if (-not $b) { Write-Output 'NO_MOUSE_WINDOW'; exit 1 }
$w = $b.R - $b.L; $h = $b.B - $b.T
$cx = $b.L + [int]($w / 2); $cy = $b.T + [int]($h / 2)
$capsNow = ([M]::GetKeyState(0x14) -band 0xFFFF) -ne 0
Write-Output ("cursor=($($cur.X),$($cur.Y)) vis=$($b.Vis) rect=($($b.L),$($b.T))-($($b.R),$($b.B)) ${w}x${h} center=($cx,$cy) dX=$($cx - $cur.X) dY=$($cy - $cur.Y) caps=$capsNow pixel=$( [M]::Pixel($cx, $cy) )")

# 切一次 Caps，观察颜色与位置
[M]::keybd_event(0x14,0,0,[UIntPtr]::Zero); [M]::keybd_event(0x14,0,2,[UIntPtr]::Zero)
Start-Sleep -Milliseconds $Hold
$b2 = Get-Overlay $app.Id 'Indicator_Mouse'
$cx2 = $b2.L + [int](($b2.R - $b2.L) / 2); $cy2 = $b2.T + [int](($b2.B - $b2.T) / 2)
Write-Output ("caps 切换后: vis=$($b2.Vis) center=($cx2,$cy2) pixel=$( [M]::Pixel($cx2, $cy2) )")
[M]::keybd_event(0x14,0,0,[UIntPtr]::Zero); [M]::keybd_event(0x14,0,2,[UIntPtr]::Zero)
Start-Sleep -Milliseconds $Hold

[void][M]::SetCursorPos($orig.X, $orig.Y)
Start-Sleep -Milliseconds ($Hold * 2)
$b3 = Get-Overlay $app.Id 'Indicator_Mouse'
Write-Output ("光标移开后: vis=$($b3.Vis) 原位置像素=$( [M]::Pixel($cx, $cy) )")
