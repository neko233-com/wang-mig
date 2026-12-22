# Relocated diagnostics on macOS arm64

Run `cargo test --offline --locked -p wang-aot --lib native_source_label`. Three focused cases passed, covering project relocation, nested UTF-8 paths, dependency scopes, Windows and Unix paths outside the root, traversal, synthetic labels and the numeric failure edge. The compiler image is already a cache input.

A native probe in a disposable directory with spaces and CJK characters used the following `src/main.wang`.

```wang
import os;
@Version("1")
fn main(){
    let n=os.args().Len() as int64;
    if(n==0){
        let d:int64=123;
        Io.Println(ToString(d/n));
        return;
    }
    let a:List<int64> = List.New();
    a.Push(42);
    Io.Println(ToString(a.Get(n as int32)));
}
```

Build with `wang build-bin src/main.wang --backend native --no-plugins -o bin`. With no arguments the earlier implementation reported a stale location on line 4 followed by the division site. The updated executable reported `[E_TRAP_DIV_ZERO] src/main.wang:7: division by zero`. With one argument it reported `[E_TRAP_BOUNDS] src/main.wang:12: get index out of bounds`. Each diagnostic contained one location. Neither the project directory nor the build home appeared in the executable.

The sanitized Release recipe in [the desktop verification](../desktop-bounded-files/verification.md) produced compiler `889B115949EF5A4DE608BC3AD17C4F1A638FDF79FE5CF24C976093BC6E6C16BA` after this change. With this compiler BlackEngine built eight native applications. The release check rejected the original editor and found no build home in the rebuilt applications. A clean extraction verified 123 files and preserved executable mode for the compiler and eight applications. This check covers compiler-generated trap strings on this host. It does not rewrite authored strings, guarantee absence of all metadata, or validate Windows and Linux execution.
