// WangEmbed.cs — C# P/Invoke wrapper for the wang-embed C ABI.
//
// Target: .NET 6+ / Unity 2021+ (both C# 9-compatible). No third-party
// dependencies. The native library is produced by:
//
//     cargo build -p wang-embed --release
//
// Outputs per platform:
//   Windows  x86_64 / ARM64 : wang_embed.dll
//   Linux    x86_64 / ARM64  : libwang_embed.so
//   macOS    arm64 / x86_64 : libwang_embed.dylib (staticlib libwang_embed.a also built)
//
// Keep this file in sync with examples/embed/wang_embed.h and
// crates/wang-embed/src/abi.rs.

using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

namespace WangEmbed
{
    public enum WangStatus : int
    {
        Ok = 0,
        Null = 1,
        Invalid = 2,
        Compile = 3,
        Runtime = 4,
        NoFunction = 5,
        UnsupportedValue = 6,
        Blocking = 7,
        Unknown = 8,
        StaleHandle = 9,
        AbiMismatch = 10,
    }

    public enum WangValueKind : int
    {
        Void = 0,
        Bool = 1,
        Int = 2,
        UInt = 3,
        Float = 4,
        Str = 5,
        Array = 6,
        Obj = 7,
        Unsupported = 8,
        Handle = 9,
    }

