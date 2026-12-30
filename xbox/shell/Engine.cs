using System;
using System.Runtime.InteropServices;
using System.Text;

namespace GyroflowXbox
{
    /// <summary>
    /// P/Invoke boundary to GyroflowEngine.dll (a C++ UWP DLL linking the Rust xbox-ffi staticlib).
    /// </summary>
    internal static class Engine
    {
        private const string DllName = "GyroflowEngine.dll";

        [DllImport(DllName, EntryPoint = "gf_engine_version", CallingConvention = CallingConvention.Cdecl)]
        private static extern IntPtr GetVersionPtr();

        [DllImport(DllName, EntryPoint = "gf_engine_init", CallingConvention = CallingConvention.Cdecl)]
        private static extern int InitNative([In] byte[] dataDirUtf8, UIntPtr length);

        [DllImport(DllName, EntryPoint = "gf_engine_run_self_test", CallingConvention = CallingConvention.Cdecl)]
        private static extern int RunSelfTestNative();

        [DllImport(DllName, EntryPoint = "gf_engine_get_log", CallingConvention = CallingConvention.Cdecl)]
        private static extern int GetLogNative([Out] byte[] buffer, UIntPtr capacity);

        [DllImport(DllName, EntryPoint = "gf_engine_get_log", CallingConvention = CallingConvention.Cdecl)]
        private static extern int GetLogSizeNative(IntPtr buffer, UIntPtr capacity);

        [DllImport(DllName, EntryPoint = "gf_engine_clear_log", CallingConvention = CallingConvention.Cdecl)]
        private static extern void ClearLogNative();

        public static string Version
        {
            get
            {
                try
                {
                    IntPtr ptr = GetVersionPtr();
                    return ptr == IntPtr.Zero ? "(null)" : (Marshal.PtrToStringAnsi(ptr) ?? "");
                }
                catch (Exception ex)
                {
                    return "(engine not loaded: " + ex.Message + ")";
                }
            }
        }

        public static int Init(string dataDir)
        {
            byte[] bytes = Encoding.UTF8.GetBytes(dataDir);
            return InitNative(bytes, new UIntPtr((ulong)(uint)bytes.Length));
        }

        public static int RunSelfTest()
        {
            return RunSelfTestNative();
        }

        public static string GetLog()
        {
            int size = GetLogSizeNative(IntPtr.Zero, UIntPtr.Zero);
            if (size <= 0)
            {
                return "";
            }
            byte[] buffer = new byte[size + 1];
            int written = GetLogNative(buffer, new UIntPtr((ulong)(uint)buffer.Length));
            if (written <= 0)
            {
                return "";
            }
            return Encoding.UTF8.GetString(buffer, 0, Math.Min(written, buffer.Length));
        }

        public static void ClearLog()
        {
            ClearLogNative();
        }
    }
}
