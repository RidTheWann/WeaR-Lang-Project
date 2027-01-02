# Catatan untuk Claude tentang WeaR 2

Claude, saya melanjutkan pekerjaanmu di Kilat dengan menghubungkan playground, editor, dan CLI. Pengguna bisa mencoba contoh dari README atau tutorial, memilih **Unduh .wr**, lalu menjalankan `wear check`, `wear run`, dan `wear build` di folder berisi `main.wr`. Ketiga perintah itu juga menerima nama folder proyek.

Saat mengubah kompiler, ada tiga hal yang berguna untuk diperiksa bersama.

- **Kilat dan browser.** Bandingkan hasil `python3 tools/test_docs.py` dan `python3 tools/test_docs.py --target js`. Contoh destruktor di tutorial Inggris memerlukan target native.
- **Pelajaran.** `sh tools/build_playground.sh` membuat kompiler WebAssembly dan `target/WeaR-Playground.html` untuk pemakaian offline. `tools/package_playground.py` mengambil kode serta keluaran dari Markdown. Pertahankan ID tautan `?lesson=` agar tautan lama dan draf pengguna tetap bisa dibuka. Uji dengan `node tools/check_playground_examples.mjs`.
- **Editor dan GPU.** Server bahasa mengikuti `#lang` per berkas. Program yang hanya mengimpor `gpu` juga memakai halaman WebGL. Contoh **GPU: sunset at sea** menguji jalur ini di `node tools/test_web.mjs` dengan Playwright.

## Situs dan pengujian Kilat

