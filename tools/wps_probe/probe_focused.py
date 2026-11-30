# -*- coding: utf-8 -*-
"""WPS 前台焦点下的四通道取证（含焦点保存/恢复）

WPS 只有在前台时 GUITHREADINFO.hwndFocus 才非空。本脚本：
  1) 记录当前前台窗口；
  2) 把 WPS 置前，等 0.6s；
  3) 查 GetGUIThreadInfo / UIA 焦点元素 / IMM；
  4) 恢复原前台窗口，避免打断用户。

用法：.venv\\Scripts\\python.exe tools\\wps_probe\\probe_focused.py
"""
import ctypes
from ctypes import wintypes

ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))

import time  # noqa: E402

import uiautomation as auto  # noqa: E402
import win32gui  # noqa: E402
import win32process  # noqa: E402

user32 = ctypes.windll.user32
imm32 = ctypes.windll.imm32


class GUITHREADINFO(ctypes.Structure):
    _fields_ = [
        ("cbSize", wintypes.DWORD), ("flags", wintypes.DWORD),
        ("hwndActive", wintypes.HWND), ("hwndFocus", wintypes.HWND),
        ("hwndCapture", wintypes.HWND), ("hwndMenuOwner", wintypes.HWND),
        ("hwndMoveSize", wintypes.HWND), ("hwndCaret", wintypes.HWND),
        ("rcCaret", wintypes.RECT),
    ]


def find_frame():
    out = []

    def cb(h, _):
        if win32gui.GetClassName(h) == "OpusApp":
            out.append(h)
        return True

    win32gui.EnumWindows(cb, out)
    return out[0]


def main():
    prev = win32gui.GetForegroundWindow()
    print(f"原前台: 0x{prev:X} {win32gui.GetClassName(prev)!r} {win32gui.GetWindowText(prev)[:30]!r}")
    frame = find_frame()
    win32gui.ShowWindow(frame, 9)  # SW_RESTORE
    try:
        win32gui.SetForegroundWindow(frame)
    except Exception as e:
        print("SetForegroundWindow !!", e)
    time.sleep(0.8)
    fg = win32gui.GetForegroundWindow()
    print(f"现前台: 0x{fg:X} {win32gui.GetClassName(fg)!r}  == WPS? {fg == frame}")

    tid, pid = win32process.GetWindowThreadProcessId(frame)
    gi = GUITHREADINFO()
    gi.cbSize = ctypes.sizeof(GUITHREADINFO)
    ok = user32.GetGUIThreadInfo(tid, ctypes.byref(gi))
    print(f"\nGetGUIThreadInfo(tid={tid}) ret={ok}")
    print(f"  hwndActive=0x{gi.hwndActive or 0:X} class={win32gui.GetClassName(gi.hwndActive) if gi.hwndActive else '-'!r}")
    print(f"  hwndFocus =0x{gi.hwndFocus or 0:X} class={win32gui.GetClassName(gi.hwndFocus) if gi.hwndFocus else '-'!r}")
    print(f"  hwndCaret =0x{gi.hwndCaret or 0:X} rcCaret=({gi.rcCaret.left},{gi.rcCaret.top},{gi.rcCaret.right},{gi.rcCaret.bottom})")

    print("\nUIA 焦点元素：")
    try:
        el = auto.GetFocusedControl()
        print(f"  {el.ControlTypeName} class={el.ClassName!r} name={el.Name[:30]!r} hwnd=0x{el.NativeWindowHandle:X}")
        print(f"  TextPattern={el.GetPattern(auto.PatternId.TextPattern)}")
        print(f"  ValuePattern={el.GetPattern(auto.PatternId.ValuePattern)}")
        print(f"  BoundingRect={el.BoundingRectangle}")
    except Exception as e:
        print("  !!", repr(e))

    print("\nIMM：")
    hwnd_focus = gi.hwndFocus or frame
    print(f"  ImmGetContext(0x{hwnd_focus:X}) = 0x{imm32.ImmGetContext(wintypes.HWND(hwnd_focus)) or 0:X}")
    ime = imm32.ImmGetDefaultIMEWnd(wintypes.HWND(hwnd_focus))
    print(f"  ImmGetDefaultIMEWnd = 0x{ime or 0:X}")
    if ime:
        r = ctypes.c_size_t()
        for name, code in (("OPENSTATUS", 5), ("CONVERSIONMODE", 1)):
            ok = user32.SendMessageTimeoutW(wintypes.HWND(ime), 0x283, code, 0, 2, 400, ctypes.byref(r))
            print(f"  IMC_GET{name}: ret={ok} val={r.value}")

    print("\n恢复原前台…")
    try:
        win32gui.SetForegroundWindow(prev)
    except Exception as e:
        print("  恢复失败:", e)


if __name__ == "__main__":
    main()
