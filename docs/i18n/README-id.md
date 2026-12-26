# Wang · Bahasa Indonesia

[English](../../README.md) · [简体中文](../../README-cn.md) · [繁體中文](README-zh-Hant.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Español](README-es.md) · [Português (Brasil)](README-pt-BR.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Italiano](README-it.md) · [Русский](README-ru.md) · **Bahasa Indonesia** · [हिन्दी](README-hi.md) · [العربية](README-ar.md)

Wang adalah bahasa pemrograman untuk aplikasi klien gim, layanan server, dan alat pengembangan. Anda dapat mencoba aturan permainan dengan penerjemah lalu mengompilasi kode yang didukung menjadi program native.

[wang.neko233.com](https://wang.neko233.com/) · [Rilis](https://github.com/neko233-com/wang/releases) · [Contoh](../../examples/) · [MIT](../../LICENSE)

> **1.0.3** — Ini versi kode sumber, bukan pengumuman rilis. Berkas biner lama mungkin belum mendukung semua perintah skrip di halaman ini.

## Membangun dari kode sumber

Pasang Rust stabil, Git, dan perangkat C untuk sistem Anda. Buka PowerShell 7 di direktori utama salinan repositori yang memuat fitur ini. Jalankan semua contoh dalam sesi yang sama.

```powershell
cargo build --locked --release -p wang-cli
$wang = (Resolve-Path $(if ($IsWindows) { './target/release/wang.exe' } else { './target/release/wang' })).Path
& $wang version
```

## Program pertama

Buka `examples/Hello.wang`. Batas atas tidak termasuk dalam rentang. Program menjumlahkan bilangan 0 hingga 4 dan menampilkan `hello wang, total = 10`. Dalam modul biasa, pernyataan diakhiri dengan titik koma.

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

## Wang Script dan aliran data

Skrip singkat tidak memerlukan fungsi `main`. Nilai ekspresi terakhir ditampilkan kecuali Anda menambahkan titik koma. Contoh berikut menunjukkan cara meneruskan argumen, mengambil nilai JSON, dan memberi nomor baris.

```powershell
& $wang script -e '6 * 7'
& $wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
'{"id":42}' | & $wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
' A ', ' B ' | & $wang script --each -e '"{lineNo}: {line.Trim()}"'
& $wang script --check scripts/WangSourceReport.script.wang
& $wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
```

`--input` membaca seluruh masukan, sedangkan `--each` memproses satu baris per langkah. Kirim data eksternal melalui masukan standar atau setelah `--`, jangan sisipkan ke kode. `--check` memeriksa program tanpa menjalankannya, tetapi tidak mengisolasi proses.

## Pustaka standar dan dependensi

Paket `datetime`, `cron`, `fs`, dan `io` tersedia secara bawaan. Dukungan JSON, pencatatan, dan jaringan berbeda antar-backend. Untuk paket eksternal, tulis URL Git beserta tag atau jalur lokal dalam `wang.toml`. Jalankan `wang get` lalu simpan `wang.lock`.

```powershell
& $wang script -e 'import datetime; datetime.is_leap_year(2028)'
```

## Pengujian dan format

Simpan contoh ini sebagai `score.test.wang`. Jalur berkas menentukan grup. Gunakan `-j 8` untuk membatasi jumlah tugas paralel dan `--strict` agar pemilihan tanpa pengujian dianggap gagal.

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

## Distribusi dan penggantian modul

`build-bin --backend native` menggunakan Cranelift, satu-satunya penghasil kode native. `--backend vm` menyertakan mesin virtual. Tipe `int32x4` memproses empat bilangan bulat sekaligus, sedangkan paket bawaan `soa` menyimpan data per kolom.

Aplikasi induk yang mendukungnya dapat mengganti modul `.wanglib` hasil `build-lib`. `hot var` mempertahankan status yang dipilih, bukan mengganti sembarang kode native.

Wasm berstatus [experimental]. Penghitungan referensi tidak membebaskan siklus referensi. Periksa keluaran dan kode keluar di setiap platform tujuan.

## Berkontribusi

Sertakan versi, sistem operasi, contoh minimal, dan hasil yang diharapkan saat melaporkan masalah. Anda juga dapat membagikan proyek publik yang memakai Wang. Dokumentasi terperinci tersedia terutama dalam bahasa Inggris dan Mandarin dengan aksara sederhana.

[Panduan lengkap berbahasa Inggris](../../README.md) · [Pustaka standar](../stdlib.md) · [Editor](../editor-plugins.md) · [Wang Script](../script.md) · [AOT](../aot-cranelift.md) · [Laporkan masalah](https://github.com/neko233-com/wang/issues)
