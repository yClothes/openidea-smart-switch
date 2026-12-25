using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

namespace SmartSwitchHelper
{
    internal static class Program
    {
        private const uint WM_IME_CONTROL = 0x0283;
        private static readonly IntPtr IMC_GETCONVERSIONMODE = new IntPtr(0x0001);
        private static readonly IntPtr IMC_SETCONVERSIONMODE = new IntPtr(0x0002);
        private static readonly IntPtr IMC_GETOPENSTATUS = new IntPtr(0x0005);
        private static readonly IntPtr IMC_SETOPENSTATUS = new IntPtr(0x0006);

        private const int IME_CMODE_ALPHANUMERIC = 0x0000;
        private const int IME_CMODE_NATIVE = 0x0001;

        private const int VK_CAPITAL = 0x14;
        private const uint KEYEVENTF_EXTENDEDKEY = 0x0001;
        private const uint KEYEVENTF_KEYUP = 0x0002;
        private const uint PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;

        [DllImport("user32.dll")]
        private static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [DllImport("kernel32.dll")]
        private static extern uint GetCurrentThreadId();

        [DllImport("user32.dll")]
        private static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool fAttach);

        [DllImport("user32.dll")]
        private static extern IntPtr GetFocus();

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr SendMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern short GetKeyState(int nVirtKey);

