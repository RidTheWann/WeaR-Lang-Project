# Belajar WeaR

WeaR adalah bahasa pemrograman bertipe statis yang ditulis semudah Python, dikompilasi menjadi program native, dan bisa
juga dijalankan di browser. Kata kuncinya boleh bahasa Indonesia, bahasa Inggris, atau campuran keduanya.

Pilih **Coba di playground** lalu tekan **Jalankan**. Bandingkan hasilnya dengan contoh, lalu ubah kodenya.
Browser menyimpan perubahan setiap pelajaran secara terpisah. Untuk contoh yang membaca dan menulis berkas, gunakan kompiler lokal.

## 1. Program pertama

Simpan sebagai `halo.wr`, lalu jalankan `wear run halo.wr`.

```wear
nama = "Budi"
cetak "Halo, " + nama + "!"
print(f"Nama itu punya {len(nama)} huruf.")
```
```hasil
Halo, Budi!
Nama itu punya 4 huruf.
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-halo "Program pertama")

`cetak` dan `print` adalah hal yang sama. `f"..."` menyisipkan nilai ke dalam teks.

## 2. Variabel dan tipe

Tipe tidak perlu ditulis, tetapi selalu ada dan diperiksa sebelum program berjalan.

```wear
umur = 17              # int
tinggi = 1.72          # float
aktif = benar          # bool
kota: str = "Bandung"  # tipe boleh ditulis
umur += 1
cetak umur, tinggi, aktif, kota
cetak 7 / 2, 7 div 2, 7 % 2, 2 ** 10
```
```hasil
18 1.72 true Bandung
3.5 3 1 1024
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-tipe "Variabel dan tipe")

`/` selalu menghasilkan pecahan; `div` atau `//` adalah pembagian bulat. Komentar diawali `#`.

## 3. Percabangan dan perulangan

Blok ditulis dengan indentasi seperti Python, atau dengan kurung kurawal.

```wear
nilai = 85
jika nilai >= 90:
    cetak "A"
tapi_jika nilai >= 80:
    cetak "B"
lainnya:
    cetak "C"

untuk i dalam range(3):
    cetak "putaran", i

var n = 3
selama (n > 0) {
    n -= 1
}
cetak "n sekarang", n
```
```hasil
B
putaran 0
putaran 1
putaran 2
n sekarang 0
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-perulangan "Percabangan dan perulangan")

## 4. Fungsi

Parameter tanpa tipe membuat fungsi bisa dipakai untuk banyak tipe. Setiap kombinasi tipe dikompilasi sendiri, jadi tidak
ada biaya saat program berjalan.

```wear
fungsi tambah(a, b):
    kembalikan a + b

fungsi luas(panjang: float, lebar: float = 1) -> float:
    kembalikan panjang * lebar

cetak tambah(2, 3)
cetak tambah("ab", "cd")
cetak luas(4, lebar=2.5)

kuadrat = x => x * x
cetak [kuadrat(i) untuk i dalam range(5)]
```
```hasil
5
abcd
10.0
[0, 1, 4, 9, 16]
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-fungsi "Fungsi")

## 5. List, dict, dan set

```wear
buah = ["apel", "jeruk", "mangga"]
buah.append("pisang")
cetak buah[0], buah[-1], len(buah)
cetak buah[1:3]

stok = {"apel": 3, "jeruk": 0}
stok["mangga"] = 7
untuk nama, jumlah_stok dalam stok.items():
    jika jumlah_stok > 0:
        cetak f"{nama}: {jumlah_stok}"
cetak stok.get("durian", 0)

unik = {3, 1, 3, 2}
cetak len(unik), 2 dalam unik
cetak sorted([5, 2, 9], reverse=benar)
```
```hasil
apel pisang 4
['jeruk', 'mangga']
apel: 3
mangga: 7
0
3 true
[9, 5, 2]
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-koleksi "List, dict, dan set")

## 6. Nilai yang mungkin tidak ada

Tipe dengan tanda tanya, misalnya `str?`, bisa berisi `kosong`. Compiler memberi peringatan di tempat nilai seperti itu dipakai
tanpa diperiksa; dengan `wear run --strict` programnya ditolak, sehingga kesalahan "null" tidak mungkin terjadi saat program berjalan.

```wear
fungsi cari(data: dict[str, int], kunci: str) -> int?:
    kembalikan data.get(kunci)

