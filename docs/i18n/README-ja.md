# Wang · 日本語

[English](../../README.md) · [简体中文](../../README-cn.md) · [繁體中文](README-zh-Hant.md) · **日本語** · [한국어](README-ko.md) · [Español](README-es.md) · [Português (Brasil)](README-pt-BR.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Italiano](README-it.md) · [Русский](README-ru.md) · [Bahasa Indonesia](README-id.md) · [हिन्दी](README-hi.md) · [العربية](README-ar.md)

Wang はゲームクライアント、バックエンド、開発ツール向けのプログラミング言語です。インタープリターでゲームのルールを試し、対応するコードをネイティブ実行ファイルにコンパイルできます。

[wang.neko233.com](https://wang.neko233.com/) · [リリース](https://github.com/neko233-com/wang/releases) · [サンプル](../../examples/) · [MIT](../../LICENSE)

> **1.0.5** — この番号はソースツリーのバージョンです。公開済みの最新版とは限りません。古いバイナリでは一部のスクリプト機能が使えません。

## ソースからビルドする

Rust stable、Git、OS に合った C ツールチェーンを用意します。以下の機能を含むリポジトリのルートで PowerShell 7 を開き、同じセッションで例を実行してください。

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## 最初のプログラム

`examples/Hello.wang` を開きます。範囲の終端は含まれないので、0 から 4 までの合計が `hello wang, total = 10` と表示されます。通常のモジュールでは文末にセミコロンを付けます。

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

## Wang Script とパイプ処理

短い処理には `main` が不要です。最後の式の値が表示されます。出力を抑えるにはセミコロンを付けます。次の例では引数を渡し、JSON の値を取り出し、行番号を付けます。

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

`--input` は入力全体を、`--each` は一度に一行を扱います。外部データはコードに埋め込まず、標準入力か `--` の後に渡します。`--check` は実行前の検査であり、サンドボックスではありません。

## 標準ライブラリと依存関係

`datetime`、`cron`、`fs`、`io` は組み込みです。JSON、ログ、通信機能の対応範囲はバックエンドによって異なります。外部パッケージは `wang.toml` に Git URL とタグ、またはローカルパスを指定し、`wang get` で解決して `wang.lock` を保存します。

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## テストと整形

次のコードを `score.test.wang` に保存します。パスでグループを選び、`-j 8` で並列数を制限します。`--strict` を付けると実行対象がゼロの場合も失敗します。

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

## 配布とホットリロード

`build-bin --backend native` は唯一のネイティブコード生成バックエンドである Cranelift を使います。`--backend vm` は VM を同梱します。`int32x4` で 4 個の整数を一度に処理でき、組み込みパッケージ `soa` でデータを列ごとに格納できます。

`build-lib` が生成する `.wanglib` は対応ホストでモジュール単位に交換できます。`hot var` は指定した状態を保持しますが、任意のネイティブコードは置換できません。

Wasm は [experimental] です。参照カウントでは循環参照を回収できません。配布先で出力と終了コードを確認してください。

## 開発に参加する

不具合の報告にはバージョン、OS、最小の再現例、期待する結果を添えてください。実際に利用している公開プロジェクトの紹介も歓迎します。詳細資料は主に英語と簡体字中国語です。

[英語の詳細ガイド](../../README.md) · [標準ライブラリ](../stdlib.md) · [エディター](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [不具合の報告](https://github.com/neko233-com/wang/issues)
