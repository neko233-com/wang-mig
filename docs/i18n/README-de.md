# Wang · Deutsch

[English](../../README.md) · [简体中文](../../README-cn.md) · [繁體中文](README-zh-Hant.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Español](README-es.md) · [Português (Brasil)](README-pt-BR.md) · [Français](README-fr.md) · **Deutsch** · [Italiano](README-it.md) · [Русский](README-ru.md) · [Bahasa Indonesia](README-id.md) · [हिन्दी](README-hi.md) · [العربية](README-ar.md)

Wang ist eine Programmiersprache für Spielclients, Serverdienste und Entwicklungswerkzeuge. Du kannst Spielregeln im Interpreter ausprobieren und unterstützten Code in native Programme übersetzen.

[wang.neko233.com](https://wang.neko233.com/) · [Veröffentlichungen](https://github.com/neko233-com/wang/releases) · [Beispiele](../../examples/) · [MIT](../../LICENSE)

> **1.0.4** — Diese Nummer bezeichnet den Stand des Quellcodes, nicht unbedingt die neueste Veröffentlichung. Ältere Binärdateien enthalten möglicherweise nicht alle hier gezeigten Skriptfunktionen.

## Aus dem Quellcode bauen

Installiere Rust Stable, Git und die C-Werkzeuge für dein Betriebssystem. Öffne PowerShell 7 im Stammverzeichnis einer Arbeitskopie mit diesen Funktionen. Verwende für die Beispiele dieselbe Sitzung.

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## Das erste Programm

Öffne `examples/Hello.wang`. Die obere Grenze gehört nicht zum Bereich. Deshalb addiert das Programm die Zahlen von 0 bis 4 und gibt `hello wang, total = 10` aus. In normalen Modulen enden Anweisungen mit einem Semikolon.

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

## Wang Script und Datenströme

Kurze Skripte brauchen keine Funktion `main`. Der letzte Ausdruck gibt seinen Wert aus, sofern er nicht mit einem Semikolon endet. Die Beispiele zeigen Argumente, das Auslesen eines JSON-Felds und die Nummerierung von Zeilen.

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

`--input` liest die gesamte Eingabe, `--each` jeweils eine Zeile. Übergebe externe Daten über die Standardeingabe oder nach `--`, statt sie in den Quellcode einzusetzen. `--check` prüft das Programm ohne Ausführung, bietet aber keine Sandbox.

## Standardbibliothek und Abhängigkeiten

`datetime`, `cron`, `fs` und `io` sind eingebaut. Die Unterstützung für JSON, Protokollierung und Netzwerkfunktionen hängt vom Backend ab. Gib für externe Pakete in `wang.toml` eine Git-URL mit Tag oder einen lokalen Pfad an. Führe `wang get` aus und bewahre `wang.lock` auf.

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## Tests und Formatierung

Speichere das Beispiel als `score.test.wang`. Der Pfad bestimmt die Testgruppe. `-j 8` begrenzt die Parallelität. Mit `--strict` schlägt auch eine leere Auswahl fehl.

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

## Auslieferung und Modultausch

`build-bin --backend native` verwendet Cranelift, das einzige Backend für nativen Code. `--backend vm` bündelt die virtuelle Maschine. Mit `int32x4` verarbeitest du vier Ganzzahlen gleichzeitig. Das integrierte Paket `soa` speichert Daten spaltenweise.

Ein geeigneter Host kann mit `build-lib` erzeugte `.wanglib`-Module zur Laufzeit austauschen. `hot var` erhält ausgewählte Zustände. Beliebiger nativer Code lässt sich so nicht ersetzen.

Wasm ist [experimental]. Die Referenzzählung löst keine Zyklen auf. Vergleiche Ausgabe und Exitcode auf jeder Zielplattform.

## Mitwirken

Nenne bei Fehlern Version, Betriebssystem, ein minimales Beispiel und das erwartete Ergebnis. Auch Links zu öffentlichen Projekten mit Wang sind willkommen. Ausführliche Dokumente sind überwiegend auf Englisch und in vereinfachtem Chinesisch verfügbar.

[Ausführliches englisches Handbuch](../../README.md) · [Standardbibliothek](../stdlib.md) · [Editoren](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [Fehler melden](https://github.com/neko233-com/wang/issues)