umur = {"Budi": 17}
hasil = cari(umur, "Budi")
jika hasil bukan kosong:
    cetak "tahun depan", hasil + 1
cetak cari(umur, "Siti") ?? -1
```
```hasil
tahun depan 18
-1
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-kosong "Nilai opsional")

Cukup sekali periksa: `jika`, `selama`, `pastikan`, `dan`, serta `kembalikan` lebih awal semuanya dihitung, juga untuk atribut seperti
`simpul.lanjut`. Variabel yang dimulai dengan `kosong` otomatis bertipe `T?`, dan satu list boleh berisi objek dari beberapa kelas turunan.

```wear
kelas Bentuk:
    fungsi luas(diri): lempar NotImplementedError
kelas Persegi(Bentuk):
    fungsi __init__(diri, sisi): diri.sisi = sisi
    fungsi luas(diri): kembalikan diri.sisi ** 2
kelas Lingkaran(Bentuk):
    fungsi __init__(diri, r): diri.r = r
    fungsi luas(diri): kembalikan 3 * diri.r ** 2

fungsi terbesar(semua_bentuk):
    juara = kosong
    untuk b dalam semua_bentuk:
        jika juara adalah kosong atau b.luas() > juara.luas(): juara = b
    kembalikan juara

juara = terbesar([Persegi(3), Lingkaran(2), Persegi(1)])
jika juara bukan kosong: cetak juara.luas()
jika isinstance(juara, Lingkaran): cetak "jari-jari", juara.r
```
```hasil
12
jari-jari 2
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-bentuk "Membandingkan bentuk")

## 7. Struktur, kelas, dan pilihan

`struktur` adalah nilai (disalin saat ditugaskan, sangat cepat). `kelas` adalah objek yang dipakai bersama dan bisa diwarisi.

```wear
struktur Titik:
    x: float = 0
    y: float = 0
    fungsi __add__(diri, lain: Titik):
        kembalikan Titik(diri.x + lain.x, diri.y + lain.y)

kelas Hewan:
    nama: str
    fungsi suara(diri) -> str: kembalikan "..."
    fungsi sapa(diri): cetak f"{diri.nama}: {diri.suara()}"

kelas Kucing(Hewan):
    fungsi suara(diri): kembalikan "meong"

cetak Titik(1, 2) + Titik(3, 4)
untuk h dalam [Hewan("Ikan"), Kucing("Oyen")]:
    h.sapa()

pilihan Bentuk:
    Lingkaran(r: float)
    Persegi(sisi: float)

fungsi luas(b: Bentuk) -> float:
    cocokkan b:
        kasus Lingkaran(r): kembalikan 3.14 * r * r
        kasus Persegi(sisi): kembalikan sisi * sisi

cetak luas(Lingkaran(10)), luas(Persegi(3))
```
```hasil
Titik(x=4.0, y=6.0)
Ikan: ...
Oyen: meong
314.0 9.0
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-struktur "Struktur, kelas, dan pilihan")

Kalau ada kasus yang terlupa di `cocokkan`, compiler akan menyebutkannya.

## 8. Kesalahan

```wear
kelas SaldoKurang(Error):
    lewati

fungsi tarik(saldo: int, jumlah_uang: int) -> int:
    jika jumlah_uang > saldo:
        lempar SaldoKurang(f"butuh {jumlah_uang - saldo} lagi")
    kembalikan saldo - jumlah_uang

coba:
    cetak tarik(100, 30)
    cetak tarik(100, 150)
tangkap SaldoKurang sebagai e:
    cetak "gagal:", e.message
akhirnya:
    cetak "selesai"
```
```hasil
70
gagal: butuh 50 lagi
selesai
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-galat "Menangani kesalahan")

## 9. Memori

Tidak ada garbage collector dan tidak ada `free`. Compiler tahu kapan nilai terakhir kali dipakai dan melepaskannya saat itu
juga, jadi tidak ada jeda. Yang perlu diingat hanya satu: dua objek yang saling menunjuk tidak pernah dilepas, kecuali salah satu
arahnya `lemah`:

```wear
kelas Simpul:
    nama: str
    anak: list[Simpul] = []
    induk: lemah Simpul? = kosong

akar = Simpul("akar")
daun = Simpul("daun")
akar.anak.append(daun)
daun.induk = akar
cetak daun.induk?.nama
```
```hasil
akar
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-memori "Memori")

Program yang dijalankan dengan `wear run --debug` melaporkan objek yang bocor.

