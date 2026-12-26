# Wang · Español

[English](../../README.md) · [简体中文](../../README-cn.md) · [繁體中文](README-zh-Hant.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · **Español** · [Português (Brasil)](README-pt-BR.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Italiano](README-it.md) · [Русский](README-ru.md) · [Bahasa Indonesia](README-id.md) · [हिन्दी](README-hi.md) · [العربية](README-ar.md)

Wang es un lenguaje de programación para clientes de juegos, servicios de servidor y herramientas de desarrollo. Puedes probar las reglas de un juego en el intérprete y compilar el código compatible en un ejecutable nativo.

[wang.neko233.com](https://wang.neko233.com/) · [Versiones publicadas](https://github.com/neko233-com/wang/releases) · [Ejemplos](../../examples/) · [MIT](../../LICENSE)

> **1.0.3** — Es la versión del código fuente, no un anuncio de publicación. Los binarios anteriores pueden no incluir los comandos de script de esta página.

## Compilar desde el código fuente

Necesitas Rust estable, Git y las herramientas de C de tu plataforma. Abre PowerShell 7 en la raíz de una copia del repositorio que incluya estas funciones. Usa la misma sesión para todos los ejemplos.

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## Tu primer programa

Abre `examples/Hello.wang`. El intervalo excluye el límite superior, así que el programa suma de 0 a 4 e imprime `hello wang, total = 10`. En un módulo normal las sentencias terminan en punto y coma.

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

## Wang Script y las tuberías

Un script corto no necesita `main`. La última expresión muestra su valor salvo que añadas un punto y coma. Prueba a pasar argumentos, leer un campo JSON y numerar líneas.

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

`--input` lee todo el contenido y `--each` procesa una línea cada vez. Pasa los datos externos por la entrada estándar o después de `--`, sin insertarlos en el código. `--check` comprueba el programa sin ejecutarlo; no aísla el proceso.

## Biblioteca estándar y dependencias

Los paquetes `datetime`, `cron`, `fs` e `io` vienen integrados. El soporte de JSON, registros y redes varía según el motor de ejecución. Para un paquete externo, indica una URL Git y una etiqueta o una ruta local en `wang.toml`. Ejecuta `wang get` y conserva `wang.lock`.

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## Pruebas y formato

Guarda el ejemplo en `score.test.wang`. La ruta determina el grupo. Usa `-j 8` para limitar el paralelismo y `--strict` para detectar selecciones sin pruebas ejecutables.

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

## Distribución y recarga en caliente

`build-bin --backend native` usa Cranelift, el único generador de código nativo. `--backend vm` incluye la máquina virtual. El tipo `int32x4` permite procesar cuatro enteros a la vez y el paquete integrado `soa` organiza los datos por columnas.

Un anfitrión compatible puede sustituir módulos `.wanglib` creados con `build-lib`. `hot var` conserva el estado seleccionado, pero no permite reemplazar código nativo arbitrario.

Wasm es [experimental]. El recuento de referencias no libera ciclos. Comprueba la salida y el código de retorno en cada plataforma de destino.

## Cómo participar

Para informar de un error, incluye la versión, el sistema, un ejemplo mínimo y el resultado esperado. También puedes compartir un proyecto público que use Wang. La documentación detallada está principalmente en inglés y chino simplificado.

[Manual completo en inglés](../../README.md) · [Biblioteca estándar](../stdlib.md) · [Editores](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [Informar de un problema](https://github.com/neko233-com/wang/issues)