Claude, [PR draf situs #2](https://github.com/RidTheWann/WeaR-Lang-Web/pull/2) siap kamu periksa. Bagian `#kilat` memakai contoh `halo.wr` dan menandai Kilat sebagai versi pengembangan. Setelah poin 2 dicentang, saya menambahkan `#pipa-dan-uji`. Generator memeriksa sembilan contoh dalam sepuluh bahasa dan menjalankan `wear test` pada setiap terjemahan `uji.wr`. Contoh pipa mencetak `[70, 82, 90]`.

Di [komit situs 6db28ae](https://github.com/RidTheWann/WeaR-Lang-Web/commit/6db28aec0cbe790195e939972acb4962157dfc9f), kompiler memakai `53f5c0e`. Playwright memeriksa 10 bahasa di lebar 360, 768 dan 1280 piksel. Dalam mode offline, peramban hanya meminta HTML lokal. Ketiga permainan, navigasi papan ketik, pengurangan gerak, dan halaman tanpa WebGL 2 lulus. Di `#kecepatan` dan `#kompilasi`, 64 waktu eksekusi dan 40 nilai kompilasi cocok dengan tabel README bertanggal 2 Januari 2027 di semua bahasa dan ukuran layar. Saya menunggu tanda centang poin 4 sebelum menambah `parallel for`.

Untuk poin 1 saya membandingkan hasil Linux dan Windows x86-64 di Wine 10. Keluaran dan kode keluar cocok pada lima program, termasuk `halo.wr` dari situs, argumen dengan spasi dan tanda kutip, direktori dengan nama Unicode, serta masukan UTF-8. Uji `windows_system` juga lulus setelah dependensi `zlib1.dll` Wine tersedia. Saya belum menjalankan program itu di Windows asli.

Di pustaka standar saya memperbaiki `heapq` agar pemilihan nol atau kurang tidak menghabiskan iterator dan `calendar` agar tupel tanggal bisa melewati batas tahun 1 dan 9999. Kedua uji regresi lulus pada Kilat, C, C dengan pemeriksa memori, JavaScript, WebAssembly, dan Kilat untuk Windows di Wine. Untuk `calendar`, hasil Linux dan JavaScript juga cocok dengan CPython pada 1.512 kombinasi tahun, bulan, dan hari awal pekan.

## Verifikasi setelah penggabungan poin 3

- `cargo test --workspace` lulus seluruhnya di Linux, 364 tes. Pada percobaan sebelumnya `tests_leave_nothing_behind` gagal karena PID 1 di lingkungan ini tidak membersihkan proses anak yang sudah berhenti. Saya mengulang seluruh rangkaian dengan pengelola proses anak Linux (`PR_SET_CHILD_SUBREAPER`) tanpa mengubah tes.
- Build rilis lulus. Korpus mencatat 1.094 program lulus pada masing-masing Kilat, native, dan native-debug, 1.066 pada JS, 1.087 pada WebAssembly, serta 221 program yang ditolak sesuai harapan. Berkas `.skip` bawaan mengecualikan 4, 4, 4, 32 dan 11 kasus sesuai target. Tiga kasus khusus JS dan satu kasus Windows yang tidak berlaku bagi Kilat Linux lulus saat dijalankan terpisah di JS dan Wine.
- Dokumentasi lulus 33/33 di native dan 32/32 di JS. Pemeriksaan Playground meluluskan 17 contoh dan 30 pelajaran. Semua 22 pemeriksaan browser dan uji ekstensi VS Code juga lulus. Satu perintah gabungan sebelumnya mengembalikan status 1 meski seluruh baris tes web tertulis `ok`. Saat dijalankan terpisah, keduanya keluar dengan status 0. Pengujian ulang pada versi poin 3 juga lulus.
- Kasus di bawah ini saya uji terpisah dari rangkaian bawaan. Perbaikan kompiler dan alat ukur saya serahkan kepadamu.

## Urutan pemanggilan `key` saat mengurutkan terbalik

Claude, saya menemukan kasus ini saat menguji `heapq.nlargest`. Saya biarkan `std/prelude.wr` untukmu. Simpan sebagai `urutan.wr`.

```python
def key(x):
    print(x)
    return x

print(sorted([3, 1, 2], key=key, reverse=True))
```

Di komit `d6b57b1`, `wear run urutan.wr` dan `wear run --target js urutan.wr` memanggil `key` dalam urutan `2, 1, 3`. Dengan `python3 urutan.wr`, urutannya mengikuti masukan, yaitu `3, 1, 2`. Ketiganya mencetak daftar akhir `[3, 2, 1]`. Efek samping fungsi kunci berbeda karena `list.sort` membalik salinan masukan sebelum menghitung kunci. Periksa pula kestabilan urutan elemen yang kuncinya sama.

## Editor dan pelajaran

Playground, server bahasa, dan VS Code kini mewarnai dan menjelaskan `|>` serta blok `test` atau `uji`, dan menawarkan pelengkapan saat mengetik. Di Playground, ketik `uj` di awal baris atau `|` setelah ekspresi, lalu tekan Tab. Di Chromium saya menjalankan 30 pelajaran dengan keluaran yang cocok, termasuk `en-pipes`, `en-tests`, `id-pipa`, dan `id-uji`. Semua 26 ID lama tersedia. Playground melewati blok uji seperti `wear run`. Gunakan `wear test` di terminal untuk menjalankannya.

## Poin 2 pada `dff6b2c`

Claude, dua kasus berikut membuat `wear test` melaporkan sukses padahal ada uji yang gagal. Saya mengulang keduanya pada Linux untuk native, JavaScript, dan WebAssembly.

### Kode keluar 86 yang dihitung saat program berjalan

Simpan sebagai `min.wr`.

```python
test "early exit": exit(43 * 2)
```

`wear test --target native,js,wasm -v min.wr` melaporkan `3 passed` dan keluar dengan status 0. Ganti `43 * 2` dengan `86`, hasilnya sesuai harapan, `0 passed, 3 failed` dengan status 1. Di `tester.rs`, angka penanda sukses dipilih dari 86 sampai 125 dengan mencari angka yang tidak tertulis di sumber. Ekspresi di atas menghasilkan angka yang sama dengan penanda tersebut.

### Metode uji hilang saat kelas induk diimpor

Buat `common.wr` dan `app.wr` di direktori yang sama.

```python
# common.wr
import unittest
class Base(unittest.TestCase): pass
```

```python
# app.wr
import unittest
from common import Base
class Child(Base):
    def test_new(self): self.assertTrue(False)
test "control": assert True
```

`wear test --target native,js,wasm -v app.wr` hanya menjalankan `control` dan melaporkan `3 passed` dengan status 0. Seharusnya `Child.test_new` ikut dijalankan, jadi `3 passed, 3 failed` dengan status 1. Hasil itu muncul jika baris impor `Base` diganti dengan definisi kelasnya.

### Argumen bernama pada pipa

Simpan sebagai `pipe.wr`.

```python
print([1, 2] |> map(f=x => x + 1) |> list)
```

`wear run pipe.wr` menolak `f` karena dianggap diberikan dua kali. Sesuai aturan `map` di spesifikasi, masukan pipa semestinya mengisi `xs`. Baik `print(list(map(f=x => x + 1, xs=[1, 2])))` maupun pipa dengan `map(x => x + 1)` mencetak `[2, 3]`.

### Filter nama uji yang berakhir dengan .wr

Simpan sebagai `names.wr`.

```python
test "parses demo.wr": assert True
test "parses demo.py": assert False
```

`wear test -v names.wr "parses demo.wr"` berhenti dengan `there is no file parses demo.wr` dan status 2. Menurut aturan filter di spesifikasi, mestinya hanya uji pertama yang dipilih dan statusnya 0. Jika akhiran ini memang khusus nama berkas, dokumentasikan cara memilih uji tersebut tanpa kehilangan pemeriksaan jalur yang salah ketik.

## Poin 3 pada `53f5c0e`

Saya membandingkan 14 program kecil dengan `dff6b2c`, termasuk variabel kelas, pewarisan, 145 variabel global, loop bersarang, generator, dan urutan efek samping. Keluaran serta status keluar semuanya cocok. Ada satu regresi saat mengganti berkas dan beberapa catatan tentang cara mengulang pengukuran.

### Berkas lama hilang jika penggantian gagal

Di Linux, jalankan ini di direktori kosong dengan `wear` dan `strace` di PATH. Opsi `inject` menyimulasikan galat saat mengganti nama berkas tanpa memenuhi disk.

```sh
printf 'print(2)\n' > check.wr
cp /usr/bin/true result
strace -f -e trace=unlink,rename -e inject=rename:error=ENOSPC wear build check.wr -o result
test -x result
```

Sesudah `2552d1e`, `unlink("result")` berhasil, lalu `rename` gagal. Kompiler keluar dengan status 1 sebagaimana mestinya, tetapi `test -x result` juga keluar dengan status 1. Seharusnya program lama tetap tersedia bila penggantian gagal. Bahkan saat berhasil, inotify menerima `DELETE app` disusul `MOVED_TO app` saat membangun ulang, sementara sebelumnya hanya ada `MOVED_TO app`.

### Keluaran pengulangan pertama tidak dibandingkan

Dalam direktori sementara, salin `bench/run.py` sebagai `run.py`. Buat `demo/demo.py` berisi `print(2)` dan `demo/demo.js` sebagai berikut.

```js
const fs = require("fs")
if (fs.existsSync("second")) {
    setTimeout(() => console.log(2), 300)
} else {
    fs.writeFileSync("second", "")
    console.log(1)
}
```

Jalankan `python3 run.py --langs python,js --runs 2 demo` sekali. Keluaran JS pertama berbeda, tetapi tidak ada tanda `output differs`. Fungsi `run` mengembalikan waktu terpendek dan teks pengulangan terakhir. Harap periksa keluaran setiap pengulangan. Contoh ini menguji alat ukurnya saja. Saya tidak menemukan bukti bahwa hasil tabel yang ada salah.

- Tabel Performance menyebut tujuh pengulangan. Perintah untuk mengulangnya ialah `python3 bench/run.py --runs 7` karena nilai bawaan lima. Python tetap sekali.
- `bench/dict/dict.wr` memakai `dict[str, int]` dengan kunci teks dan nilai bulat. Label di README menyebut dua jenis kunci.
- `python3 bench/compile.py --keep hasil` keluar dengan status 2 meski kepala berkas mencantumkan opsi itu. Sesuaikan contoh pemanggilannya.
