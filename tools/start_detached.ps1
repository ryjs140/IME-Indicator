# 启动 IME-Indicator 并脱离当前进程 Job。
#
# 背景：从 Agent/豆包工作区 shell 里直接 Start-Process 启动的进程会继承该会话的
# Job；会话结束或 Job 被终止时，主进程和看门狗会被一起杀掉，表现为“没有崩溃日志、
# 看门狗也没有退出码”。CREATE_BREAKAWAY_FROM_JOB 可让新进程脱离（当前 Job 已允许
# breakaway，标志 0x800）。
#
# 用法：
#   pwsh -File tools\start_detached.ps1
#   pwsh -File tools\start_detached.ps1 -Exe D:\...\IME-Indicator.exe

param(
    [string]$Exe = (Join-Path $PSScriptRoot '..\dist\0.12.0\IME-Indicator.exe'),
    [string]$WorkingDirectory = ''
)

$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path -LiteralPath $Exe).Path
if (-not $WorkingDirectory) {
    $WorkingDirectory = Split-Path -Parent $Exe
}

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class ImeDetachedLaunch {
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
  public struct STARTUPINFO {
    public uint cb; public string lpReserved; public string lpDesktop; public string lpTitle;
    public uint dwX,dwY,dwXSize,dwYSize,dwXCountChars,dwYCountChars,dwFillAttribute,dwFlags;
    public ushort wShowWindow,cbReserved2; public IntPtr lpReserved2,hStdInput,hStdOutput,hStdError;
  }
  [StructLayout(LayoutKind.Sequential)]
  public struct PROCESS_INFORMATION { public IntPtr hProcess,hThread; public uint dwProcessId,dwThreadId; }
  [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
  public static extern bool CreateProcess(string app, string cmd, IntPtr pa, IntPtr ta, bool inherit,
      uint flags, IntPtr env, string cwd, ref STARTUPINFO si, out PROCESS_INFORMATION pi);
  [DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr h);
  public static uint Run(string exe, string cwd) {
    STARTUPINFO si = new STARTUPINFO();
    si.cb = (uint)Marshal.SizeOf(typeof(STARTUPINFO));
    si.lpDesktop = "winsta0\\default";
    PROCESS_INFORMATION pi;
    uint flags = 0x01000000 | 0x00000200; // CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_PROCESS_GROUP
    if (!CreateProcess(exe, null, IntPtr.Zero, IntPtr.Zero, false, flags, IntPtr.Zero, cwd, ref si, out pi))
      throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
    CloseHandle(pi.hThread); CloseHandle(pi.hProcess);
    return pi.dwProcessId;
  }
}
'@

$started = [ImeDetachedLaunch]::Run($Exe, $WorkingDirectory)
Start-Sleep -Milliseconds 1500
$p = Get-Process -Id $started -ErrorAction SilentlyContinue
if (-not $p) { throw "启动后进程 $started 已退出" }
"started pid=$started name=$($p.ProcessName) exe=$Exe"
