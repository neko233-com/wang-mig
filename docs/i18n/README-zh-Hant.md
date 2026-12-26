# Wang · 繁體中文

[English](../../README.md) · [简体中文](../../README-cn.md) · **繁體中文** · [日本語](README-ja.md) · [한국어](README-ko.md) · [Español](README-es.md) · [Português (Brasil)](README-pt-BR.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Italiano](README-it.md) · [Русский](README-ru.md) · [Bahasa Indonesia](README-id.md) · [हिन्दी](README-hi.md) · [العربية](README-ar.md)

Wang 是為遊戲用戶端、後端服務和開發工具設計的程式語言。你可以用直譯器驗證玩法，用相同的語言撰寫命令列工具，再將支援的程式編譯成原生執行檔。

[wang.neko233.com](https://wang.neko233.com/) · [發行版本](https://github.com/neko233-com/wang/releases) · [範例](../../examples/) · [MIT](../../LICENSE)

> **1.0.4** — 這是工作區的版本，不代表已正式發行。請先查看發行說明；較舊的執行檔可能沒有下列腳本功能。

## 從原始碼建置

準備 Rust stable、Git 和平台的 C 工具鏈，在含有下列功能的原始碼目錄以 PowerShell 7 執行。後續範例沿用同一個終端機的 `$wang`。

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## 第一個程式

開啟 `examples/Hello.wang`。範圍不包含終點，因此加總 0 到 4，輸出為 `hello wang, total = 10`。一般模組中的陳述式以分號結尾。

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

## Wang Script 與資料管線

短腳本不必宣告 `main`。最後的運算式會自動顯示結果；加上分號即可取消。以下也示範如何傳入參數、擷取 JSON 欄位及為每行加上行號。

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

`--input` 一次讀取全文，`--each` 逐行處理。將外部資料放在標準輸入或 `--` 後面，不要拼成程式碼。僅執行可信的腳本；`--check` 只做檢查，不會隔離權限。

## 標準函式庫與相依套件

`datetime`、`cron`、`fs` 和 `io` 是內建套件，不需額外安裝。JSON、記錄與網路功能依後端而異。外部套件可在 `wang.toml` 指定 Git 儲存庫與標籤或本機路徑，執行 `wang get` 後保留 `wang.lock`。

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## 測試與格式檢查

另存以下程式為 `score.test.wang`。測試依檔名和路徑分組，`-j 8` 限制並行度，`--strict` 可防止選到空的測試集。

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

## 原生建置與熱更新

`build-bin --backend native` 使用唯一的原生程式碼產生後端 Cranelift；`--backend vm` 封裝直譯器。`int32x4` 可同時處理四個整數，內建套件 `soa` 則按欄儲存資料。

用 `build-lib` 產生的 `.wanglib` 需要支援熱更新的宿主，`hot var` 可保留指定狀態，不會替換任意原生程式碼。

Wasm [experimental]。參考計數不回收循環參考。發布前請在目標平台核對輸出和退出碼。

## 參與開發

歡迎以慣用語言回報問題，請附上版本、平台、最小範例與預期結果。若公開專案已使用 Wang，可自願提供連結。下方詳細文件以英文或簡體中文為主。

[完整英文手冊](../../README.md) · [標準函式庫](../stdlib.md) · [編輯器](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [回報問題](https://github.com/neko233-com/wang/issues)
