# -*- coding: utf-8 -*-
"""WPS COM 路径矩阵探针：确定 WPS 12.x 多进程下哪条对象路径可用

背景：WPS 12 把文档窗口拆进独立进程（框架 OpusApp 与文档 _WwB 不同 pid），
`Application.Selection` / `Application.ActiveWindow` 可能 E_FAIL，需要逐条验证。

用法：.venv\\Scripts\\python.exe tools\\wps_probe\\probe_com_paths.py
"""
import sys
import time

import pythoncom
import win32com.client
import win32gui
import win32process


def try_call(label, fn):
    try:
        v = fn()
        print(f"  [OK ] {label}: {v!r}")
        return v
    except Exception as e:
        print(f"  [ERR] {label}: {e!r}")
        return None


def main():
    pythoncom.CoInitialize()
    app = win32com.client.GetActiveObject("KWPS.Application")
    doc = app.ActiveDocument
    win = doc.ActiveWindow
    print(f"doc={doc.Name!r}  win.Hwnd=0x{win.Hwnd:X}  zoom={win.View.Zoom.Percentage}%")

    print("\n== A. Selection 路径矩阵 ==")
    sels = {}
    for label, fn in (
        ("app.Selection", lambda: app.Selection),
        ("doc.ActiveWindow.Selection", lambda: doc.ActiveWindow.Selection),
        ("win.Selection", lambda: win.Selection),
        ("app.ActiveDocument.Selection", lambda: app.ActiveDocument.Selection),
    ):
        sels[label] = try_call(label, fn)

    print("\n== B. 每条可用 Selection 的 Range / GetPoint ==")
    for label, sel in sels.items():
        if sel is None:
            continue
        rng = try_call(f"{label}.Range", lambda: sel.Range)
        if rng is None:
            continue
        try_call(f"{label}.Range.Start/End", lambda: (rng.Start, rng.End))
        try:
            l, t, w, h = win.GetPoint(rng)
            print(f"  [OK ] {label} GetPoint -> L={l} T={t} W={w} H={h}")
        except Exception as e:
            print(f"  [ERR] {label} GetPoint: {e!r}")

    print("\n== C. doc.Range(0,0) 的 GetPoint（无 Selection 时的替代锚点）==")
    try:
        r0 = doc.Range(0, 0)
        l, t, w, h = win.GetPoint(r0)
        print(f"  [OK ] doc.Range(0,0) GetPoint -> L={l} T={t} W={w} H={h}")
    except Exception as e:
        print(f"  [ERR] doc.Range(0,0) GetPoint: {e!r}")

    print("\n== D. 窗口几何 ==")
    hwnd = win.Hwnd
    pid = win32process.GetWindowThreadProcessId(hwnd)[1]
    print(f"  _WwB 0x{hwnd:X} pid={pid} class={win32gui.GetClassName(hwnd)!r} rect={win32gui.GetWindowRect(hwnd)}")
    fg = win32gui.GetForegroundWindow()
    print(f"  前台 0x{fg:X} class={win32gui.GetClassName(fg)!r} title={win32gui.GetWindowText(fg)!r}")
    print(f"  app.ActiveWindow 可用性: ", end="")
    try:
        print(f"可用 0x{app.ActiveWindow.Hwnd:X}")
    except Exception as e:
        print(f"不可用 {e!r}")

    print("\n== E. 文档内容（前 80 字）==")
    try:
        txt = doc.Range(0, min(80, doc.Content.End)).Text
        print(f"  {txt!r}")
    except Exception as e:
        print(f"  [ERR] {e!r}")

    pythoncom.CoUninitialize()


if __name__ == "__main__":
    sys.exit(main())
