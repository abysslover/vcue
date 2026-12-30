# VCUE (`Video + CUE`)

[English](../../README.md) | [简体中文](README.zh-CN.md) | [हिन्दी](README.hi.md) | [Español](README.es.md) | [العربية](README.ar.md) | [Français](README.fr.md) | [Português](README.pt.md) | **Bahasa Indonesia** | [Русский](README.ru.md) | [Deutsch](README.de.md) | [日本語](README.ja.md) | [Tiếng Việt](README.vi.md) | [한국어](README.ko.md)

**Workbench produksi video AI 100% Rust dalam satu biner (~20 MiB RSS tipikal, tanpa Electron atau WebView).**

Rencanakan bab, kunci lembar karakter multi-sudut, validasi blocking kamera 3D, ulangi pembuatan dan perbaikan frame video secara iteratif, lalu sesuaikan suara dan BGM ke video akhir sebelum mengekspor master BT.709 beserta takarir — dalam satu aplikasi desktop native cepat dan CLI yang bisa diskripkan. Antarmuka bawaan **Inggris** dan **Korea** (`--lang en|ko`).

![Ringkasan VCUE](../assets/vcue-demo.gif)

*Pemutaran demo menggunakan cuplikan sampel 100% sintetis yang dihasilkan dengan LTX-2.5.*

## Tonton & Tinjau di Satu Linimasa

Tinjau bab penuh dengan bentuk gelombang **Voice** dan **Music** tersinkronisasi, naskah yang dapat diklik, kontrol kecepatan (`1x`–`1/8x`), langkah per frame, dan catatan sutradara berkonteks otomatis.

![Tab Watch dengan bentuk gelombang tersinkronisasi](../assets/vcue-watch.png)

## Blocking Spasial 3D & Pemeriksaan Kendala

Tata karakter, properti, dan kamera di panggung 3D tampak atas sebelum memakai GPU. Pemeriksaan langsung memvalidasi kontak tanah, jarak kamera, garis aksi 180 derajat, dan arah pandang, memetakan sudut lembar karakter secara otomatis, serta dapat memicu pass **Blender** eksternal.

![Blocking spasial 3D dan gerbang kendala langsung](../assets/vcue-blocking.png)

## Audio Dialog, BGM Ducking & Mixing Akhir

Siapkan aset suara dan BGM sejak awal, lalu selaraskan dan campurkan mengikuti waktu video akhir setelah tahap perencanaan, pembuatan awal, dan peninjauan berulang: penyaringan WAV, bentuk gelombang dan tingkat kenyaringan per baris, ducking BGM beserta jeda hening, serta ekspor takarir `.srt` UTF-8.

![Tab Audio dengan bentuk gelombang dialog dan wilayah BGM](../assets/vcue-audio.png)

## Perbaikan Berjangkar Frame 4 Langkah

Alih-alih membuat ulang seluruh shot karena beberapa frame rusak, tandai rentang cacat (`M`), pilih frame jangkar bersih sebelum/sesudah, buat ulang hanya jembatan yang rusak, bandingkan sambungan, lalu adopsi hasil terbaik secara non-destruktif (dengan Undo/Redo penuh).

![Tab Video dengan versi shot dan perbaikan 4 langkah](../assets/vcue-video.png)

## Mulai Cepat

```sh
vcue                                # Buka workbench desktop native
vcue --lang en                      # Jalankan dengan bahasa UI tertentu (en | ko)
vcue --root /path/to/project        # Buka workspace yang ada
vcue init-sample --out ./demo       # Buat workspace contoh mandiri
vcue status --root ./demo           # Periksa progres dan penggunaan memori
vcue v4-export --root ./demo        # Ekspor take terpilih + audio campuran ke MP4
vcue export-subtitles --root ./demo # Ekspor takarir UTF-8 .srt
vcue --help                         # Tampilkan semua perintah CLI
```

## Bangun dari Kode Sumber

Prasyarat: **Rust** toolchain dan `ffmpeg` di `PATH`.

```sh
cargo xtask check
cargo xtask test --stale --record
cargo build --release --bin vcue
```

## Dukungan & Lisensi

- **Sponsor:** [GitHub Sponsors](https://github.com/sponsors/abysslover)
- **Lisensi:** [MIT](../../LICENSE)