## 10. Modul

```wear
import math
import random
import json

random.seed(1)
cetak math.sqrt(16), round(math.pi, 3)
data = json.loads('{"nama": "Oyen", "umur": 3}')
cetak data["nama"], int(data["umur"]) + 1
cetak json.dumps({"nama": "Belang", "umur": 2, "warna": ["putih", "hitam"]})
```
```hasil
4.0 3.142
Oyen 4
{"nama": "Belang", "umur": 2, "warna": ["putih", "hitam"]}
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-modul "Modul")

Berkas sendiri juga modul: `import alat` membaca `alat.wr` di folder yang sama, lalu dipakai sebagai `alat.fungsi_ku()`. Paket buatan orang lain
ditambahkan dengan `wear add pemilik/repo`, lalu diimpor dengan cara yang sama.

## 11. Bagi yang sudah kenal Python

Banyak hal dari Python bisa langsung dipakai: generator (`hasilkan`), `*args`, `:=`, `dengan`, dekorator seperti `@cache` dan `@dataclass`,
beberapa kelas induk, `kelas Setelan(dict)`, `__getattr__`, serta pustaka `itertools`, `functools`, `collections`, `heapq`, `datetime`, `re`, `json`, `csv`,
`argparse`, `logging` dan `unittest`.

```wear
impor math
dari itertools impor islice

fungsi bilangan():
    n = 0
    selama benar:
        hasilkan n
        n += 1

fungsi gabung(*bagian, pemisah="-"): kembalikan pemisah.join(bagian)

cetak list(islice(bilangan(), 5)), jumlah(x * x untuk x dalam range(4))
cetak gabung("a", "b", "c"), gabung(*["x", "y"], pemisah="+")
pertama, *sisa = [3, 1, 2]
cetak pertama, sisa, "%s=%05.1f" % ("pi", math.pi)
```
```hasil
[0, 1, 2, 3, 4] 14
a-b-c x+y
3 [1, 2] pi=003.1
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-python "Dari Python ke WeaR")

Yang berbeda:

| Di Python | Di WeaR |
|---|---|
| Apa saja bisa `None` | Hanya `T?` yang bisa kosong. Tanpa pemeriksaan ada peringatan, dan jika ternyata kosong program menimbulkan `TypeError` atau `AttributeError` seperti Python; dengan `--strict` pemeriksaan wajib. `simpul.kiri!` berarti "pasti ada". |
| Isi list boleh campur | Sama: angka, teks, `None`, daftar, kamus, himpunan, objek, dan fungsi boleh campur. Compiler memberi peringatan karena kesalahannya baru terlihat saat program berjalan, dan nilai seperti itu lebih lambat. `list[int]` yang dideklarasikan tetap berisi `int`. |
| Variabel boleh berisi apa saja | `n = int(n)` boleh: sejak baris itu `n` adalah angka. `n = "a"`, lalu `jika ok: n = 1`, lalu `cetak(n)` juga jalan, dengan peringatan: `n` lalu menampung nilai apa saja, lebih lambat dan baru diperiksa saat program berjalan. |
| `xs[99]` dan `d["x"]` melempar exception | Sama, kalau ada `coba` yang bisa menangkapnya. Di luar itu program berhenti dan menunjukkan berkas serta barisnya. |
| Bilangan bulat tanpa batas | 64 bit. `wear run --debug` melaporkan hasil yang terlalu besar. |
| `eval` | Tidak ada: program dikompilasi dulu sebelum berjalan. `getattr(p, nama)`, `setattr`, `hasattr`, `vars(p)`, dan `dir(p)` bisa dipakai dengan nama yang baru dibuat saat program berjalan. |
| `pip install`, paket dari PyPI | `wear add pemilik/repo` mengambil paket WeaR dari git, lihat [PACKAGES.md](PACKAGES.md) (bahasa Inggris); paket Python tidak bisa. Fungsi C dan JavaScript bisa dipanggil lewat `extern`. |

## 12. Menunggu beberapa hal sekaligus

`asinkron fungsi` (`async def`), `tunggu` (`await`), dan modul `asyncio` bekerja seperti di Python: di program native, di Node,
dan di halaman web. Selagi satu tugas menunggu, tugas lain tetap jalan:

