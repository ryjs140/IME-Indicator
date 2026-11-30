# -*- coding: utf-8 -*-
"""WPS GetPoint 坐标语义标定

问题：GetPoint 在 150% 缩放、多屏负坐标环境下返回的值与窗口矩形对不上，
必须先确定它到底是「屏幕像素」「窗口客户区像素」还是「页面坐标」。

做法：把 WPS 窗口移到已知位置 (100,100)，再对比
  1) GetPoint(doc.Range(0,0)) 的返回值
  2) 窗口矩形 / 客户区原点
  3) PageSetup 页边距（pt）与 Zoom
移动窗口前后各查一次，看返回值是否随窗口平移同量平移。
"""
import time

import comtypes.client as cc
import win32api
import win32con
import win32gui
import win32process


def find_frame():
    out = []

    def cb(hwnd, _):
        if win32gui.IsWindowVisible(hwnd) and win32gui.GetClassName(hwnd) == "OpusApp":
            out.append(hwnd)
        return True

    win32gui.EnumWindows(cb, out)
    return out


def get_point(win, rng):
    return tuple(win.GetPoint(rng))


def main():
    app = cc.GetActiveObject("KWPS.Application")
    doc = app.ActiveDocument
    win = doc.ActiveWindow
    print(f"doc={doc.Name!r} zoom={win.View.Zoom.Percentage}%")
    r0 = doc.Range(0, 0)

    frames = find_frame()
    print("OpusApp frames:", [hex(h) for h in frames])
    frame = frames[0]
    print("frame rect before:", win32gui.GetWindowRect(frame))
    print("_WwB rect:", win32gui.GetWindowRect(win.Hwnd))
    print("_WwB client origin:", win32gui.ClientToScreen(win.Hwnd, (0, 0)))
    print("GetPoint(Range(0,0)) before:", get_point(win, r0))

    print("\n-- 移动窗口到 (100,100,1000,760) --")
    win32gui.SetWindowPos(frame, win32con.HWND_TOP, 100, 100, 900, 660,
                          win32con.SWP_SHOWWINDOW)
    time.sleep(0.6)
    print("frame rect after:", win32gui.GetWindowRect(frame))
    print("_WwB rect after:", win32gui.GetWindowRect(win.Hwnd))
    print("_WwB client origin after:", win32gui.ClientToScreen(win.Hwnd, (0, 0)))
    print("GetPoint(Range(0,0)) after:", get_point(win, r0))

    print("\n-- 页面参数 --")
    ps = doc.PageSetup
    for name in ("LeftMargin", "TopMargin", "PageWidth", "PageHeight", "Top", "Left"):
        try:
            print(f"  PageSetup.{name} = {getattr(ps, name)}")
        except Exception as e:
            print(f"  PageSetup.{name} !! {e!r}")
    try:
        print("  Selection.Information(6) 垂直位置(pt) =", win.Selection.Information(6))
        print("  Selection.Information(5) 水平位置(pt) =", win.Selection.Information(5))
    except Exception as e:
        print("  Information !!", repr(e))

    print("\n-- 前台/焦点 --")
    fg = win32gui.GetForegroundWindow()
    tid = win32process.GetWindowThreadProcessId(fg)[0]
    print(f"  前台 0x{fg:X} {win32gui.GetClassName(fg)!r} {win32gui.GetWindowText(fg)!r}")


if __name__ == "__main__":
    main()
