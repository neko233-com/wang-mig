# Wang · हिन्दी

[English](../../README.md) · [简体中文](../../README-cn.md) · [繁體中文](README-zh-Hant.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Español](README-es.md) · [Português (Brasil)](README-pt-BR.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Italiano](README-it.md) · [Русский](README-ru.md) · [Bahasa Indonesia](README-id.md) · **हिन्दी** · [العربية](README-ar.md)

Wang गेम क्लाइंट, सर्वर सेवाओं और डेवलपमेंट टूल के लिए एक प्रोग्रामिंग भाषा है। आप इंटरप्रेटर में खेल के नियम आज़मा सकते हैं और समर्थित कोड को नेटिव प्रोग्राम में कंपाइल कर सकते हैं।

[wang.neko233.com](https://wang.neko233.com/) · [रिलीज़](https://github.com/neko233-com/wang/releases) · [उदाहरण](../../examples/) · [MIT](../../LICENSE)

> **1.0.4** — यह स्रोत कोड का संस्करण है, नई रिलीज़ की घोषणा नहीं। पुराने बाइनरी में नीचे दिए गए कुछ स्क्रिप्ट कमांड उपलब्ध नहीं हो सकते।

## स्रोत से बिल्ड करें

Rust का स्थिर संस्करण, Git और अपने सिस्टम के लिए C टूल इंस्टॉल करें। इन सुविधाओं वाली रिपॉज़िटरी के मुख्य फ़ोल्डर में PowerShell 7 खोलें। सभी उदाहरण उसी सत्र में चलाएँ।

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## पहला प्रोग्राम

`examples/Hello.wang` खोलें। रेंज में अंतिम सीमा शामिल नहीं होती, इसलिए प्रोग्राम 0 से 4 तक की संख्याएँ जोड़कर `hello wang, total = 10` दिखाता है। सामान्य मॉड्यूल में स्टेटमेंट के अंत में सेमीकोलन लगाएँ।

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

## Wang Script और डेटा पाइपलाइन

छोटी स्क्रिप्ट के लिए `main` ज़रूरी नहीं है। आखिरी एक्सप्रेशन का मान अपने आप दिखता है। इसे रोकने के लिए अंत में सेमीकोलन लगाएँ। इन उदाहरणों में आर्ग्युमेंट देना, JSON फ़ील्ड पढ़ना और पंक्तियों को क्रमांक देना दिखाया गया है।

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

`--input` पूरा इनपुट एक साथ पढ़ता है। `--each` एक बार में एक पंक्ति लेता है। बाहरी डेटा को कोड में जोड़ने के बजाय मानक इनपुट से या `--` के बाद दें। `--check` बिना चलाए जाँच करता है, लेकिन यह सैंडबॉक्स नहीं है।

## मानक लाइब्रेरी और निर्भरताएँ

`datetime`, `cron`, `fs` और `io` पहले से शामिल हैं। JSON, लॉग और नेटवर्क का समर्थन अलग-अलग बैकएंड पर अलग हो सकता है। बाहरी पैकेज के लिए `wang.toml` में Git URL और टैग या स्थानीय पथ दें। `wang get` चलाएँ और `wang.lock` फ़ाइल रखें।

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## टेस्ट और फ़ॉर्मैट

यह कोड `score.test.wang` में सेव करें। फ़ाइल का पथ टेस्ट समूह तय करता है। एक साथ चलने वाले कामों की संख्या `-j 8` से सीमित करें। `--strict` का उपयोग करने पर एक भी टेस्ट न मिलने को विफलता माना जाता है।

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

## वितरण और मॉड्यूल बदलना

`build-bin --backend native` में Cranelift का उपयोग होता है। यही एकमात्र नेटिव कोड जनरेटर है। `--backend vm` वर्चुअल मशीन को पैकेज में शामिल करता है। `int32x4` से एक साथ चार पूर्णांकों पर गणना कर सकते हैं। बिल्ट-इन पैकेज `soa` डेटा को कॉलम में रखता है।

समर्थित होस्ट में `build-lib` से बने `.wanglib` मॉड्यूल बदले जा सकते हैं। `hot var` चुनी हुई स्थिति बनाए रखता है। इससे मनचाहा नेटिव कोड नहीं बदला जा सकता।

Wasm की स्थिति [experimental] है। रेफ़रेंस काउंटिंग चक्रीय संदर्भों को मुक्त नहीं करती। हर लक्ष्य प्लेटफ़ॉर्म पर आउटपुट और एग्ज़िट कोड की जाँच करें।

## योगदान दें

समस्या बताते समय संस्करण, ऑपरेटिंग सिस्टम, छोटा उदाहरण और अपेक्षित परिणाम शामिल करें। आप Wang का इस्तेमाल करने वाले सार्वजनिक प्रोजेक्ट की जानकारी भी दे सकते हैं। विस्तृत दस्तावेज़ मुख्य रूप से अंग्रेज़ी और सरलीकृत चीनी में हैं।

[अंग्रेज़ी में विस्तृत गाइड](../../README.md) · [मानक लाइब्रेरी](../stdlib.md) · [एडिटर](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [समस्या दर्ज करें](https://github.com/neko233-com/wang/issues)
