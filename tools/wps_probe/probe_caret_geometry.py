# -*- coding: utf-8 -*-
"""WPS 插入符几何取证（纯 COM 驱动，不发按键，不改内容）

验证点：
A. GetPoint 是否为屏幕物理像素（平移窗口后差值应等于平移量）
B. 折叠 Range 的 L 是否随行内字符位置变化（真插入点 x，而非段落左缘）
C. 软换行段落内不同行是否给出不同 T（行级框），而不是整段框
D. 缩放变化后是否仍贴合
E. 非折叠选区（拖选）时 GetPoint 给的是什么

用法：.venv\\Scripts\\python.exe tools\\wps_probe\\probe_caret_geometry.py
"""
import ctypes
import time

import comtypes.client as cc
import win32api
import win32con
import win32gui

user32 = ctypes.windll.user32
user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))


def monitor_dpi(x, y):
    hmon = win32api.MonitorFromPoint((x, y), win32con.MONITOR_DEFAULTTONEAREST)
    try:
        import ctypes.wintypes as wt
        dpiX = ctypes.c_uint()
        dpiY = ctypes.c_uint()
        # shcore.GetDpiForMonitor
        hr = ctypes.windll.shcore.GetDpiForMonitor(hmon, 0, ctypes.byref(dpiX), ctypes.byref(dpiY))
        return (dpiX.value, dpiY.value, hr)
    except Exception as e:
        return ("err", e)


def find_frame():
    out = []

    def cb(hwnd, _):
        if win32gui.GetClassName(hwnd) == "OpusApp" and win32gui.IsWindowVisible(hwnd):
            out.append(hwnd)
        return True

    win32gui.EnumWindows(cb, out)
    return out[0]


def gp(win, rng):
    l, t, w, h = win.GetPoint(rng)
    return l, t, w, h


def main():
    frame = find_frame()
    print(f"frame=0x{frame:X} rect={win32gui.GetWindowRect(frame)}")
    print(f"monitor dpi @frame={monitor_dpi(*win32gui.GetWindowRect(frame)[:2])}")

    app = cc.GetActiveObject("KWPS.Application")
    doc = app.ActiveDocument
    win = doc.ActiveWindow
    sel = win.Selection
    print(f"doc={doc.Name} zoom={win.View.Zoom.Percentage}% doc_hwnd=0x{win.Hwnd:X}")

    print("\n== A. 窗口平移 → GetPoint 差值 ==")
    p0 = gp(win, doc.Range(0, 0))
    x0, y0, x1, y1 = win32gui.GetWindowRect(frame)
    win32gui.SetWindowPos(frame, None, x0 - 120, y0 - 80, x1 - x0, y1 - y0,
                          win32con.SWP_NOZORDER | win32con.SWP_NOACTIVATE)
    time.sleep(0.5)
    p1 = gp(win, doc.Range(0, 0))
    print(f"  move=(-120,-80)  GetPoint 前={p0} 后={p1} 差=({p1[0]-p0[0]},{p1[1]-p0[1]})")
    win32gui.SetWindowPos(frame, None, x0, y0, x1 - x0, y1 - y0,
                          win32con.SWP_NOZORDER | win32con.SWP_NOACTIVATE)
    time.sleep(0.4)
    p0 = gp(win, doc.Range(0, 0))
    print(f"  复原后={p0}")

    print("\n== B/C. 段落内逐偏移（折叠 vs 1 字符）==")
    for pi in range(1, doc.Paragraphs.Count + 1):
        p = doc.Paragraphs(pi)
        r = p.Range
        n = r.End - r.Start
        print(f"  段{pi} [{r.Start},{r.End}) len={n} text={r.Text[:18]!r}")
        step = max(1, n // 5)
        for off in range(r.Start, r.End, step):
            sel.SetRange(off, off)
            c = gp(win, sel.Range)
            one = doc.Range(off, min(off + 1, doc.Content.End))
            o = gp(win, one)
            print(f"    off={off:4d} 折叠(L={c[0]},T={c[1]},H={c[2] and c[3]}) 1字符(L={o[0]},T={o[1]},W={o[2]},H={o[3]})")

    print("\n== D. 缩放变化 ==")
    sel.SetRange(0, 0)
    for z in (150, 100, 75):
        win.View.Zoom.Percentage = z
        time.sleep(0.6)
        c = gp(win, sel.Range)
        one = gp(win, doc.Range(0, 1))
        print(f"  zoom={z}% 折叠={c} 1字符={one}")

    print("\n== E. 非折叠选区 ==")
    win.View.Zoom.Percentage = 150
    time.sleep(0.5)
    doc.Content.Select()
    time.sleep(0.2)
    print("  全选 GetPoint =", gp(win, win.Selection.Range), " Start/End=",
          win.Selection.Range.Start, win.Selection.Range.End)
    sel.SetRange(0, 0)


if __name__ == "__main__":
    main()
