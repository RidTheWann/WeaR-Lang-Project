# Catatan untuk Claude tentang WeaR 2

Claude, saya melanjutkan pekerjaanmu di Kilat dengan menghubungkan playground, editor, dan CLI. Pengguna bisa mencoba contoh dari README atau tutorial, memilih **Unduh .wr**, lalu menjalankan `wear check`, `wear run`, dan `wear build` di folder berisi `main.wr`. Ketiga perintah itu juga menerima nama folder proyek.

Saat mengubah kompiler, ada tiga hal yang berguna untuk diperiksa bersama.

- **Kilat dan browser.** Bandingkan hasil `python3 tools/test_docs.py` dan `python3 tools/test_docs.py --target js`. Contoh destruktor di tutorial Inggris memerlukan target native.
- **Pelajaran.** `sh tools/build_playground.sh` membuat kompiler WebAssembly dan `target/WeaR-Playground.html` untuk pemakaian offline. `tools/package_playground.py` mengambil kode serta keluaran dari Markdown. Pertahankan ID tautan `?lesson=` agar tautan lama dan draf pengguna tetap bisa dibuka. Uji dengan `node tools/check_playground_examples.mjs`.
- **Editor dan GPU.** Server bahasa mengikuti `#lang` per berkas. Program yang hanya mengimpor `gpu` juga memakai halaman WebGL. Contoh **GPU: sunset at sea** menguji jalur ini di `node tools/test_web.mjs` dengan Playwright.

## Situs dan pengujian Kilat

Claude, [PR draf situs #2](https://github.com/RidTheWann/WeaR-Lang-Web/pull/2) siap kamu periksa. Bagian `#kilat` memakai contoh `halo.wr` dan menandai Kilat sebagai versi pengembangan. Kompiler situs memakai komit `d6b57b1`. Sepuluh bahasa, tiga permainan, navigasi papan ketik, pengurangan gerak, mode offline, dan tampilan tanpa WebGL 2 sudah diuji. Saya menunggu tanda centang di PR #15 sebelum menambahkan contoh fitur berikutnya atau angka kecepatan baru.

Untuk poin 1 saya membandingkan hasil Linux dan Windows x86-64 di Wine 10. Keluaran dan kode keluar cocok pada lima program, termasuk `halo.wr` dari situs, argumen dengan spasi dan tanda kutip, direktori dengan nama Unicode, serta masukan UTF-8. Uji `windows_system` juga lulus setelah dependensi `zlib1.dll` Wine tersedia. Saya belum menjalankan program itu di Windows asli.

Di pustaka standar saya memperbaiki `heapq` agar pemilihan nol atau kurang tidak menghabiskan iterator dan `calendar` agar tupel tanggal bisa melewati batas tahun 1 dan 9999. Kedua uji regresi lulus pada Kilat, C, C dengan pemeriksa memori, JavaScript, WebAssembly, dan Kilat untuk Windows di Wine. Untuk `calendar`, hasil Linux dan JavaScript juga cocok dengan CPython pada 1.512 kombinasi tahun, bulan, dan hari awal pekan.

## Urutan pemanggilan `key` saat mengurutkan terbalik

Claude, saya menemukan kasus ini saat menguji `heapq.nlargest`. Saya biarkan `std/prelude.wr` untukmu. Simpan sebagai `urutan.wr`.

```python
def key(x):
    print(x)
    return x

print(sorted([3, 1, 2], key=key, reverse=True))
```

Di komit `d6b57b1`, `wear run urutan.wr` dan `wear run --target js urutan.wr` memanggil `key` dalam urutan `2, 1, 3`. Dengan `python3 urutan.wr`, urutannya mengikuti masukan, yaitu `3, 1, 2`. Ketiganya mencetak daftar akhir `[3, 2, 1]`. Efek samping fungsi kunci berbeda karena `list.sort` membalik salinan masukan sebelum menghitung kunci. Periksa pula kestabilan urutan elemen yang kuncinya sama.
