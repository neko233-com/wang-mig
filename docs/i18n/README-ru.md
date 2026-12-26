# Wang · Русский

[English](../../README.md) · [简体中文](../../README-cn.md) · [繁體中文](README-zh-Hant.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Español](README-es.md) · [Português (Brasil)](README-pt-BR.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Italiano](README-it.md) · **Русский** · [Bahasa Indonesia](README-id.md) · [हिन्दी](README-hi.md) · [العربية](README-ar.md)

Wang — язык программирования для игровых клиентов, серверов и инструментов разработки. Игровую логику можно проверить в интерпретаторе, а поддерживаемый код скомпилировать в машинный код для целевой платформы.

[wang.neko233.com](https://wang.neko233.com/) · [Выпуски](https://github.com/neko233-com/wang/releases) · [Примеры](../../examples/) · [MIT](../../LICENSE)

> **1.0.3** — Это версия исходного кода, а не объявление о выпуске. В более ранних сборках могут отсутствовать некоторые команды для сценариев.

## Сборка из исходного кода

Установите стабильную версию Rust, Git и инструменты C для вашей платформы. Откройте PowerShell 7 в корне репозитория с нужной версией исходников. Выполняйте примеры в одном сеансе.

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## Первая программа

Откройте `examples/Hello.wang`. Правая граница диапазона не включается: программа складывает числа от 0 до 4 и выводит `hello wang, total = 10`. В обычных модулях инструкции заканчиваются точкой с запятой.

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

## Wang Script и потоки данных

Для коротких сценариев функция `main` не нужна. Значение последнего выражения выводится автоматически, если не поставить точку с запятой. Ниже показано, как передать аргумент, извлечь поле JSON и пронумеровать строки.

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

`--input` читает весь ввод в память, а `--each` обрабатывает по одной строке. Передавайте внешние данные через стандартный ввод или после `--`, не вставляйте их в код. `--check` проверяет программу без выполнения, но не изолирует процесс.

## Стандартная библиотека и зависимости

Пакеты `datetime`, `cron`, `fs` и `io` встроены. Поддержка JSON, журналирования и сети зависит от среды выполнения. Для внешнего пакета укажите в `wang.toml` адрес репозитория Git и тег либо локальный путь. Выполните `wang get` и сохраните `wang.lock`.

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## Тесты и форматирование

Сохраните пример в файле `score.test.wang`. Группа определяется путём к файлу. Параметр `-j 8` ограничивает число параллельных задач, а `--strict` считает пустую выборку ошибкой.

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

## Сборка и горячая замена модулей

`build-bin --backend native` использует Cranelift — единственный генератор машинного кода. Режим `--backend vm` включает виртуальную машину в сборку. Тип `int32x4` позволяет обрабатывать четыре целых числа одновременно, а встроенный пакет `soa` хранит данные по столбцам.

Совместимый хост может заменять модули `.wanglib`, созданные командой `build-lib`. Переменные `hot var` сохраняют выбранное состояние. Заменять произвольный машинный код так нельзя.

Wasm имеет статус [experimental]. Подсчёт ссылок не освобождает циклы. Сверяйте вывод и код завершения на каждой целевой платформе.

## Как помочь проекту

В отчёте об ошибке укажите версию, систему, минимальный пример и ожидаемый результат. Можно также поделиться ссылкой на открытый проект на Wang. Подробные материалы доступны в основном на английском и упрощённом китайском.

[Полное руководство на английском](../../README.md) · [Стандартная библиотека](../stdlib.md) · [Редакторы](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [Сообщить об ошибке](https://github.com/neko233-com/wang/issues)
