using System;
using System.Collections.Generic;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using WangEmbed;

public static class ManagedCallbackProbe
{
    // A method group on a distinct object, not a cacheable static lambda.
    private sealed class Receiver
    {
        internal readonly int Id;
        internal int Calls;
        internal bool ValidDiagnostic;

        internal Receiver(int id) => Id = id;

        internal int Apply(IntPtr user, IntPtr args, nuint count, IntPtr output)
        {
            if (args == IntPtr.Zero || output == IntPtr.Zero || count != 1)
                return (int)WangStatus.Runtime;
            var value = Marshal.PtrToStructure<WangValue>(args);
            if (value.Kind != (int)WangValueKind.Int)
                return (int)WangStatus.Runtime;
            Calls++;
            Marshal.StructureToPtr(WangValue.FromInt(Id + value.AsInt), output, false);
            return (int)WangStatus.Ok;
        }

        internal void Report(IntPtr user, IntPtr error)
        {
            Calls++;
            if (error == IntPtr.Zero) return;
            var value = Marshal.PtrToStructure<WangError>(error);
            if (value.Message == IntPtr.Zero || value.MessageLen == 0 || value.MessageLen > 4096)
                return;
            // Do not retain foreign pointers or print diagnostics.
            var text = Marshal.PtrToStringUTF8(value.Message, (int)value.MessageLen);
            ValidDiagnostic = value.Code == (int)WangStatus.NoFunction
                && text != null && text.Contains("not_here", StringComparison.Ordinal);
        }
    }

