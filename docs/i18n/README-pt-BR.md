# Wang · Português (Brasil)

[English](../../README.md) · [简体中文](../../README-cn.md) · [繁體中文](README-zh-Hant.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Español](README-es.md) · **Português (Brasil)** · [Français](README-fr.md) · [Deutsch](README-de.md) · [Italiano](README-it.md) · [Русский](README-ru.md) · [Bahasa Indonesia](README-id.md) · [हिन्दी](README-hi.md) · [العربية](README-ar.md)

Wang é uma linguagem de programação para clientes de jogos, serviços de backend e ferramentas de desenvolvimento. Você pode testar as regras do jogo no interpretador e compilar o código compatível em um executável nativo.

[wang.neko233.com](https://wang.neko233.com/) · [Versões publicadas](https://github.com/neko233-com/wang/releases) · [Exemplos](../../examples/) · [MIT](../../LICENSE)

> **1.0.2** — Esta é a versão do código-fonte, não um anúncio de lançamento. Binários antigos podem não incluir todos os comandos de script desta página.

## Compilar a partir do código-fonte

Instale o Rust estável, o Git e as ferramentas de C da sua plataforma. Abra o PowerShell 7 na raiz de uma cópia do repositório que contenha esses recursos. Mantenha a mesma sessão para os próximos exemplos.

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## Seu primeiro programa

Abra `examples/Hello.wang`. O intervalo não inclui o limite superior. A soma de 0 a 4 produz a saída `hello wang, total = 10`. Em módulos comuns, as instruções terminam com ponto e vírgula.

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

## Wang Script e fluxos de dados

Scripts curtos dispensam a função `main`. O valor da última expressão aparece na saída, a menos que ela termine com ponto e vírgula. Veja como passar argumentos, extrair um campo JSON e numerar linhas.

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

`--input` lê toda a entrada de uma vez; `--each` processa uma linha por vez. Envie dados externos pela entrada padrão ou depois de `--`, sem inseri-los no código. `--check` verifica o programa sem executá-lo, mas não cria um ambiente isolado.

## Biblioteca padrão e dependências

Os pacotes `datetime`, `cron`, `fs` e `io` já vêm incluídos. O suporte a JSON, logs e rede depende do backend. Para usar um pacote externo, indique a URL Git e a tag ou um caminho local em `wang.toml`. Execute `wang get` e guarde o arquivo `wang.lock`.

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## Testes e formatação

Salve o exemplo em `score.test.wang`. O caminho define o grupo. Use `-j 8` para limitar o paralelismo e `--strict` para detectar uma seleção sem testes executáveis.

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

## Distribuição e atualização em tempo de execução

`build-bin --backend native` usa o Cranelift, o único gerador de código nativo. `--backend vm` inclui a máquina virtual. O tipo `int32x4` permite processar quatro inteiros de uma vez, e o pacote integrado `soa` armazena os dados por coluna.

Um aplicativo hospedeiro compatível pode trocar módulos `.wanglib` gerados por `build-lib`. `hot var` preserva o estado selecionado, mas não substitui código nativo arbitrário.

Wasm é [experimental]. A contagem de referências não libera ciclos. Confira a saída e o código de saída em cada plataforma de destino.

## Como contribuir

Ao relatar um erro, inclua versão, sistema, exemplo mínimo e resultado esperado. Você também pode compartilhar um projeto público que use Wang. A documentação detalhada está principalmente em inglês e chinês simplificado.

[Guia completo em inglês](../../README.md) · [Biblioteca padrão](../stdlib.md) · [Editores](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [Relatar um problema](https://github.com/neko233-com/wang/issues)
