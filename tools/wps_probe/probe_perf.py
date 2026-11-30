# -*- coding: utf-8 -*-
"""WPS COM 调用开销测量（决定轮询节奏与缓存策略）

测：GetActiveObject / ActiveDocument / ActiveWindow / Selection / Range / GetPoint
各 200 次的单次耗时（μs）。同进程内的 Python 调用开销也计入，量级参考即可。

用法：.venv\\Scripts\\python.exe tools\\wps_probe\\probe_perf.py
"""
import time

import comtypes.client as cc


def bench(label, fn, n=200):
    # 预热
    for _ in range(5):
        fn()
    t0 = time.perf_counter()
    for _ in range(n):
        fn()
    dt = (time.perf_counter() - t0) / n * 1e6
    print(f"  {label:28s} {dt:8.1f} μs/次")
    return dt


def main():
    app = cc.GetActiveObject("KWPS.Application")
    doc = app.ActiveDocument
    win = doc.ActiveWindow
    sel = win.Selection
    rng = sel.Range
    print("单次耗时：")
    bench("ActiveDocument", lambda: app.ActiveDocument)
    bench("doc.ActiveWindow", lambda: doc.ActiveWindow)
    bench("win.Selection", lambda: win.Selection)
    bench("sel.Range", lambda: sel.Range)
    bench("win.GetPoint(range)", lambda: win.GetPoint(rng))
    bench("Range.Start", lambda: rng.Start)
    bench("GetActiveObject(CLSID)", lambda: cc.GetActiveObject("KWPS.Application"))

    print("\n一次完整取位（Range + GetPoint + Start/End）:")
    def full():
        s = win.Selection.Range
        s.Start, s.End
        return win.GetPoint(s)
    bench("full", full, 100)


if __name__ == "__main__":
    main()