```wear
impor asyncio

asinkron fungsi masak(menu, menit):
    tunggu asyncio.sleep(menit / 200)
    cetak menu, "matang"
    kembalikan menit

asinkron fungsi utama():
    lama = tunggu asyncio.gather(masak("sup", 30), masak("nasi", 10), masak("teh", 1))
    cetak "selesai dalam", max(lama), "menit, bukan", jumlah(lama)
    coba:
        tunggu asyncio.wait_for(masak("rendang", 1000), timeout=0.01)
    tangkap TimeoutError:
        cetak "rendangnya terlalu lama"

asyncio.run(utama())
```
```hasil
teh matang
nasi matang
sup matang
selesai dalam 30 menit, bukan 41
rendangnya terlalu lama
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-asinkron "Tugas asinkron")

Ada juga `asinkron dengan`, `asinkron untuk`, antrean (`asyncio.Queue`), kunci (`Lock`, `Semaphore`), dan `TaskGroup`. Kalau `tunggu` di
depan `masak(...)` terlupa, compiler memberi tahu. `tunggu asyncio.fetch(url)` meminta data dari server web tanpa membuat halaman macet.

## 13. Berkas dan JSON

Kamus yang isinya bermacam-macam tipe menjadi data JSON, dan hasil `json.load` bisa dipakai seperti kamus, daftar, dan angka biasa.
`**nama` di akhir parameter menampung argumen bernama yang tidak dikenal fungsi itu.

```wear
impor json

pesanan = {"nama": "Budi", "barang": [{"apa": "kopi", "harga": 12000}, {"apa": "roti", "harga": 8500}], "catatan": kosong}
dengan open("pesanan.json", "w") sebagai f:
    json.dump(pesanan, f, indent=2)

dengan open("pesanan.json") sebagai f:
    data = json.load(f)
total = jumlah(int(b["harga"]) untuk b dalam data["barang"])
cetak(data["nama"], f"{total:,}", data["catatan"] adalah kosong)

fungsi pesan(meja: int, **pilihan_lain):
    cetak(meja, pilihan_lain)

tambahan = {"gula": 2, "susu": 0}
pesan(7, **tambahan)

coba:
    cetak(data["alamat"])
tangkap KeyError sebagai e:
    cetak("tidak ada:", e)
```
```hasil
Budi 20,500 true
7 {'gula': 2, 'susu': 0}
tidak ada: 'alamat'
```

## 14. Memakai semua core

Program WeaR punya satu thread. Pekerjaan berat dibagi ke beberapa proses, dengan nama yang sama seperti di Python:

```wear
dari concurrent.futures impor ProcessPoolExecutor

fungsi hitung_prima(awal: int, akhir: int) -> int:
    n = 0
    untuk x dalam rentang(max(awal, 2), akhir):
        jika all(x % d != 0 untuk d dalam rentang(2, int(x ** 0.5) + 1)):
            n += 1
    kembalikan n

jika __name__ == "__main__":
    bagian = rentang(0, 20_000, 1000)
    dengan ProcessPoolExecutor() sebagai ex:
        hasil = ex.map(hitung_prima, bagian, [b + 1000 untuk b dalam bagian])
        cetak(jumlah(hasil))
```
```hasil
2262
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-prima "Menghitung bilangan prima")

`multiprocessing` punya `Pool`, `Process`, `Queue`, dan `Pipe`. Proses-proses itu tidak berbagi apa pun: tugas menerima nilai dan mengembalikan nilai, dan
variabel global yang diubah di dalam tugas tidak berubah di program. Berikan tugas yang butuh beberapa milidetik atau lebih, bukan satu penjumlahan. Di Windows, di
browser, dan di Node program yang sama tetap jalan, hanya di satu core. `examples/v2/parallel.wr` mengukur berapa kali lebih cepat beberapa proses.

## 15. Ke mana saja

Dengan kompiler terbaru, coba `wear new --msg id aplikasi`, lalu `cd aplikasi`. Jalankan `wear check`, `wear run`, atau `wear build` di sana.
Dari folder induk, `wear check aplikasi` juga memeriksa `aplikasi/main.wr` beserta modul yang diimpor.

| Perintah | Hasil |
|---|---|
| `wear run app.wr` | kompilasi lalu jalankan; `wear run app.wr -v x` memberikan `-v x` kepada program |
| `wear build app.wr` | program native tanpa ketergantungan |
| `wear build app.wr --target web` | satu berkas HTML yang bisa dibuka di browser |
| `wear build app.wr --target js` | modul JavaScript untuk Node, Deno, Bun, browser |
| `wear build app.wr --target wasm` | WebAssembly |
| `wear new app` | proyek baru, yang juga bisa dipakai program lain sebagai paket |
| `wear add pemilik/repo` | pakai paket dari GitHub, alamat git lain, atau sebuah folder: [PACKAGES.md](PACKAGES.md) |
| `wear test` | jalankan semua uji proyek |