    private static void Check(bool ok, string step)
    {
        if (!ok) throw new InvalidOperationException(step);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static WeakReference Bind(WangEngineInstance engine, string name, int id,
                                      WangStatus expected = WangStatus.Ok)
    {
        var target = new Receiver(id);
        Check(engine.RegisterHostFn(name, target.Apply) == expected, "bind id " + id);
        return new WeakReference(target);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static WeakReference Diagnostic(WangEngineInstance engine, int id)
    {
        var target = new Receiver(id);
        engine.SetErrorCallback(target.Report);
        return new WeakReference(target);
    }

    private static void Collect()
    {
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
    }

    // Never invoke a callback after a failed liveness assertion. Keep this
    // local through dispatch but out of the caller's subsequent collection.
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static void Call(WangEngineInstance engine, string name, WeakReference weak, int id)
    {
        var target = weak.Target as Receiver ?? throw new InvalidOperationException("lost id " + id);
        int before = target.Calls;
        Check(target.Id == id, "target id");
        Check(engine.Call(null, name, Array.Empty<WangValue>(), out var result) == WangStatus.Ok,
              "invoke " + id);
        Check(target.Calls == before + 1 && result.Kind == (int)WangValueKind.Int
              && result.AsInt == id + 7, "result " + id);
        GC.KeepAlive(target);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static void Missing(WangEngineInstance engine, WeakReference weak, int id)
    {
        var target = weak.Target as Receiver ?? throw new InvalidOperationException("lost error " + id);
        int before = target.Calls;
        Check(engine.Call(null, "not_here", Array.Empty<WangValue>(), out _) == WangStatus.NoFunction,
              "unknown function");
        Check(target.Id == id && target.Calls == before + 1 && target.ValidDiagnostic,
              "diagnostic " + id);
        GC.KeepAlive(target);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static void ClearDiagnostic(WangEngineInstance engine, WeakReference weak)
    {
        var target = weak.Target as Receiver ?? throw new InvalidOperationException("missing diagnostic");
        var before = target.Calls;
        engine.SetErrorCallback(null);
        Check(engine.Call(null, "not_here", Array.Empty<WangValue>(), out _) == WangStatus.NoFunction,
              "missing function after clear");
        Check(before == target.Calls, "cleared diagnostic invoked");
        GC.KeepAlive(target);
    }

    private static void CheckRejectedRegistrationState()
    {
        // A live engine has no ordinary native rejection for a prevalidated
        // name. Exercise the same internal state transition.
        var roots = new CallbackRoots();
        var first = roots.Prepare("name");
        WangHostFnDelegate a = new Receiver(1).Apply;
        WangHostFnDelegate b = new Receiver(2).Apply;
        roots.Commit(first, a, false);
        var active = roots.Prepare("name");
        Check(!ReferenceEquals(first, active), "rejected reservation");
        roots.Commit(active, a, true);
        roots.Commit(roots.Prepare("name"), b, false);
        Check(ReferenceEquals(roots.Prepare("name").Current, a), "failed replacement");
    }

    private static bool RefusedNativeBorrow(Action action)
    {
        try { action(); }
        catch (InvalidOperationException ex)
        {
            return ex.Message.Contains("active native frame", StringComparison.Ordinal);
        }
        return false;
    }

    private static void CheckOwnedNativeFrame()
    {
        using var engine = WangEngineInstance.Create(singleThread: true);
        const string program = @"
extern fn frame_probe(n: int) -> int;
fn run() -> int { return frame_probe(7); }
fn still_live() -> int { return 31; }
";
        Check(engine.Eval(program, out _) == WangStatus.Ok, "load managed frame fixture");
        Check(engine.NewList(out var prior) == WangStatus.Ok && prior.Id != 0,
              "own a token before entering the frame");
        Check(engine.Push(prior, WangValue.FromInt(43)) == WangStatus.Ok, "seed prior token");
        var guarded = false;
        var calls = 0;
        int Probe(IntPtr user, IntPtr args, nuint argc, IntPtr output)
        {
            calls++;
            if (args == IntPtr.Zero || output == IntPtr.Zero || argc != 1)
                return (int)WangStatus.Invalid;
            var argument = Marshal.PtrToStructure<WangValue>(args);
            var hot = engine.HotReload(Array.Empty<byte>());
            var cold = engine.LoadBytecode(Array.Empty<byte>());
            var source = engine.Eval("fn main() {}", out _);
            var disposeBusy = !engine.TryDispose();
            var disposeThrows = false;
            try { engine.Dispose(); }
            catch (InvalidOperationException) { disposeThrows = true; }
            var readBusy = RefusedNativeBorrow(() => engine.GetIndex(prior, 0, out _));
            var writeBusy = RefusedNativeBorrow(() => engine.Push(prior, WangValue.FromInt(99)));
            var releaseBusy = RefusedNativeBorrow(() => engine.Release(prior));
            var pointerBusy = RefusedNativeBorrow(() => { _ = engine.Handle; });
            guarded = hot == WangStatus.Blocking && cold == WangStatus.Blocking &&
                      source == WangStatus.Blocking && disposeBusy && disposeThrows &&
                      readBusy && writeBusy && releaseBusy && pointerBusy && engine.IsValid;
            Marshal.StructureToPtr(WangValue.FromInt(argument.AsInt + 10), output, false);
            return (int)WangStatus.Ok;
        }
        Check(engine.RegisterHostFn("frame_probe", Probe) == WangStatus.Ok, "bind frame fixture");
        Check(engine.Call(null, "run", Array.Empty<WangValue>(), out var value) == WangStatus.Ok
              && value.AsInt == 17 && calls == 1 && guarded, "frame completes before retirement");
        Check(engine.Call(null, "still_live", Array.Empty<WangValue>(), out var unchanged)
              == WangStatus.Ok && unchanged.AsInt == 31, "old managed frame owner still serves");
        Check(engine.ValueLen(prior, out var len) == WangStatus.Ok && len == 1,
              "blocked mutation did not change the old token");
        Check(engine.GetIndex(prior, 0, out var retained) == WangStatus.Ok && retained.AsInt == 43,
              "explicitly owned token survives refused generation change and retirement");
        Check(engine.Release(prior) == WangStatus.Ok, "retire prior token explicitly");
        Check(engine.TryDispose() && engine.TryDispose() && !engine.IsValid,
              "idle managed owner can retire exactly once");
    }

    private static void CheckReal()
    {
        CheckRejectedRegistrationState();
        CheckOwnedNativeFrame();
        const string source = @"
extern fn host_mark(n: int) -> int;
extern fn Host_Mark(n: int) -> int;
fn current() -> int { return host_mark(7); }
fn other() -> int { return Host_Mark(7); }
";
        using var a = WangEngineInstance.Create();
        using var b = WangEngineInstance.Create();
        Check(a.Eval(source, out _) == WangStatus.Ok && b.Eval(source, out _) == WangStatus.Ok,
              "load two instances");
        var c = Bind(b, "host_mark", 200);
        var d = Bind(a, "Host_Mark", 300);
        var active = Bind(a, "host_mark", 0);
        var oldDiagnostic = Diagnostic(a, 400);
        Collect();
        Call(a, "current", active, 0);
        Missing(a, oldDiagnostic, 400);

        var retired = new List<WeakReference>();
        for (int i = 1; i <= 64; i++)
        {
            retired.Add(active);
            active = Bind(a, "host_mark", i);
        }
        var latestDiagnostic = Diagnostic(a, 401);
        retired.Add(oldDiagnostic);
        retired.Add(Bind(a, "", 500, WangStatus.Invalid));
        retired.Add(Bind(a, "host_mark\0", 501, WangStatus.Invalid));
        retired.Add(Bind(a, "\uD800", 502, WangStatus.Invalid));
        retired.Add(Bind(a, "\uDC00", 503, WangStatus.Invalid));
        Check(a.RegisterHostFn("host_mark", null!) == WangStatus.Invalid, "null callback");

        Collect();
        foreach (var target in retired) Check(!target.IsAlive, "retired callback retained");
        Call(a, "current", active, 64);
        Call(a, "other", d, 300);
        Call(b, "current", c, 200);
        Missing(a, latestDiagnostic, 401);
        ClearDiagnostic(a, latestDiagnostic);
        Collect();
        Check(!latestDiagnostic.IsAlive, "cleared diagnostic retained");

        var last = Diagnostic(a, 402);
        a.Dispose();
        a.Dispose();
        Collect();
        Check(!a.IsValid && !active.IsAlive && !d.IsAlive && !last.IsAlive, "dispose A");
        Call(b, "current", c, 200);
        b.Dispose();
        Collect();
        Check(!c.IsAlive, "dispose B");
        GC.KeepAlive(a);
        GC.KeepAlive(b);
        Console.WriteLine("managed embed: two engines, 64 replacements, names, diagnostics, failure state and disposal passed");
    }

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate uint InitCount();

    private static void CheckLegacyControl(IntPtr library)
    {
        var count = Marshal.GetDelegateForFunctionPointer<InitCount>(
            NativeLibrary.GetExport(library, "wang_test_init_count"));
        Check(count() == 0, "nonzero initial count");
        try
        {
            using var unexpected = WangEngineInstance.Create();
            throw new InvalidOperationException("legacy library accepted");
        }
        catch (InvalidOperationException e) when (e.Message.Contains("lacks the final initialization export", StringComparison.Ordinal))
        {
            Check(count() == 0, "initialized legacy library");
            Console.WriteLine("managed legacy control: final init export absent, init count 0");
        }
    }

    public static void Run(string path, bool mismatch)
    {
        // A fresh process per DLL. Leave the resolved library loaded through
        // process exit; testing dynamic module unloading is not the goal.
        IntPtr library = NativeLibrary.Load(path);
        NativeLibrary.SetDllImportResolver(typeof(WangEngineInstance).Assembly,
            (name, _, _) => name == "wang_embed" ? library : IntPtr.Zero);
        if (mismatch) CheckLegacyControl(library);
        else CheckReal();
    }
}
