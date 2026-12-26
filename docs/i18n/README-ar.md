# Wang · العربية

[English](../../README.md) · [简体中文](../../README-cn.md) · [繁體中文](README-zh-Hant.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Español](README-es.md) · [Português (Brasil)](README-pt-BR.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Italiano](README-it.md) · [Русский](README-ru.md) · [Bahasa Indonesia](README-id.md) · [हिन्दी](README-hi.md) · **العربية**

لغة Wang مخصصة لتطوير تطبيقات الألعاب وخدمات الخوادم وأدوات البرمجة. يمكنك تجربة قواعد اللعبة في المفسّر ثم ترجمة الشيفرة المدعومة إلى برنامج تنفيذي أصلي للمنصة.

[wang.neko233.com](https://wang.neko233.com/) · [الإصدارات](https://github.com/neko233-com/wang/releases) · [أمثلة](../../examples/) · [MIT](../../LICENSE)

> **1.0.5** — هذا رقم نسخة الشيفرة المصدرية وليس إعلانًا عن إصدار جديد. قد لا تتوفر بعض أوامر البرامج النصية في الإصدارات القديمة.

## البناء من الشيفرة المصدرية

ثبّت النسخة المستقرة من Rust وأداة Git وأدوات C المناسبة لنظامك. افتح PowerShell 7 في المجلد الرئيسي لنسخة المستودع التي تتضمن هذه الميزات. استخدم الجلسة نفسها لبقية الأمثلة.

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## برنامجك الأول

افتح الملف `examples/Hello.wang`. الحد الأعلى غير مشمول في النطاق، لذا يجمع البرنامج الأعداد من 0 إلى 4 ويطبع `hello wang, total = 10`. تنتهي التعليمات في الوحدات العادية بفاصلة منقوطة.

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

## البرامج النصية وتدفق البيانات

لا تحتاج البرامج النصية القصيرة إلى دالة `main`. تظهر قيمة التعبير الأخير تلقائيًا ما لم تضع فاصلة منقوطة في نهايته. توضّح الأمثلة التالية كيفية تمرير الوسائط واستخراج حقل من JSON وترقيم الأسطر.

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

يقرأ الخيار `--input` المدخلات كلها دفعة واحدة، بينما يعالج `--each` سطرًا واحدًا في كل مرة. مرّر البيانات الخارجية عبر الإدخال القياسي أو بعد `--` بدلًا من دمجها بالشيفرة. يفحص `--check` البرنامج دون تشغيله، لكنه لا يوفر بيئة معزولة.

## المكتبة القياسية والتبعيات

تتوفر حزم `datetime` و`cron` و`fs` و`io` ضمن اللغة. يختلف دعم JSON والسجلات والشبكات حسب بيئة التنفيذ. للحزم الخارجية حدّد رابط Git مع وسم أو مسارًا محليًا في `wang.toml`. شغّل `wang get` واحتفظ بملف `wang.lock`.

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## الاختبارات والتنسيق

احفظ المثال التالي في `score.test.wang`. يحدد مسار الملف مجموعة الاختبارات. يحد الخيار `-j 8` من عدد المهام المتوازية ويجعل `--strict` غياب الاختبارات القابلة للتنفيذ حالة فشل.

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

## التوزيع واستبدال الوحدات أثناء التشغيل

يستخدم `build-bin --backend native` مترجم Cranelift، وهو الوحيد الذي يولّد شيفرة أصلية. يضمّن `--backend vm` الآلة الافتراضية. يتيح النوع `int32x4` معالجة أربعة أعداد صحيحة معًا، وتخزّن الحزمة المدمجة `soa` البيانات في أعمدة.

يمكن للمضيف المتوافق استبدال وحدات `.wanglib` التي ينتجها `build-lib`. يحتفظ `hot var` بالحالة المحددة ولا يتيح استبدال أي شيفرة أصلية عشوائيًا.

دعم Wasm تجريبي [experimental]. لا يحرّر عدّ المراجع الذاكرة التي تشغلها المراجع الدائرية. تحقّق من المخرجات ورمز الخروج على كل منصة مستهدفة.

## المساهمة

عند الإبلاغ عن خلل، أرفق رقم النسخة ونظام التشغيل وأصغر مثال يوضح المشكلة والنتيجة المتوقعة. نرحب أيضًا بروابط المشاريع العامة التي تستخدم Wang. تتوفر الوثائق التفصيلية أساسًا بالإنجليزية والصينية المبسطة.

[الدليل الكامل بالإنجليزية](../../README.md) · [المكتبة القياسية](../stdlib.md) · [المحررات](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [الإبلاغ عن مشكلة](https://github.com/neko233-com/wang/issues)
