# -*- coding: utf-8 -*-
"""WPS 文本插入符通道：坐标标定 + 跟随实测

回答三个问题：
1. GetPoint 的返回值是不是「屏幕物理像素」；
2. 折叠 Range 在多行（软换行）段落里是否给整段框；
3. 1 字符 Range 是否能给出当前行/当前字的紧框。

前置：用 wps.exe 打开一个测试 docx（真实用户态窗口），不要用 COM 新建隐藏实例。
用法：.venv\\Scripts\\python.exe tools\\wps_probe\\probe_caret_follow.py
"""
import ctypes
import time

import comtypes.client as cc
import uiautomation as auto
import win32con
import win32gui
import win32process

user32 = ctypes.windll.user32
user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))  # PMv2，读到的窗口矩形才是物理像素


def find_doc_window():
    out = []

    def cb(hwnd, _):
        if win32gui.GetClassName(hwnd) == "OpusApp" and win32gui.IsWindowVisible(hwnd):
            out.append(hwnd)
        return True

    win32gui.EnumWindows(cb, out)
    return out


def rect(h):
    return win32gui.GetWindowRect(h)


def show(label, win, rng):
    try:
        l, t, w, h = win.GetPoint(rng)
    except Exception as e:
        print(f"  {label}: GetPoint !! {e!r}")
        return None
    print(f"  {label}: L={l} T={t} W={w} H={h}")
    return (l, t, w, h)


def main():
    frames = find_doc_window()
    print("OpusApp:", [(hex(h), rect(h), win32gui.GetWindowText(h)) for h in frames])
    frame = frames[0]
    pid = win32process.GetWindowThreadProcessId(frame)[1]
    print(f"frame pid={pid}")

    auto.SetForegroundWindow(frame)
    time.sleep(0.4)

    app = cc.GetActiveObject("KWPS.Application")
    doc = app.ActiveDocument
    win = doc.ActiveWindow
    print(f"doc={doc.Name!r} win.Hwnd=0x{win.Hwnd:X} zoom={win.View.Zoom.Percentage}%")

    doc_hwnd = win.Hwnd
    print("doc hwnd class:", win32gui.GetClassName(doc_hwnd), "rect:", rect(doc_hwnd),
          "client origin:", win32gui.ClientToScreen(doc_hwnd, (0, 0)),
          "client size:", win32gui.GetClientRect(doc_hwnd))

    print("\n== 1. 点->像素映射（PointsToScreenPixelsX/Y）==")
    for v in (0, 100):
        try:
            print(f"  X({v})={win.PointsToScreenPixelsX(v)}  Y({v})={win.PointsToScreenPixelsY(v)}")
        except Exception as e:
            print(f"  PTS({v}) !! {e!r}")

    print("\n== 2. 折叠 Range 的 GetPoint（逐段）==")
    sel = win.Selection
    paras = doc.Paragraphs
    print(f"  段落数={paras.Count}")
    for i in range(1, paras.Count + 1):
        p = paras(i)
        r = p.Range
        sel.SetRange(r.Start, r.Start)
        time.sleep(0.15)
        print(f"  段{i}: range=[{r.Start},{r.End}) text={r.Text[:24]!r}")
        show("    折叠Range", win, win.Selection.Range)
        try:
            one = doc.Range(r.Start, min(r.Start + 1, r.End))
            show("    1字符Range", win, one)
        except Exception as e:
            print("    1字符 !!", repr(e))

    print("\n== 3. 软换行段落内逐行（用 Down 键移动，观察是否整段框）==")
    long_idx = 3
    p = paras(long_idx)
    sel.SetRange(p.Range.Start, p.Range.Start)
    time.sleep(0.2)
    for i in range(6):
        got = show(f"  行{i} 折叠", win, win.Selection.Range)
        try:
            s = win.Selection.Range.Start
            one = doc.Range(s, min(s + 1, doc.Content.End))
            show(f"  行{i} 1字符", win, one)
        except Exception as e:
            print("   1字符 !!", repr(e))
        auto.SendKeys("{Down}")
        time.sleep(0.2)

    print("\n== 4. 打字跟随（ASCII，写入测试文档，不保存）==")
    sel.SetRange(0, 0)
    time.sleep(0.1)
    before = show("  打字前", win, win.Selection.Range)
    auto.SendKeys("ABCD")
    time.sleep(0.3)
    after = show("  打字后", win, win.Selection.Range)
    print(f"  Selection.Start={win.Selection.Range.Start}（应为 4）")
    if before and after:
        print(f"  位移 dx={after[0]-before[0]}px（4 个西文字符宽度的量级）")

    print("\n== 5. 方向键 / 行尾 / 换行 ==")
    for key in ("{Left}", "{Left}", "{Home}", "{End}", "{Enter}"):
        auto.SendKeys(key)
        time.sleep(0.2)
        show(f"  按 {key} 后", win, win.Selection.Range)
    print(f"  最终 Selection.Start={win.Selection.Range.Start}")


if __name__ == "__main__":
    main()