        [DllImport("user32.dll")]
        private static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);

        [DllImport("imm32.dll")]
        private static extern IntPtr ImmGetDefaultIMEWnd(IntPtr hWnd);

        [DllImport("imm32.dll")]
        private static extern IntPtr ImmGetContext(IntPtr hWnd);

        [DllImport("imm32.dll")]
        private static extern bool ImmReleaseContext(IntPtr hWnd, IntPtr hIMC);

        [DllImport("imm32.dll")]
        private static extern bool ImmGetOpenStatus(IntPtr hIMC);

        [DllImport("imm32.dll")]
        private static extern bool ImmSetOpenStatus(IntPtr hIMC, bool fOpen);

        [DllImport("imm32.dll")]
        private static extern bool ImmGetConversionStatus(IntPtr hIMC, out int lpdwConversion, out int lpdwSentence);

        [DllImport("imm32.dll")]
        private static extern bool ImmSetConversionStatus(IntPtr hIMC, int fdwConversion, int fdwSentence);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr OpenProcess(uint dwDesiredAccess, bool bInheritHandle, uint dwProcessId);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CloseHandle(IntPtr hObject);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool QueryFullProcessImageNameW(IntPtr hProcess, int dwFlags, StringBuilder lpExeName, ref int lpdwSize);

        private static string _hostFilter = "openidea";

        private static string GetProcessExeName(uint pid)
        {
            if (pid == 0) return string.Empty;
            IntPtr hProc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
            if (hProc == IntPtr.Zero) return string.Empty;
            try
            {
                var sb = new StringBuilder(1024);
                int size = sb.Capacity;
                if (!QueryFullProcessImageNameW(hProc, 0, sb, ref size) || size <= 0)
                    return string.Empty;
                return Path.GetFileName(sb.ToString(0, size));
            }
            finally
            {
                CloseHandle(hProc);
            }
        }

        private static bool IsValidHostFilter(string value)
        {
            if (string.IsNullOrEmpty(value) || value == "*" || value.Length > 64)
                return false;
            foreach (char ch in value)
            {
                bool ok = (ch >= 'a' && ch <= 'z')
                    || (ch >= 'A' && ch <= 'Z')
                    || (ch >= '0' && ch <= '9')
                    || ch == '.' || ch == '_' || ch == '-';
                if (!ok) return false;
            }
            return true;
        }

        private static bool EnsureHostForeground(out IntPtr fg, out uint fgThread, out string skipReason)
        {
            fg = GetForegroundWindow();
            fgThread = 0;
            skipReason = null;

            if (fg == IntPtr.Zero)
            {
                skipReason = "SKIP NO_FG";
                return false;
            }

            uint pid;
            fgThread = GetWindowThreadProcessId(fg, out pid);
            if (pid == 0)
            {
                skipReason = "SKIP NO_PID";
                return false;
            }

            string filter = IsValidHostFilter(_hostFilter) ? _hostFilter : "openidea";
            string exe = GetProcessExeName(pid);
            if (exe.IndexOf(filter, StringComparison.OrdinalIgnoreCase) < 0)
            {
                skipReason = "SKIP NOT_HOST " + exe;
                return false;
            }

            return true;
        }

        private static List<IntPtr> GetTargetWindows(IntPtr fg, uint fgThread)
        {
            var list = new List<IntPtr>(2);
            uint curThread = GetCurrentThreadId();
            bool attached = false;
            try
            {
                if (fgThread != 0 && fgThread != curThread)
                    attached = AttachThreadInput(curThread, fgThread, true);
                IntPtr focused = GetFocus();
                if (focused != IntPtr.Zero)
                    list.Add(focused);
            }
            finally
            {
                if (attached)
                    AttachThreadInput(curThread, fgThread, false);
            }
            if (!list.Contains(fg))
                list.Add(fg);
            return list;
        }

        private static bool IsCapsLockOn()
        {
            return (GetKeyState(VK_CAPITAL) & 1) != 0;
        }

        private static void SetCapsLock(bool desired)
        {
            if (IsCapsLockOn() == desired) return;
            keybd_event((byte)VK_CAPITAL, 0x45, KEYEVENTF_EXTENDEDKEY, UIntPtr.Zero);
            keybd_event((byte)VK_CAPITAL, 0x45, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP, UIntPtr.Zero);
        }

        private static string QueryStatus()
        {
            IntPtr fg;
            uint fgThread;
            string skip;
            if (!EnsureHostForeground(out fg, out fgThread, out skip))
                return skip;

            if (IsCapsLockOn())
                return "OK CAPS";

            var windows = GetTargetWindows(fg, fgThread);
            foreach (var hwnd in windows)
            {
                IntPtr himc = ImmGetContext(hwnd);
                if (himc != IntPtr.Zero)
                {
                    try
                    {
                        bool open = ImmGetOpenStatus(himc);
                        int conv, sent;
                        ImmGetConversionStatus(himc, out conv, out sent);
                        return (open || (conv & IME_CMODE_NATIVE) != 0) ? "OK ZH" : "OK EN";
                    }
                    finally
                    {
                        ImmReleaseContext(hwnd, himc);
                    }
                }
            }

            foreach (var hwnd in windows)
            {
                IntPtr imeWnd = ImmGetDefaultIMEWnd(hwnd);
                if (imeWnd != IntPtr.Zero)
                {
                    bool open = SendMessageW(imeWnd, WM_IME_CONTROL, IMC_GETOPENSTATUS, IntPtr.Zero) != IntPtr.Zero;
                    int conv = SendMessageW(imeWnd, WM_IME_CONTROL, IMC_GETCONVERSIONMODE, IntPtr.Zero).ToInt32();
                    return (open || (conv & IME_CMODE_NATIVE) != 0) ? "OK ZH" : "OK EN";
                }
            }

            return "OK EN";
        }

        private static string SwitchTo(string target)
        {
            bool isZh;
            bool wantCaps = false;
            string canonical;
            switch (target.ToUpperInvariant())
            {
                case "EN":
                case "ENGLISH":
                    isZh = false;
                    canonical = "EN";
                    break;
                case "ZH":
                case "CN":
                case "CHINESE":
                case "MOTHER_TONGUE":
                    isZh = true;
                    canonical = "ZH";
                    break;
                case "CAPS":
                case "ENGLISH_CAPS_LOCK":
                    isZh = false;
                    wantCaps = true;
                    canonical = "CAPS";
                    break;
                default:
                    return "ERR UNKNOWN_TARGET " + target;
            }

            IntPtr fg;
            uint fgThread;
            string skip;
            if (!EnsureHostForeground(out fg, out fgThread, out skip))
                return skip;

            SetCapsLock(wantCaps);

            var openVal = new IntPtr(isZh ? 1 : 0);
            int convVal = isZh ? IME_CMODE_NATIVE : IME_CMODE_ALPHANUMERIC;
            var convPtr = new IntPtr(convVal);

            var windows = GetTargetWindows(fg, fgThread);
            foreach (var hwnd in windows)
            {
                // Channel 1: WM_IME_CONTROL on default IME window.
                IntPtr imeWnd = ImmGetDefaultIMEWnd(hwnd);
                if (imeWnd != IntPtr.Zero)
                {
                    SendMessageW(imeWnd, WM_IME_CONTROL, IMC_SETOPENSTATUS, openVal);
                    SendMessageW(imeWnd, WM_IME_CONTROL, IMC_SETCONVERSIONMODE, convPtr);
                }

                // Channel 2: Direct HIMC context control.
                IntPtr himc = ImmGetContext(hwnd);
                if (himc != IntPtr.Zero)
                {
                    try
                    {
                        ImmSetOpenStatus(himc, isZh);
                        ImmSetConversionStatus(himc, convVal, 0);
                    }
                    finally
                    {
                        ImmReleaseContext(hwnd, himc);
                    }
                }
            }

            return "OK " + canonical;
        }

        private static string HandleLine(string line, out bool quit)
        {
            quit = false;
            if (line == null) return string.Empty;
            string trimmed = line.Trim();
            if (trimmed.Length == 0) return string.Empty;

            int sp = trimmed.IndexOfAny(new[] { ' ', '\t' });
            string cmd = (sp < 0 ? trimmed : trimmed.Substring(0, sp)).ToUpperInvariant();
            string arg = sp < 0 ? string.Empty : trimmed.Substring(sp + 1).Trim();

            switch (cmd)
            {
                case "PING":
                    return "OK PONG";
                case "STATUS":
                    return QueryStatus();
                case "SWITCH":
                    return SwitchTo(arg);
                case "SET_HOST":
                    if (!IsValidHostFilter(arg)) return "ERR INVALID_HOST";
                    _hostFilter = arg;
                    return "OK HOST " + _hostFilter;
                case "QUIT":
                case "EXIT":
                    quit = true;
                    return "OK BYE";
                default:
                    return "ERR UNKNOWN_CMD " + cmd;
            }
        }

        private static void Main(string[] args)
        {
            var positional = new List<string>();
            for (int i = 0; i < args.Length; i++)
            {
                if (args[i] == "--host" && i + 1 < args.Length)
                {
                    string candidate = args[++i];
                    if (IsValidHostFilter(candidate))
                        _hostFilter = candidate;
                    continue;
                }
                positional.Add(args[i]);
            }

            if (positional.Count > 0)
            {
                bool unused;
                Console.WriteLine(HandleLine(string.Join(" ", positional), out unused));
                return;
            }

            string line;
            while ((line = Console.ReadLine()) != null)
            {
                bool quit;
                string resp = HandleLine(line, out quit);
                if (resp.Length > 0)
                {
                    Console.WriteLine(resp);
                    Console.Out.Flush();
                }
                if (quit) break;
            }
        }
    }
}
