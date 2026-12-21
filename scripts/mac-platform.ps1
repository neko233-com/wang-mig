#requires -Version 7.4
# Run in the disposable checkout created by verify-wang-mac.ps1, a clean CI
# checkout, or the temporary copy created by verify-mac-latest.ps1.
param([switch]$NoDocker)
$ErrorActionPreference = 'Stop'
$env:PATH = "$HOME/.cargo/bin:/opt/homebrew/bin:$HOME/.docker/bin:$HOME/.kiri/bin:/Applications/Docker.app/Contents/Resources/bin:" + $env:PATH
if (!$IsMacOS -or (uname -sm) -cne 'Darwin arm64') { throw 'Need a native Darwin arm64 session' }
$env:RUSTUP_TOOLCHAIN='stable'
$env:TMPDIR = [IO.Directory]::CreateDirectory("$PWD/build/temp").FullName
$failed = [Collections.Generic.List[string]]::new()
function Gate($Name,[scriptblock]$Body) {
    "BEGIN $Name"
    try {
        $PSNativeCommandUseErrorActionPreference=$true
        & $Body
        "PASS $Name"
    } catch {
        $failed.Add($Name)
        "FAIL $Name : $_"
    }
}
function Expect($Actual,$Expected) {
    if (($Actual -join [char]10) -cne $Expected) { throw "Expected '$Expected', got '$Actual'" }
}
if (!$NoDocker) {
    Gate 'Kiri Linux x86_64' {
        $image='alpine:3.20'
        $bin=(Resolve-Path ./target/kiri-check/x86_64-unknown-linux-musl/debug/wang).Path
        chmod +x $bin
        file $bin
        if ((file $bin) -notmatch 'x86-64.*(statically linked|static-pie linked)') { throw 'Expected static x86_64 ELF' }
        docker --context kiri version
        $existing = @(docker --context kiri image ls --format '{{.ID}}' $image)
        $owned = $null
        try {
            if (!$existing.Count) {
                docker --context kiri pull --platform linux/amd64 $image
                $owned = docker --context kiri image inspect --format '{{.Id}}' $image
            }
            $opts = @('--context','kiri','run','--rm','--pull=never','--platform','linux/amd64','--network=none')
            $arch = docker @opts $image uname -sm
            $arch
            Expect $arch 'Linux x86_64'
            # Share just the disposable tree. Test programs need a writable scratch directory.
            $opts += @('--mount',"type=bind,src=$PWD,dst=/src",'-w','/src','-i',$image,'/src/target/kiri-check/x86_64-unknown-linux-musl/debug/wang')
            Expect (docker @opts run examples/Hello.wang) 'hello wang, total = 10'
            Expect (docker @opts script -e '6 * 7') '42'
            Expect (' 你好 ' | docker @opts script --input -e 'input.Trim()') '你好'
            Expect ('{"k":42}' | docker @opts script --each scripts/JsonField.script.wang -- k) '42'
            docker @opts format . --check
            docker @opts test . --strict -q -j 8
        } finally {
            if ($owned -and (docker --context kiri image inspect --format '{{.Id}}' $image) -ceq $owned) {
                docker --context kiri image rm $image
            }
        }
    }
}
$target = 'aarch64-apple-darwin'
$cli = "./target/$target/debug/wang"
Gate 'Darwin arm64 build' {
    uname -sm
    rustc -V
    cargo build --locked -p wang-cli -p wang-host --target $target
    file $cli
    Expect (& $cli run examples/Hello.wang) 'hello wang, total = 10'
}
if (!$NoDocker) {
    Gate 'Kiri middleware' { pwsh -NoProfile -File ./scripts/verify-middleware.ps1 -Wang $cli }
}
Gate 'Darwin Rust workspace' { cargo test --workspace --all-targets --locked --target $target --no-fail-fast }
if (Test-Path $cli) {
    Gate 'Darwin built-in vectors' { pwsh -NoProfile -File ./scripts/generate-builtin-tests.ps1 -Check }
    Gate 'Darwin Wang formatting' { & $cli format . --check }
    Gate 'Darwin VM suite' { & $cli test . -j 8 --strict -q }
    Gate 'Darwin serial/parallel' { pwsh -NoProfile -File ./scripts/verify-conformance.ps1 -Wang $cli -VmOnly }
    Gate 'Darwin scripts' { pwsh -NoProfile -File ./scripts/script-smoke.ps1 -Wang $cli }
    Gate 'Darwin archive' {
        & $cli build-lib examples/Tour.wang --format 1 -o build/tour.wanglib
        Expect (& $cli run build/tour.wanglib) ((& $cli run examples/Tour.wang) -join [char]10)
        & $cli build-lib examples/Tour.wang -o build/tour-v2.wanglib
        $head = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes((Resolve-Path build/tour-v2.wanglib))[0..7])
        if ($head -cne 'WANGLIB' + [char]2) { throw 'default build-lib did not emit WANGLIB v2 container' }
    }
    Gate 'Darwin Cranelift parity' { pwsh -NoProfile -File ./scripts/verify-aot.ps1 -Wang $cli }
    Gate 'Darwin native suite' {
        $PSNativeCommandUseErrorActionPreference = $false
        $nativeOut = & $cli test . --native --strict -q -j 4 2>&1
        $nativeOut | ForEach-Object { Write-Host $_ }
        $nativeSummary = $nativeOut | Select-String -Pattern '^native: (\d+) passed, (\d+) failed, (\d+) unsupported'
        if (-not $nativeSummary) { throw 'missing native suite summary' }
        if ([int]$nativeSummary.Matches[0].Groups[2].Value -ne 0) { throw 'native suite reported failures' }
        $nativeUnsupported = $nativeOut | Select-String -Pattern '^native: \./.* unsupported:'
        if ($nativeUnsupported.Count -ne 6) { throw "unexpected native unsupported count: $($nativeUnsupported.Count)" }
        $allowed = @(
            'ContainersPackedList.test.wang','ContainersPackedStorage.test.wang','NumbersInt32SumWide.test.wang',
            'NumbersSimdMinMax.test.wang','NumbersSimdSum.test.wang','ViewsPackedWindows.test.wang'
        )
        foreach ($line in $nativeUnsupported) {
            $hit = $allowed | Where-Object { $line.Line -like "*$_*" }
            if (-not $hit) { throw "unexpected native unsupported: $($line.Line)" }
        }
    }
    Gate 'Darwin script benchmarks' {
        cargo build --release --locked -p wang-cli --target $target
        $release = "./target/$target/release/wang"
        pwsh -NoProfile -File benchmarks/script/run.ps1 -Wang $release -OutDir ./build/script-compare -Runs 9
        $json = Get-Content -Raw ./build/script-compare/samples.json | ConvertFrom-Json
        if ($json.samples.Count -ne 135) { throw 'Incomplete benchmark' }
        # Only measurement data goes back. Chart generation stays on the client.
        'BENCHMARK_JSON ' + ($json | ConvertTo-Json -Compress -Depth 6)
    }
}
if ($failed.Count) { throw "Failed gates: $failed" }