    /// Opaque host-side reference to an engine-owned container or instance.
    public readonly struct WangValueHandle
    {
        public ulong Id { get; }
        public WangValueHandle(ulong id) => Id = id;
        public static implicit operator ulong(WangValueHandle h) => h.Id;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct WangValue
    {
        public int Kind;
        public long I;
        public ulong U;
        public double F;
        public IntPtr S;
        public nuint SLen;

        public static WangValue Void => new WangValue { Kind = (int)WangValueKind.Void };
        public static WangValue FromInt(long v) =>
            new WangValue { Kind = (int)WangValueKind.Int, I = v };
        public static WangValue FromUInt(ulong v) =>
            new WangValue { Kind = (int)WangValueKind.UInt, U = v };
        public static WangValue FromFloat(double v) =>
            new WangValue { Kind = (int)WangValueKind.Float, F = v };
        public static WangValue FromBool(bool v) =>
            new WangValue { Kind = (int)WangValueKind.Bool, I = v ? 1 : 0 };

        // Input strings: the native side copies the bytes during the call, but
        // the unmanaged pointer must stay valid until the call returns. Free
        // the slot with FreeStrInput after the call.
        public static WangValue FromStr(string? v)
        {
            if (v == null) return Void;
            var bytes = System.Text.Encoding.UTF8.GetBytes(v);
            var ptr = Marshal.AllocHGlobal(checked(bytes.Length + 1));
            Marshal.Copy(bytes, 0, ptr, bytes.Length);
            Marshal.WriteByte(ptr, bytes.Length, 0);
            return new WangValue
            {
                Kind = (int)WangValueKind.Str,
                S = ptr,
                SLen = (nuint)bytes.Length,
            };
        }

        public static void FreeStrInput(ref WangValue value)
        {
            if (value.S == IntPtr.Zero) return;
            Marshal.FreeHGlobal(value.S);
            value.S = IntPtr.Zero;
            value.SLen = 0;
        }

        public long AsInt => I;

        public string? AsString()
        {
            if (Kind != (int)WangValueKind.Str || S == IntPtr.Zero) return null;
            var len = (int)SLen;
            var bytes = new byte[len];
            Marshal.Copy(S, bytes, 0, len);
            return System.Text.Encoding.UTF8.GetString(bytes);
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct WangError
    {
        public int Code;
        public IntPtr Module;
        public nuint ModuleLen;
        public IntPtr Path;
        public nuint PathLen;
        public IntPtr Message;
        public nuint MessageLen;
    }

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    public delegate int WangHostFnDelegate(
        IntPtr user, IntPtr args, nuint argc, IntPtr outValue);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    public delegate void WangErrorCbDelegate(IntPtr user, IntPtr error);

    [StructLayout(LayoutKind.Sequential)]
    public struct WangConfig
    {
        public IntPtr SandboxRoot;
        public nuint SandboxRootLen;
        public IntPtr AllowedModules;
        public nuint AllowedCount;
        public IntPtr AllowedPaths;
        public nuint AllowedPathCount;
        public int AllowFfi;
        public int AllowNativePointer;
        public int SingleThread;
        public WangErrorCbDelegate ErrorCb;
        public IntPtr ErrorUser;
    }

    internal static class Native
    {
        // Unity resolves the platform-specific library by plugin settings;
        // on desktop Mono/IL2CPP the base name without prefix/suffix works.
        private const string Lib = "wang_embed";

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern uint wang_embed_abi_version();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_init_checked(
            uint expectedAbi, nuint configSize, nuint valueSize, nuint errorSize,
            ref WangConfig cfg, ref IntPtr engine);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void wang_embed_shutdown(IntPtr engine);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_eval(
            IntPtr engine, IntPtr src, nuint srcLen, ref WangValue outValue);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_load_bytecode(IntPtr engine, IntPtr buf, nuint len);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_call(
            IntPtr engine,
            IntPtr module, nuint moduleLen,
            IntPtr func, nuint funcLen,
            IntPtr args, nuint argc,
            ref WangValue outValue);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_register_host_fn(
            IntPtr engine, IntPtr name, nuint nameLen,
            WangHostFnDelegate fn, IntPtr user);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_hot_reload(IntPtr engine, IntPtr buf, nuint len);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void wang_embed_set_error_cb(
            IntPtr engine, WangErrorCbDelegate? cb, IntPtr user);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_record_export(
            IntPtr engine, IntPtr module, nuint moduleLen, IntPtr global, nuint globalLen,
            IntPtr output, nuint capacity, ref nuint needed);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_record_import(
            IntPtr engine, IntPtr schema, nuint schemaLen, IntPtr input, nuint len, ref ulong handle);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_new_list(IntPtr engine, out ulong handle);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_new_map(IntPtr engine, out ulong handle);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_new_obj(
            IntPtr engine, IntPtr name, nuint nameLen, out ulong handle);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_kind(IntPtr engine, ulong handle);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_len(IntPtr engine, ulong handle, out nuint len);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_get_index(
            IntPtr engine, ulong handle, nuint index, ref WangValue outValue);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_get_key(
            IntPtr engine, ulong handle, IntPtr key, nuint keyLen, ref WangValue outValue);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_retain_index(
            IntPtr engine, ulong parent, nuint index, ref ulong child);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_retain_key(
            IntPtr engine, ulong parent, IntPtr key, nuint keyLen, ref ulong child);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_set_index(
            IntPtr engine, ulong handle, nuint index, ref WangValue item);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_set_key(
            IntPtr engine, ulong handle, IntPtr key, nuint keyLen, ref WangValue item);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_push(
            IntPtr engine, ulong handle, ref WangValue item);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_next(
            IntPtr engine, ulong handle, ref nuint cursor,
            ref WangValue outKey, ref WangValue outVal);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int wang_embed_value_release(IntPtr engine, ulong handle);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong wang_embed_result_handle(IntPtr engine);
    }

    // Reserve storage before native registration. Publishing a successful
    // binding must not need another dictionary insertion or allocation.
    internal sealed class CallbackRoots
    {
        internal sealed class Slot
        {
            internal readonly string Name;
            internal WangHostFnDelegate? Current;
            internal Slot(string name) => Name = name;
        }

        private readonly Dictionary<string, Slot> _slots = new(StringComparer.Ordinal);

        internal Slot Prepare(string name)
        {
            if (_slots.TryGetValue(name, out var slot)) return slot;
            slot = new Slot(name);
            _slots.Add(name, slot);
            return slot;
        }

        internal void Commit(Slot slot, WangHostFnDelegate next, bool accepted)
        {
            if (accepted) slot.Current = next;
            else if (slot.Current == null) _slots.Remove(slot.Name);
        }

        internal void Clear() => _slots.Clear();
    }

    /// <summary>
    /// One instance, one owner thread. Serialize all calls, including Dispose.
    /// Never reenter this instance from a callback or replace bindings via Handle.
    /// </summary>
    public sealed class WangEngineInstance : IDisposable
    {
        private IntPtr _handle;
        private bool _disposed;
        private bool _nativeFrameActive;

        // This guard belongs to the synchronous managed owner, not the raw
        // C pointer. It does not grant cross-thread access to this engine.
        private readonly struct NativeFrame : IDisposable
        {
            private readonly WangEngineInstance _owner;

            internal NativeFrame(WangEngineInstance owner)
            {
                _owner = owner;
                owner._nativeFrameActive = true;
            }

            internal IntPtr Handle => _owner._handle;

            public void Dispose() => _owner._nativeFrameActive = false;
        }

        private const uint ExpectedAbi = 2;
        private static readonly System.Text.UTF8Encoding NameEncoding = new(false, true);
        private readonly CallbackRoots _callbacks = new();
        private WangErrorCbDelegate? _diagnostic;

        // Every unframed P/Invoke must take its engine through this gate.
        // Frame owners alone can use NativeFrame.Handle during dispatch.
        private IntPtr IdleNativeHandle => _nativeFrameActive
            ? throw new InvalidOperationException("Cannot borrow a Wang engine during its active native frame.")
            : _handle;

        /// Borrowed only when idle. Keep this instance alive; do not shut it down via the pointer.
        public IntPtr Handle => IdleNativeHandle;
        public bool IsValid => _handle != IntPtr.Zero;

        public static uint AbiVersion => Native.wang_embed_abi_version();

        public static WangEngineInstance Create(bool singleThread = false)
        {
            var actual = AbiVersion;
            if (actual != ExpectedAbi)
                throw new InvalidOperationException($"wang-embed ABI mismatch: expected {ExpectedAbi}, got {actual}");

            var engine = new WangEngineInstance();
            var cfg = new WangConfig {
                SingleThread = singleThread ? 1 : 0,
                AllowFfi = 1,
                AllowNativePointer = 1,
            };
            var handle = IntPtr.Zero;
            WangStatus status;
            try
            {
                status = (WangStatus)Native.wang_embed_init_checked(
                    ExpectedAbi, (nuint)Marshal.SizeOf<WangConfig>(), (nuint)Marshal.SizeOf<WangValue>(),
                    (nuint)Marshal.SizeOf<WangError>(), ref cfg, ref handle);
            }
            catch (EntryPointNotFoundException ex)
            {
                throw new InvalidOperationException("wang-embed library lacks the required checked initialization export.", ex);
            }
            if (status == WangStatus.AbiMismatch)
                throw new InvalidOperationException("wang-embed ABI layout mismatch: the library rejected the managed structure sizes.");
            if (status != WangStatus.Ok)
                throw new InvalidOperationException($"wang_embed_init_checked failed: {status} ({(int)status})");
            if (handle == IntPtr.Zero)
                throw new InvalidOperationException("wang_embed_init_checked returned success without an engine");
            engine._handle = handle;
            return engine;
        }

        private WangEngineInstance() { }

        public WangStatus Eval(string source, out WangValue result)
        {
            result = WangValue.Void;
            if (!IsValid) return WangStatus.Null;
            if (_nativeFrameActive) return WangStatus.Blocking;
            using var frame = new NativeFrame(this);
            var bytes = System.Text.Encoding.UTF8.GetBytes(source);
            var ptr = Marshal.AllocHGlobal(bytes.Length);
            try
            {
                Marshal.Copy(bytes, 0, ptr, bytes.Length);
                return (WangStatus)Native.wang_embed_eval(frame.Handle, ptr, (nuint)bytes.Length, ref result);
            }
            finally
            {
                GC.KeepAlive(this);
                Marshal.FreeHGlobal(ptr);
            }
        }

        public WangStatus LoadBytecode(byte[] archive) => LoadArchive(archive, preserveHot: false);

        private WangStatus LoadArchive(byte[] archive, bool preserveHot)
        {
            if (!IsValid) return WangStatus.Null;
            if (_nativeFrameActive) return WangStatus.Blocking;
            using var frame = new NativeFrame(this);
            var ptr = Marshal.AllocHGlobal(archive.Length);
            try
            {
                Marshal.Copy(archive, 0, ptr, archive.Length);
                return (WangStatus)(preserveHot
                    ? Native.wang_embed_hot_reload(frame.Handle, ptr, (nuint)archive.Length)
                    : Native.wang_embed_load_bytecode(frame.Handle, ptr, (nuint)archive.Length));
            }
            finally
            {
                GC.KeepAlive(this);
                Marshal.FreeHGlobal(ptr);
            }
        }

        // Match the existing WNGR1 C boundary, not an archive or hot-reload lifetime.
        private const int MaxRecordNameBytes = 4096;
        private const int MaxRecordBytes = 1_048_576;

        /// Export the current annotated global into a caller-owned portable record.
        /// Keep the engine live and idle for both the size query and the copy.
        public WangStatus ExportRecord(string? module, string global, out byte[] record)
        {
            record = Array.Empty<byte>();
            if (!IsValid) return WangStatus.Null;
            if (_nativeFrameActive) return WangStatus.Blocking;
            using var frame = new NativeFrame(this);
            if (string.IsNullOrEmpty(global) ||
                !TryEncodeRecordName(module ?? string.Empty, out var moduleBytes) ||
                !TryEncodeRecordName(global, out var globalBytes))
                return WangStatus.Invalid;

            GCHandle modulePin = default, globalPin = default, outputPin = default;
            try
            {
                var modulePtr = PinRecordBytes(moduleBytes, ref modulePin);
                var globalPtr = PinRecordBytes(globalBytes, ref globalPin);
                nuint needed = 0;
                var status = (WangStatus)Native.wang_embed_record_export(
                    frame.Handle, modulePtr, (nuint)moduleBytes.Length, globalPtr, (nuint)globalBytes.Length,
                    IntPtr.Zero, 0, ref needed);
                if (status != WangStatus.Ok) return status;
                if (needed == 0 || needed > (nuint)MaxRecordBytes) return WangStatus.Invalid;

                var buffer = new byte[(int)needed];
                var output = PinRecordBytes(buffer, ref outputPin);
                nuint written = 0;
                status = (WangStatus)Native.wang_embed_record_export(
                    frame.Handle, modulePtr, (nuint)moduleBytes.Length, globalPtr, (nuint)globalBytes.Length,
                    output, needed, ref written);
                if (status != WangStatus.Ok) return status;
                if (written != needed) return WangStatus.Invalid;
                record = buffer;
                return WangStatus.Ok;
            }
            finally
            {
                if (outputPin.IsAllocated) outputPin.Free();
                if (globalPin.IsAllocated) globalPin.Free();
                if (modulePin.IsAllocated) modulePin.Free();
                GC.KeepAlive(this);
            }
        }

        /// Import an owned, detached value into this idle engine; release a successful handle.
        /// The supplied bytes must not change during the call. No live global is replaced.
        public WangStatus ImportRecord(string schema, byte[] record, out WangValueHandle detached)
        {
            detached = default;
            if (!IsValid) return WangStatus.Null;
            if (_nativeFrameActive) return WangStatus.Blocking;
            using var frame = new NativeFrame(this);
            if (string.IsNullOrEmpty(schema) || record == null || record.Length == 0 ||
                record.Length > MaxRecordBytes || !TryEncodeRecordName(schema, out var schemaBytes))
                return WangStatus.Invalid;

            GCHandle schemaPin = default, inputPin = default;
            try
            {
                var schemaPtr = PinRecordBytes(schemaBytes, ref schemaPin);
                var input = PinRecordBytes(record, ref inputPin);
                ulong id = 0;
                var status = (WangStatus)Native.wang_embed_record_import(
                    frame.Handle, schemaPtr, (nuint)schemaBytes.Length, input, (nuint)record.Length, ref id);
                if (status != WangStatus.Ok) return status;
                if (id == 0) return WangStatus.Unknown;
                detached = new WangValueHandle(id);
                return WangStatus.Ok;
            }
            finally
            {
                if (inputPin.IsAllocated) inputPin.Free();
                if (schemaPin.IsAllocated) schemaPin.Free();
                GC.KeepAlive(this);
            }
        }

        private static bool TryEncodeRecordName(string name, out byte[] bytes)
        {
            bytes = Array.Empty<byte>();
            if (name.Length > MaxRecordNameBytes) return false;
            try
            {
                if (NameEncoding.GetByteCount(name) > MaxRecordNameBytes) return false;
                bytes = NameEncoding.GetBytes(name);
                return true;
            }
            catch (System.Text.EncoderFallbackException)
            {
                return false;
            }
        }

        private static IntPtr PinRecordBytes(byte[] bytes, ref GCHandle pin)
        {
            if (bytes.Length == 0) return IntPtr.Zero;
            pin = GCHandle.Alloc(bytes, GCHandleType.Pinned);
            return pin.AddrOfPinnedObject();
        }

        public WangStatus Call(string? module, string func, WangValue[] args, out WangValue result)
        {
            result = WangValue.Void;
            if (!IsValid) return WangStatus.Null;
            if (_nativeFrameActive) return WangStatus.Blocking;
            using var frame = new NativeFrame(this);

            IntPtr argsPtr = IntPtr.Zero;
            if (args.Length > 0)
            {
                var size = Marshal.SizeOf<WangValue>();
                argsPtr = Marshal.AllocHGlobal(size * args.Length);
                for (var i = 0; i < args.Length; i++)
                    Marshal.StructureToPtr(args[i], argsPtr + size * i, false);
            }

            var funcBytes = System.Text.Encoding.UTF8.GetBytes(func);
            var funcPtr = Marshal.AllocHGlobal(funcBytes.Length);
            Marshal.Copy(funcBytes, 0, funcPtr, funcBytes.Length);

            IntPtr modulePtr = IntPtr.Zero;
            nuint moduleLen = 0;
            if (!string.IsNullOrEmpty(module))
            {
                var moduleBytes = System.Text.Encoding.UTF8.GetBytes(module);
                modulePtr = Marshal.AllocHGlobal(moduleBytes.Length);
                Marshal.Copy(moduleBytes, 0, modulePtr, moduleBytes.Length);
                moduleLen = (nuint)moduleBytes.Length;
            }

            try
            {
                return (WangStatus)Native.wang_embed_call(
                    frame.Handle, modulePtr, moduleLen,
                    funcPtr, (nuint)funcBytes.Length,
                    argsPtr, (nuint)args.Length, ref result);
            }
            finally
            {
                GC.KeepAlive(this);
                if (argsPtr != IntPtr.Zero) Marshal.FreeHGlobal(argsPtr);
                Marshal.FreeHGlobal(funcPtr);
                if (modulePtr != IntPtr.Zero) Marshal.FreeHGlobal(modulePtr);
            }
        }

        public WangStatus RegisterHostFn(string name, WangHostFnDelegate fn)
        {
            if (!IsValid) return WangStatus.Null;
            if (fn == null || string.IsNullOrEmpty(name) || name.IndexOf('\0') >= 0)
                return WangStatus.Invalid;

            var engine = IdleNativeHandle;
            byte[] nameBytes;
            try { nameBytes = NameEncoding.GetBytes(name); }
            catch (System.Text.EncoderFallbackException) { return WangStatus.Invalid; }

            var namePtr = Marshal.AllocHGlobal(nameBytes.Length);
            try
            {
                Marshal.Copy(nameBytes, 0, namePtr, nameBytes.Length);
                var slot = _callbacks.Prepare(name);
                var previous = slot.Current;
                var status = WangStatus.Unknown;
                try
                {
                    status = (WangStatus)Native.wang_embed_register_host_fn(
                        engine, namePtr, (nuint)nameBytes.Length, fn, IntPtr.Zero);
                    return status;
                }
                finally
                {
                    _callbacks.Commit(slot, fn, status == WangStatus.Ok);
                    GC.KeepAlive(previous);
                    GC.KeepAlive(fn);
                    GC.KeepAlive(this);
                }
            }
            finally
            {
                Marshal.FreeHGlobal(namePtr);
            }
        }

        public WangStatus HotReload(byte[] archive) => LoadArchive(archive, preserveHot: true);

        public void SetErrorCallback(WangErrorCbDelegate? cb)
        {
            if (!IsValid) return;
            var previous = _diagnostic;
            try
            {
                Native.wang_embed_set_error_cb(IdleNativeHandle, cb, IntPtr.Zero);
                _diagnostic = cb;
            }
            finally
            {
                GC.KeepAlive(previous);
                GC.KeepAlive(cb);
                GC.KeepAlive(this);
            }
        }

        // ---- Container / instance value handles ----------------------------

        public WangStatus NewList(out WangValueHandle handle)
        {
            ulong id;
            var status = (WangStatus)Native.wang_embed_value_new_list(IdleNativeHandle, out id);
            handle = new WangValueHandle(id);
            return status;
        }

        public WangStatus NewMap(out WangValueHandle handle)
        {
            ulong id;
            var status = (WangStatus)Native.wang_embed_value_new_map(IdleNativeHandle, out id);
            handle = new WangValueHandle(id);
            return status;
        }

        public WangStatus NewObj(string? className, out WangValueHandle handle)
        {
            ulong id;
            IntPtr namePtr = IntPtr.Zero;
            nuint nameLen = 0;
            if (!string.IsNullOrEmpty(className))
            {
                var bytes = System.Text.Encoding.UTF8.GetBytes(className);
                namePtr = Marshal.AllocHGlobal(bytes.Length);
                Marshal.Copy(bytes, 0, namePtr, bytes.Length);
                nameLen = (nuint)bytes.Length;
            }
            try
            {
                var status = (WangStatus)Native.wang_embed_value_new_obj(IdleNativeHandle, namePtr, nameLen, out id);
                handle = new WangValueHandle(id);
                return status;
            }
            finally
            {
                if (namePtr != IntPtr.Zero) Marshal.FreeHGlobal(namePtr);
            }
        }

        public int ValueKind(WangValueHandle handle) =>
            Native.wang_embed_value_kind(IdleNativeHandle, handle.Id);

        public WangStatus ValueLen(WangValueHandle handle, out long len)
        {
            nuint raw;
            var status = (WangStatus)Native.wang_embed_value_len(IdleNativeHandle, handle.Id, out raw);
            len = (long)raw;
            return status;
        }

        public WangStatus GetIndex(WangValueHandle handle, long index, out WangValue value)
        {
            value = WangValue.Void;
            return (WangStatus)Native.wang_embed_value_get_index(
                IdleNativeHandle, handle.Id, (nuint)index, ref value);
        }

        public WangStatus GetKey(WangValueHandle handle, string key, out WangValue value)
        {
            value = WangValue.Void;
            var bytes = System.Text.Encoding.UTF8.GetBytes(key);
            var ptr = Marshal.AllocHGlobal(bytes.Length);
            try
            {
                Marshal.Copy(bytes, 0, ptr, bytes.Length);
                return (WangStatus)Native.wang_embed_value_get_key(
                    IdleNativeHandle, handle.Id, ptr, (nuint)bytes.Length, ref value);
            }
            finally { Marshal.FreeHGlobal(ptr); }
        }

        /// Retain the indexed child as a new owned token. Release it on this engine.
        public WangStatus RetainIndex(WangValueHandle parent, long index, out WangValueHandle child)
        {
            child = default;
            if (!IsValid) return WangStatus.Null;
            if (index < 0 || (UIntPtr.Size == 4 && index > uint.MaxValue)) return WangStatus.Invalid;

            ulong id = 0;
            try
            {
                var status = (WangStatus)Native.wang_embed_value_retain_index(
                    IdleNativeHandle, parent.Id, (nuint)index, ref id);
                return CompleteRetain(status, id, out child);
            }
            finally
            {
                GC.KeepAlive(this);
            }
        }

        /// Retain the keyed child as a new owned token. Release it on this engine.
        public WangStatus RetainKey(WangValueHandle parent, string key, out WangValueHandle child)
        {
            child = default;
            if (!IsValid) return WangStatus.Null;
            if (key == null) return WangStatus.Invalid;

            byte[] bytes;
            try { bytes = NameEncoding.GetBytes(key); }
            catch (System.Text.EncoderFallbackException) { return WangStatus.Invalid; }

            ulong id = 0;
            IntPtr ptr = IntPtr.Zero;
            try
            {
                // NULL + 0 denotes the empty key. A nonempty span uses its full
                // UTF-8 byte count, including any embedded zero bytes.
                if (bytes.Length != 0)
                {
                    ptr = Marshal.AllocHGlobal(bytes.Length);
                    Marshal.Copy(bytes, 0, ptr, bytes.Length);
                }
                var status = (WangStatus)Native.wang_embed_value_retain_key(
                    IdleNativeHandle, parent.Id, ptr, (nuint)bytes.Length, ref id);
                return CompleteRetain(status, id, out child);
            }
            finally
            {
                GC.KeepAlive(this);
                if (ptr != IntPtr.Zero) Marshal.FreeHGlobal(ptr);
            }
        }

        private static WangStatus CompleteRetain(WangStatus status, ulong id, out WangValueHandle child)
        {
            child = default;
            if (status != WangStatus.Ok) return status;
            if (id == 0) return WangStatus.Unknown;
            child = new WangValueHandle(id);
            return WangStatus.Ok;
        }

        public WangStatus SetIndex(WangValueHandle handle, long index, WangValue item) =>
            (WangStatus)Native.wang_embed_value_set_index(IdleNativeHandle, handle.Id, (nuint)index, ref item);

        public WangStatus SetKey(WangValueHandle handle, string key, WangValue item)
        {
            var bytes = System.Text.Encoding.UTF8.GetBytes(key);
            var ptr = Marshal.AllocHGlobal(bytes.Length);
            try
            {
                Marshal.Copy(bytes, 0, ptr, bytes.Length);
                return (WangStatus)Native.wang_embed_value_set_key(
                    IdleNativeHandle, handle.Id, ptr, (nuint)bytes.Length, ref item);
            }
            finally { Marshal.FreeHGlobal(ptr); }
        }

        public WangStatus Push(WangValueHandle handle, WangValue item) =>
            (WangStatus)Native.wang_embed_value_push(IdleNativeHandle, handle.Id, ref item);

        public WangStatus Next(WangValueHandle handle, ref long cursor,
                               out WangValue key, out WangValue value)
        {
            key = WangValue.Void;
            value = WangValue.Void;
            nuint c = (nuint)cursor;
            var status = (WangStatus)Native.wang_embed_value_next(
                IdleNativeHandle, handle.Id, ref c, ref key, ref value);
            cursor = (long)c;
            return status;
        }

        public WangStatus Release(WangValueHandle handle) =>
            (WangStatus)Native.wang_embed_value_release(IdleNativeHandle, handle.Id);

        /// Handle of the most recent container / object result; 0 when none.
        public ulong ResultHandle => Native.wang_embed_result_handle(IdleNativeHandle);

        /// Retire the owned engine only after its active native frame returns.
        /// Returns false without changing state when called from such a frame.
        public bool TryDispose()
        {
            if (_disposed) return true;
            if (_nativeFrameActive) return false;
            var handle = IdleNativeHandle;
            if (handle != IntPtr.Zero)
            {
                try { Native.wang_embed_shutdown(handle); }
                finally { GC.KeepAlive(this); }
                _handle = IntPtr.Zero;
            }
            // Native shutdown has returned; no registered callback remains.
            _callbacks.Clear();
            _diagnostic = null;
            _disposed = true;
            return true;
        }

        public void Dispose()
        {
            if (!TryDispose())
                throw new InvalidOperationException("Cannot dispose a Wang engine during its active native frame.");
        }
    }
}
