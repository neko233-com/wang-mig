## Context

`Scanner.number_token` invokes `digits` on integer, fraction and exponent runs. In `src/ir/register/verify.rs`, the loop guard permits a free call but omits method calls. Evaluating `peek` in the guard prevents generation of a scalar register graph.

## Goals / Non-Goals

Preserve exact token spans, window boundaries and errors. This change does not extend the register verifier or alter the default CLI installation.

## Decisions

Capture one `peek` before the loop, then refresh the byte after each consumed digit. The pure digit predicate remains in the condition. Each call uses one integer local and constant extra space. The loop consumes no delimiter. EOF remains the scanner's existing sentinel.

## Risks / Trade-offs

The CLI embeds the library via `include_str!`. A source-import test can validate the fix with an unchanged compiler but cannot qualify its embedded import. Keep the two checks separate and defer the complete built-in gate to compiler integration.

## Local evidence

On macOS arm64, `target/aarch64-apple-darwin/release/wang` had SHA-256 `A23B5BD2ADFD997EF7684976E0DD28EB9143214FB8D9B9CE9EF1D41AF8B01B9E` before and after this change. A private project imported the actual Wang source by relative path. The original executable WBC build stopped with `E_WBC_INCOMPLETE` for `m1::Scanner::digits` and reason `not a scalar register graph`. The revised version passed strict ownership checking with 84 functions in three modules. All 11 tests ran in VM and native modes with zero skips or unsupported cases. The explicit VM executable ran the new test. A separate server `build-lib` with one public number scanner entry and no main reported 69 WBC methods in three modules, zero unresolved or skipped, and no native slab.

The BlackEngine VFX graph consumer separately recorded 110/111 methods with the earlier FB8343 compiler, with only `Scanner.digits` absent. The isolated 6CEE4E compiler emitted 111/111 and its 42-particle WBC replay matched the native hash 1153008816. This consumer check does not qualify the complete built-in suite on the later Release.

## Focused replay

From the Wang root on macOS with pwsh 7.7+ and a sibling BlackEngine guard, select the current Release explicitly. The default below imports the standard library embedded in that binary. Set `$sourceOnly = $true` for the earlier source-import procedure. Run each mode in a new lease. This test does not rebuild the compiler or run the complete built-in suite.

```powershell
$ErrorActionPreference='Stop'
. ../BlackEngine/scripts/guard.ps1
$w=(Get-Item target/release/wang).FullName
$sourceOnly=$false
(Get-FileHash -LiteralPath $w -Algorithm SHA256).Hash
$run=New-BeRunCache
try {
    $dir=$run.FullName
    $test=Get-Content crates/wang-core/stdlib/tests/JsonWire.test.wang -Raw
    if ($sourceOnly) {
        $lib=(Get-Item crates/wang-core/stdlib/JsonWire.wang).FullName
        $rel=[IO.Path]::GetRelativePath($dir,$lib).Replace('\','/')
        $test=$test.Replace('import jsonwire;',('import "'+$rel+'" as jsonwire;'))
    }
    [IO.File]::WriteAllText("$dir/JsonWire.test.wang",$test)
    $entry=$test.Replace('@Test','')+[char]10+'fn main(){JsonWireNumberRunsRespectWindowAndSeparators();Io.Println("jsonwire exact, array, rejects OK");}'
    [IO.File]::WriteAllText("$dir/Main.wang",$entry)
    $manifest=@('[package]','name = "digits"','version = "1.0.0"','entry = "Main.wang"') -join [char]10
    [IO.File]::WriteAllText("$dir/wang.toml",$manifest)
    Invoke-BeProcess $w @('check',"$dir/Main.wang",'--ownership','--json') 45
    Invoke-BeProcess $w @('test',"$dir/JsonWire.test.wang",'--strict','-j','1') 45
    Invoke-BeProcess $w @('test',"$dir/JsonWire.test.wang",'--strict','-j','1','--native') 60
    Invoke-BeProcess $w @('build-bin',$dir,'--backend','vm','--no-plugins','-o',"$dir/bin") 60
    Invoke-BeProcess "$dir/bin/digits" @() 20
} finally { Close-BeRunCache $run }
```
