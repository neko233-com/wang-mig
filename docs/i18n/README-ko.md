# Wang · 한국어

[English](../../README.md) · [简体中文](../../README-cn.md) · [繁體中文](README-zh-Hant.md) · [日本語](README-ja.md) · **한국어** · [Español](README-es.md) · [Português (Brasil)](README-pt-BR.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Italiano](README-it.md) · [Русский](README-ru.md) · [Bahasa Indonesia](README-id.md) · [हिन्दी](README-hi.md) · [العربية](README-ar.md)

Wang은 게임 클라이언트와 서버, 개발 도구를 위한 프로그래밍 언어입니다. 인터프리터로 게임 규칙을 빠르게 확인하고 지원되는 코드를 네이티브 실행 파일로 컴파일할 수 있습니다.

[wang.neko233.com](https://wang.neko233.com/) · [릴리스](https://github.com/neko233-com/wang/releases) · [예제](../../examples/) · [MIT](../../LICENSE)

> **1.0.3** — 소스 트리의 버전입니다. 최신 공개 릴리스와 다를 수 있습니다. 이전 바이너리에는 아래 스크립트 기능이 없을 수 있습니다.

## 소스에서 빌드하기

Rust stable, Git, 운영체제에 맞는 C 도구를 설치하세요. 아래 기능이 포함된 저장소의 루트에서 PowerShell 7을 열고 같은 세션에서 예제를 실행하세요.

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## 첫 프로그램

`examples/Hello.wang`을 열어 보세요. 범위의 끝값은 제외되므로 0부터 4까지 더한 결과인 `hello wang, total = 10`이 출력됩니다. 일반 모듈에서는 문장 끝에 세미콜론을 씁니다.

```wang
fn main() {
    let name = "wang";
    var total: int = 0;
    for i in 0..5 {
        total += i;
    }
    Io.Println("hello {name}, total = {total}");
}
```

```powershell
& $wang check examples/Hello.wang
& $wang run examples/Hello.wang
```

## Wang Script와 파이프라인

짧은 스크립트에는 `main`이 필요 없습니다. 마지막 표현식의 값은 자동으로 출력되며 세미콜론을 붙이면 출력되지 않습니다. 다음은 인수 전달, JSON 필드 추출, 줄 번호 매기기 예제입니다.

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

`--input`은 전체 입력을 한 번에 읽고 `--each`는 한 줄씩 처리합니다. 외부 데이터는 코드에 삽입하지 말고 표준 입력이나 `--` 뒤의 인수로 전달하세요. `--check`는 실행 전 검사이며 샌드박스가 아닙니다.

## 표준 라이브러리와 의존성

`datetime`, `cron`, `fs`, `io`는 내장 패키지입니다. JSON, 로그, 네트워크 지원 범위는 백엔드마다 다릅니다. 외부 패키지는 `wang.toml`에 Git 주소와 태그 또는 로컬 경로를 지정하고 `wang get`을 실행한 뒤 `wang.lock`을 보관하세요.

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## 테스트와 서식 검사

다음 코드를 `score.test.wang`에 저장하세요. 경로로 그룹을 선택하고 `-j 8`로 병렬 작업 수를 제한합니다. `--strict`를 사용하면 실행할 테스트가 없을 때도 실패합니다.

```wang
@Test fn round_score() {
    var score: int = 0;
    for turn in 1..4 {
        score += turn * 10;
    }
    AssertEq(score, 60);
}
```

```powershell
& $wang test score.test.wang --strict
& $wang test tests/conformance --list-groups
& $wang test tests/conformance --group loops --strict -q -j 8
& $wang format examples/Hello.wang --check
```

## 배포와 핫 리로드

`build-bin --backend native`는 유일한 네이티브 코드 생성 백엔드인 Cranelift를 사용합니다. `--backend vm`은 VM을 포함합니다. `int32x4`는 정수 네 개를 한 번에 처리하고 내장 패키지 `soa`는 데이터를 열 단위로 저장합니다.

`build-lib`로 만든 `.wanglib`는 지원하는 호스트에서 모듈 단위로 교체합니다. `hot var`로 선택한 상태를 유지할 수 있지만 임의의 네이티브 코드를 교체할 수는 없습니다.

Wasm은 [experimental]입니다. 참조 계수 방식은 순환 참조를 회수하지 않습니다. 배포할 플랫폼에서 출력과 종료 코드를 확인하세요.

## 참여 방법

문제를 제보할 때 버전, 운영체제, 최소 재현 코드와 기대 결과를 함께 알려 주세요. Wang을 실제로 사용하는 공개 프로젝트도 소개할 수 있습니다. 상세 문서는 주로 영어와 중국어 간체로 제공됩니다.

[영어 상세 가이드](../../README.md) · [표준 라이브러리](../stdlib.md) · [편집기](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [문제 제보](https://github.com/neko233-com/wang/issues)
