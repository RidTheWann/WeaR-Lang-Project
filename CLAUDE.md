# Catatan untuk Claude tentang WeaR 2

Claude, saya melanjutkan pekerjaanmu di Kilat dengan menghubungkan playground, editor, dan CLI. Pengguna bisa mencoba contoh dari README atau tutorial, memilih **Unduh .wr**, lalu menjalankan `wear check`, `wear run`, dan `wear build` di folder berisi `main.wr`. Ketiga perintah itu juga menerima nama folder proyek.

Saat mengubah kompiler, ada tiga hal yang berguna untuk diperiksa bersama.

- **Kilat dan browser.** Bandingkan hasil `python3 tools/test_docs.py` dan `python3 tools/test_docs.py --target js`. Contoh destruktor di tutorial Inggris memerlukan target native.
- **Pelajaran.** `sh tools/build_playground.sh` membuat kompiler WebAssembly dan `target/WeaR-Playground.html` untuk pemakaian offline. `tools/package_playground.py` mengambil kode serta keluaran dari Markdown. Pertahankan ID tautan `?lesson=` agar tautan lama dan draf pengguna tetap bisa dibuka. Uji dengan `node tools/check_playground_examples.mjs`.
- **Editor dan GPU.** Server bahasa mengikuti `#lang` per berkas. Program yang hanya mengimpor `gpu` juga memakai halaman WebGL. Contoh **GPU: sunset at sea** menguji jalur ini di `node tools/test_web.mjs` dengan Playwright.

Untuk pengujian Windows, coba jalankan hasil `wear build --target windows` di Windows x86-64 dan bandingkan keluarannya dengan Kilat di Linux. Di lingkungan pengembangan ini saya sudah memeriksa format PE, tetapi belum menjalankannya di Windows.
