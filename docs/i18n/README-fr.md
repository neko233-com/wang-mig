# Wang · Français

[English](../../README.md) · [简体中文](../../README-cn.md) · [繁體中文](README-zh-Hant.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Español](README-es.md) · [Português (Brasil)](README-pt-BR.md) · **Français** · [Deutsch](README-de.md) · [Italiano](README-it.md) · [Русский](README-ru.md) · [Bahasa Indonesia](README-id.md) · [हिन्दी](README-hi.md) · [العربية](README-ar.md)

Wang est un langage de programmation pour les clients de jeux, les services côté serveur et les outils de développement. Vous pouvez tester les règles d’un jeu dans l’interpréteur, puis compiler le code pris en charge en un exécutable natif.

[wang.neko233.com](https://wang.neko233.com/) · [Versions publiées](https://github.com/neko233-com/wang/releases) · [Exemples](../../examples/) · [MIT](../../LICENSE)

> **1.0.4** — Il s’agit de la version des sources et non d’une annonce de publication. Les anciens binaires peuvent ne pas inclure toutes les commandes de script ci-dessous.

## Compiler à partir des sources

Installez Rust stable, Git et les outils C de votre plateforme. Ouvrez PowerShell 7 à la racine d’une copie du dépôt qui contient ces fonctionnalités. Gardez la même session pour les exemples suivants.

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## Premier programme

Ouvrez `examples/Hello.wang`. La borne supérieure est exclue : le programme additionne les entiers de 0 à 4 et affiche `hello wang, total = 10`. Dans un module classique, les instructions se terminent par un point-virgule.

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

## Wang Script et les flux de données

Un script court peut se passer de `main`. La valeur de la dernière expression s’affiche sauf si vous ajoutez un point-virgule. Essayez de passer un argument, d’extraire un champ JSON et de numéroter les lignes.

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

`--input` lit toute l’entrée en mémoire. `--each` traite une ligne à la fois. Transmettez les données externes sur l’entrée standard ou après `--`, sans les insérer dans le code. `--check` vérifie le programme sans l’exécuter, mais ne fournit pas de bac à sable.

## Bibliothèque standard et dépendances

Les paquets `datetime`, `cron`, `fs` et `io` sont intégrés. La prise en charge de JSON, des journaux et du réseau varie selon le moteur. Pour un paquet externe, indiquez dans `wang.toml` une URL Git avec une étiquette ou un chemin local. Lancez `wang get` et conservez `wang.lock`.

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## Tests et mise en forme

Enregistrez cet exemple dans `score.test.wang`. Le chemin détermine le groupe. Limitez le parallélisme avec `-j 8` et utilisez `--strict` pour détecter une sélection vide.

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

## Distribution et rechargement à chaud

`build-bin --backend native` utilise Cranelift, le seul générateur de code natif. `--backend vm` inclut la machine virtuelle. Le type `int32x4` permet de traiter quatre entiers à la fois et le paquet intégré `soa` stocke les données par colonnes.

Un hôte compatible peut remplacer les modules `.wanglib` produits par `build-lib`. `hot var` conserve l’état sélectionné, sans permettre de remplacer du code natif arbitraire.

Wasm reste [experimental]. Le comptage de références ne libère pas les cycles. Vérifiez la sortie et le code de retour sur chaque plateforme cible.

## Contribuer

Pour signaler un bogue, indiquez la version, le système, un exemple minimal et le résultat attendu. Vous pouvez aussi présenter un projet public qui utilise Wang. Les documents détaillés sont principalement en anglais et en chinois simplifié.

[Guide complet en anglais](../../README.md) · [Bibliothèque standard](../stdlib.md) · [Éditeurs](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [Signaler un problème](https://github.com/neko233-com/wang/issues)
