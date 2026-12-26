# Wang · Italiano

[English](../../README.md) · [简体中文](../../README-cn.md) · [繁體中文](README-zh-Hant.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Español](README-es.md) · [Português (Brasil)](README-pt-BR.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · **Italiano** · [Русский](README-ru.md) · [Bahasa Indonesia](README-id.md) · [हिन्दी](README-hi.md) · [العربية](README-ar.md)

Wang è un linguaggio di programmazione per client di gioco, servizi lato server e strumenti di sviluppo. Puoi provare le regole del gioco nell’interprete e compilare il codice supportato in un eseguibile nativo.

[wang.neko233.com](https://wang.neko233.com/) · [Versioni pubblicate](https://github.com/neko233-com/wang/releases) · [Esempi](../../examples/) · [MIT](../../LICENSE)

> **1.0.5** — È la versione dei sorgenti, non necessariamente l’ultima pubblicata. I binari precedenti potrebbero non includere tutti i comandi per gli script mostrati qui.

## Compilare dai sorgenti

Installa Rust stabile, Git e gli strumenti C della tua piattaforma. Apri PowerShell 7 nella radice di una copia del repository con queste funzionalità. Usa la stessa sessione per tutti gli esempi.

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## Il primo programma

Apri `examples/Hello.wang`. L’intervallo esclude l’estremo superiore: il programma somma i numeri da 0 a 4 e stampa `hello wang, total = 10`. Nei moduli ordinari le istruzioni terminano con un punto e virgola.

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

## Wang Script e i flussi di dati

Gli script brevi non richiedono una funzione `main`. Il valore dell’ultima espressione viene mostrato, a meno che non termini con un punto e virgola. Prova a passare un argomento, leggere un campo JSON e numerare le righe.

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

`--input` legge tutto il flusso in memoria; `--each` elabora una riga alla volta. Passa i dati esterni sullo standard input o dopo `--`, senza inserirli nel codice. `--check` verifica il programma senza eseguirlo, ma non crea un ambiente isolato.

## Libreria standard e dipendenze

I pacchetti `datetime`, `cron`, `fs` e `io` sono integrati. Il supporto per JSON, log e rete varia in base al backend. Per un pacchetto esterno indica in `wang.toml` un URL Git e un tag oppure un percorso locale. Esegui `wang get` e conserva `wang.lock`.

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## Test e formattazione

Salva questo esempio in `score.test.wang`. Il percorso determina il gruppo. Usa `-j 8` per limitare il parallelismo e `--strict` per segnalare come errore una selezione vuota.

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

## Distribuzione e aggiornamento a caldo

`build-bin --backend native` usa Cranelift, l’unico generatore di codice nativo. `--backend vm` include la macchina virtuale. Il tipo `int32x4` permette di elaborare quattro interi alla volta e il pacchetto integrato `soa` organizza i dati per colonne.

Un’applicazione host compatibile può sostituire i moduli `.wanglib` creati con `build-lib`. `hot var` conserva lo stato selezionato, ma non permette di sostituire codice nativo arbitrario.

Wasm è [experimental]. Il conteggio dei riferimenti non libera i cicli. Verifica l’output e il codice di uscita su ogni piattaforma di destinazione.

## Come contribuire

Per segnalare un errore indica versione, sistema operativo, esempio minimo e risultato atteso. Puoi anche condividere un progetto pubblico che usa Wang. La documentazione dettagliata è principalmente in inglese e cinese semplificato.

[Guida completa in inglese](../../README.md) · [Libreria standard](../stdlib.md) · [Editor](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [Segnalare un problema](https://github.com/neko233-com/wang/issues)
