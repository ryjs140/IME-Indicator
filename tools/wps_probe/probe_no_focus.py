# -*- coding: utf-8 -*-
"""WPS 各通道取证（不依赖前台焦点）

WPS 在前台时 GetGUIThreadInfo 才有 hwndFocus，这里改为直接对文档窗口
（类名 _WwB，是 OpusApp 的子窗口）查：MSAA OBJID_CARET、UIA 子树里的
TextPattern、IMM，以及 COM GetPoint 的坐标落点，用于判断哪条路能拿到真插入符。

用法：.venv\\Scripts\\python.exe tools\\wps_probe\\probe_no_focus.py
"""
import ctypes
from ctypes import wintypes

ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))

import comtypes  # noqa: E402
import comtypes.client as cc  # noqa: E402
import uiautomation as auto  # noqa: E402
import win32gui  # noqa: E402
import win32process  # noqa: E402

user32 = ctypes.windll.user32
imm32 = ctypes.windll.imm32
oleacc = ctypes.windll.oleacc
OBJID_CARET = 0xFFFFFFF8


def find_wps():
    frames = []

    def cb(hwnd, _):
        if win32gui.GetClassName(hwnd) == "OpusApp":
            frames.append(hwnd)
        return True

    win32gui.EnumWindows(cb, frames)
    docs = []

    def ccb(hwnd, _):
        cls = win32gui.GetClassName(hwnd)
        if cls in ("_WwB", "_WwG"):
            docs.append((cls, hwnd))
        return True

    for f in frames:
        win32gui.EnumChildWindows(f, ccb, None)
    return frames, docs


def msaa_caret(hwnd):
    iid = comtypes.GUID("{618736E0-3C3D-11CF-810C-00AA00389B71}")
    p = ctypes.POINTER(comtypes.IUnknown)()
    hr = oleacc.AccessibleObjectFromWindow(wintypes.HWND(hwnd), wintypes.DWORD(OBJID_CARET),
                                           ctypes.byref(iid), ctypes.byref(p))
    print(f"    AccessibleObjectFromWindow hr=0x{hr & 0xFFFFFFFF:08X} ptr={bool(p)}")
    if not p:
        return
    try:
        from comtypes.gen.Accessibility import IAccessible
        acc = p.QueryInterface(IAccessible)
        print(f"    QI(IAccessible) ok name={acc.accName(0)!r}")
        print(f"    accLocation -> {acc.accLocation(0, 0, 0, 0, comtypes.automation.VARIANT(0))}")
        st = acc.accState(comtypes.automation.VARIANT(0))
        print(f"    accState -> 0x{int(st) & 0xFFFFFFFF:08X} (INVISIBLE=0x8000)")
    except Exception as e:
        print(f"    IAccessible 调用失败: {e!r}")


def uia_scan(hwnd, max_nodes=600):
    el = auto.ControlFromHandle(hwnd)
    if not el:
        print("    ControlFromHandle 返回空")
        return
    print(f"    root: {el.ControlTypeName} class={el.ClassName!r} name={el.Name!r}")
    found = []
    n = 0
    stack = [el]
    types = {}
    while stack and n < max_nodes:
        cur = stack.pop()
        n += 1
        try:
            types[cur.ControlTypeName] = types.get(cur.ControlTypeName, 0) + 1
        except Exception:
            pass
        try:
            if cur.GetPattern(auto.PatternId.TextPattern):
                found.append((cur.ControlTypeName, cur.ClassName, cur.Name[:16]))
        except Exception:
            pass
        try:
            stack.extend(cur.GetChildren())
        except Exception:
            pass
    print(f"    遍历 {n} 节点，类型分布={types}")
    print(f"    支持 TextPattern 的节点数={len(found)}")
    for t in found[:5]:
        print("      ", t)


def main():
    frames, docs = find_wps()
    print("OpusApp:", [(hex(h), win32gui.GetWindowRect(h)) for h in frames])
    print("文档子窗口:", [(c, hex(h), win32gui.GetWindowRect(h)) for c, h in docs])
    if not docs:
        print("找不到 _WwB/_WwG")
        return
    hwnd_doc = next((h for c, h in docs if c == "_WwB"), docs[0][1])

    print("\n== 1. MSAA OBJID_CARET（文档窗口）==")
    msaa_caret(hwnd_doc)

    print("\n== 2. UIA 子树 ==")
    uia_scan(hwnd_doc)

    print("\n== 3. IMM ==")
    himc = imm32.ImmGetContext(wintypes.HWND(hwnd_doc))
    print(f"  ImmGetContext = 0x{himc or 0:X}")
    ime = imm32.ImmGetDefaultIMEWnd(wintypes.HWND(hwnd_doc))
    print(f"  ImmGetDefaultIMEWnd = 0x{ime or 0:X}")
    if ime:
        r = ctypes.c_size_t()
        for name, code in (("OPENSTATUS", 5), ("CONVERSIONMODE", 1)):
            ok = user32.SendMessageTimeoutW(wintypes.HWND(ime), 0x283, code, 0, 2, 400, ctypes.byref(r))
            print(f"  IMC_GET{name}: ret={ok} val={r.value}")

    print("\n== 4. COM GetPoint 与窗口矩形对照 ==")
    try:
        app = cc.GetActiveObject("KWPS.Application")
        d = app.ActiveDocument
        win = d.ActiveWindow
        print(f"  doc={d.Name!r} zoom={win.View.Zoom.Percentage}% win.hwnd=0x{win.Hwnd:X}")
        print(f"  _WwB rect={win32gui.GetWindowRect(hwnd_doc)}")
        for label, rng in (("doc.Range(0,0)", d.Range(0, 0)), ("Selection.Range", win.Selection.Range)):
            try:
                print(f"  {label} GetPoint={win.GetPoint(rng)}")
            except Exception as e:
                print(f"  {label} !! {e!r}")
    except Exception as e:
        print(f"  COM !! {e!r}")


if __name__ == "__main__":
    try:
        cm = cc.GetModule("oleacc.dll")
        print("oleacc typelib ->", cm)
    except Exception as e:
        print("GetModule(oleacc) !!", repr(e))
    main()
