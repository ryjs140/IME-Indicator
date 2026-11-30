# -*- coding: utf-8 -*-
"""WPS GetPoint 坐标语义终检（DPI 感知进程内）

结论要素：
  A. WPS 窗口的 DPI 感知级别（PMv2 / System / Unaware）与窗口 DPI
  B. GetPoint 返回值是否随窗口物理平移等量变化（= 屏幕物理像素）
  C. 页面左缘推算：GetPoint(段首) - 左边距(pt) × 缩放系数，是否落在窗口内

用法：.venv\\Scripts\\python.exe tools\\wps_probe\\probe_point_dpi.py
"""
import ctypes

ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))  # 必须先于其它 Win32 调用

import comtypes.client as cc  # noqa: E402
import win32con  # noqa: E402
import win32gui  # noqa: E402
import win32process  # noqa: E402

AWARENESS = {
    -1: "INVALID", 0: "UNAWARE", 1: "SYSTEM_AWARE", 2: "PER_MONITOR_AWARE",
}


def find_frame():
    out = []

    def cb(hwnd, _):
        if win32gui.GetClassName(hwnd) == "OpusApp" and win32gui.IsWindowVisible(hwnd):
            out.append(hwnd)
        return True

    win32gui.EnumWindows(cb, out)
    return out[0]


def main():
    frame = find_frame()
    ctx = ctypes.windll.user32.GetWindowDpiAwarenessContext(ctypes.c_void_p(frame))
    aw = ctypes.windll.user32.GetAwarenessFromDpiAwarenessContext(ctx)
    dpi = ctypes.windll.user32.GetDpiForWindow(frame)
    print(f"frame=0x{frame:X} rect={win32gui.GetWindowRect(frame)} awareness={AWARENESS.get(aw, aw)} dpi={dpi}")

    app = cc.GetActiveObject("KWPS.Application")
    doc = app.ActiveDocument
    win = doc.ActiveWindow
    sel = win.Selection
    sel.SetRange(0, 0)
    print(f"doc={doc.Name!r} zoom={win.View.Zoom.Percentage}% font={doc.Range(0,1).Font.Size}pt")
    print(f"page: W={doc.PageSetup.PageWidth}pt H={doc.PageSetup.PageHeight}pt L={doc.PageSetup.LeftMargin}pt T={doc.PageSetup.TopMargin}pt")

    p0 = win.GetPoint(doc.Range(0, 0))
    print(f"GetPoint(0,0) = {p0}")

    x0, y0, x1, y1 = win32gui.GetWindowRect(frame)
    win32gui.SetWindowPos(frame, None, x0 + 200, y0 + 120, x1 - x0, y1 - y0,
                          win32con.SWP_NOZORDER | win32con.SWP_NOACTIVATE)
    import time
    time.sleep(0.5)
    p1 = win.GetPoint(doc.Range(0, 0))
    print(f"平移(+200,+120) 后 = {p1}  差值=({p1[0]-p0[0]},{p1[1]-p0[1]})")
    win32gui.SetWindowPos(frame, None, x0, y0, x1 - x0, y1 - y0,
                          win32con.SWP_NOZORDER | win32con.SWP_NOACTIVATE)
    time.sleep(0.4)
    p2 = win.GetPoint(doc.Range(0, 0))
    print(f"复原后 = {p2}")

    scale = (win.View.Zoom.Percentage / 100.0) * (dpi / 72.0)
    print(f"推算缩放 {scale:.2f} px/pt；左边距 90pt → {90*scale:.0f}px；段首 L={p2[0]}")
    print(f"  反推页面左缘 = {p2[0] - 90*scale:.0f}（应落在 frame 左 {x0} 与右 {x1} 之间）")

    # 字符宽度校验：1 个汉字应为 字号 × scale
    one = win.GetPoint(doc.Range(0, 1))
    print(f"1 字符框 = {one}；理论汉字宽 = {doc.Range(0,1).Font.Size*scale:.0f}px")


if __name__ == "__main__":
    main()