Untuk game lihat `examples/v2/games/ular.wr`, untuk halaman web lihat `examples/v2/web/todo.wr`. Semua fungsi pustaka ada di
[LIBRARY.md](LIBRARY.md), aturan lengkap bahasa di [spesifikasi](spec/LANGUAGE.md).

## 16. Menggambar dengan GPU

Coba [aurora.wr](../examples/v2/web/aurora.wr) dari direktori utama proyek.

```sh
wear build examples/v2/web/aurora.wr --target web -o aurora.html
```

Buka `aurora.html` di browser. Fungsi `aurora(x, y)` menghitung warna satu piksel, dengan titik asal di kiri bawah.
`gpu.shader(aurora)` menyiapkan fungsi itu untuk GPU. Coba ubah `0.36` menjadi `0.60` pada baris `edge`, lalu kompilasi ulang
dan muat ulang halaman. Tepi bawah aurora akan bergeser ke atas.

`gpu.run(frame)` memanggil `frame` saat GPU siap menggambar lagi. Setiap kali, `gpu.set(0, elapsed)` mengirim waktu yang
dibaca lewat `gpu.value(0)` di dalam shader. Jika pengunjung memilih untuk mengurangi gerakan, contoh ini menggunakan
`gpu.calm()` untuk menampilkan gambar diam.

Contoh ini menggambar langsung ke layar sehingga cukup memakai `gpu.open(960, 540, require_hdr=false)`.
Jika WebGL 2 tidak tersedia, fungsi itu mengembalikan `salah` dan halaman menampilkan pesan lewat modul `web`.

## 17. Pipa

`x |> f` sama dengan `f(x)`, dan `x |> f(2)` sama dengan `f(x, 2)`: langkahnya ditulis sesuai urutan yang dilalui nilainya. `_` menaruh nilainya di tempat lain.

```wear
kata = "saya suka minum kopi tubruk di pagi hari".split()

kata |> filter(k => panjang(k) > 4) |> map(k => k.upper()) |> urutkan |> ", ".join |> cetak

fungsi persen(bagian: float, semua: float) -> str:
    kembalikan f"{100 * bagian / semua:.0f} %"

kata |> filter(k => "a" dalam k) |> list |> panjang |> persen(panjang(kata)) |> cetak
9 |> persen(3, _) |> cetak
```
```output
MINUM, TUBRUK
50 %
33 %
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-pipa "Pipa")

## 18. Uji

Uji ditulis di sebelah kode yang diuji. `wear run` dan `wear build` tidak memasukkannya ke dalam program.

```wear
fungsi slug(judul: str) -> str:
    kembalikan "-".join(judul.lower().split())

uji "spasi menjadi tanda hubung":
    pastikan slug("Halo Dunia Besar") == "halo-dunia-besar"

uji "kosong tetap kosong":
    pastikan slug("  ") == ""

cetak(slug("Halaman Pertama Saya"))
```
```output
halaman-pertama-saya
```

[Coba di playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=id-uji "Uji di sebelah kode")

`wear test` membangun dan menjalankan uji di semua berkas mulai dari folder ini, masing-masing dalam proses sendiri, di semua core sekaligus:

```
✓ slug.wr  2 uji, 0.9 ms

2 lulus dalam 15 ms
```

Jika ada yang gagal, `wear test` menampilkan apa yang dicetak program, syaratnya, dan nilai yang dibandingkan. Dengan `split(" ")`, bukan `split()`, di dalam `slug`:

```
✗ slug.wr  2 uji, 0.4 ms
  ✗ kosong tetap kosong
      halaman-pertama-saya
      panic: assertion failed: slug("  ") == ""
        left:  '--'
        at slug.wr:8

1 lulus, 1 gagal dalam 12 ms
```

`wear test slug.wr spasi` hanya menjalankan uji yang namanya memuat kata itu, dan `wear test --target native,js` menjalankannya di keduanya.
Fungsi bernama `test_...` dan kelas dari `unittest` juga ditemukan, termasuk di folder lain seperti `tests`.
