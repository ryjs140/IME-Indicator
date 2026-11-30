# 圆点像素探针：全屏（物理像素）截图后按颜色找指示器圆点，返回质心与包围盒
# 用法：pwsh -File tools\probe_dot_pixel.ps1 -Color '#0077FF' [-Tol 24]
# 说明：先把本进程设为 PER_MONITOR_AWARE_V2，否则截图坐标被 DPI 虚拟化，与程序日志对不上
param(
    [string]$Color = '#0077FF',
    [int]$Tol = 24,
    [int]$RegionX = 0,
    [int]$RegionY = 0,
    [int]$RegionW = 0,
    [int]$RegionH = 0
)

Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices;
public class Aware {
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
}
'@
[void][Aware]::SetProcessDpiAwarenessContext([IntPtr](-4))

Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Imaging;
public class DotScan {
    public static string Scan(Bitmap bmp, int tr, int tg, int tb, int tol, int offX, int offY) {
        Rectangle rect = new Rectangle(0, 0, bmp.Width, bmp.Height);
        BitmapData d = bmp.LockBits(rect, ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
        int stride = Math.Abs(d.Stride);
        int bytes = stride * bmp.Height;
        byte[] buf = new byte[bytes];
        System.Runtime.InteropServices.Marshal.Copy(d.Scan0, buf, 0, bytes);
        bmp.UnlockBits(d);
        int minX = int.MaxValue, minY = int.MaxValue, maxX = int.MinValue, maxY = int.MinValue;
        long sumX = 0, sumY = 0;
        int n = 0;
        for (int y = 0; y < bmp.Height; y++) {
            int row = y * stride;
            for (int x = 0; x < bmp.Width; x++) {
                int i = row + x * 4;
                int b = buf[i], g = buf[i + 1], r = buf[i + 2];
                if (Math.Abs(r - tr) <= tol && Math.Abs(g - tg) <= tol && Math.Abs(b - tb) <= tol) {
                    n++; sumX += x; sumY += y;
                    if (x < minX) minX = x; if (x > maxX) maxX = x;
                    if (y < minY) minY = y; if (y > maxY) maxY = y;
                }
            }
        }
        if (n == 0) return "COUNT=0";
        return string.Format("COUNT={0} bbox=({1},{2})-({3},{4}) size={5}x{6} centroid=({7},{8})",
            n, minX + offX, minY + offY, maxX + offX, maxY + offY, maxX - minX + 1, maxY - minY + 1,
            (int)(sumX / n) + offX, (int)(sumY / n) + offY);
    }
}
'@ -ReferencedAssemblies @([System.Drawing.Bitmap].Assembly.Location, [System.Drawing.Rectangle].Assembly.Location)

$hex = $Color.TrimStart('#')
$tr = [Convert]::ToInt32($hex.Substring(0, 2), 16)
$tg = [Convert]::ToInt32($hex.Substring(2, 2), 16)
$tb = [Convert]::ToInt32($hex.Substring(4, 2), 16)

$vx = [Aware]::GetSystemMetrics(76); $vy = [Aware]::GetSystemMetrics(77)
$vw = [Aware]::GetSystemMetrics(78); $vh = [Aware]::GetSystemMetrics(79)
$bmp = New-Object System.Drawing.Bitmap $vw, $vh
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($vx, $vy, 0, 0, (New-Object System.Drawing.Size $vw, $vh))
$g.Dispose()
if ($RegionW -gt 0) {
    $rect = New-Object System.Drawing.Rectangle (($RegionX - $vx)), (($RegionY - $vy)), $RegionW, $RegionH
    $crop = $bmp.Clone($rect, $bmp.PixelFormat)
    $res = [DotScan]::Scan($crop, $tr, $tg, $tb, $Tol, $RegionX, $RegionY)
    $crop.Dispose()
} else {
    $res = [DotScan]::Scan($bmp, $tr, $tg, $tb, $Tol, $vx, $vy)
}
$bmp.Dispose()
Write-Output "$Color $res (virtual $vx,$vy ${vw}x${vh})"
