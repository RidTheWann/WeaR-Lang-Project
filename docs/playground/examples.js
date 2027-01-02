// Programs of the examples menu: [group, title, code] with group "en" or "id".
// `node tools/check_playground_examples.mjs` compiles and runs all of them.
globalThis.WEAR_EXAMPLES = [
["en", "Hello", `# Types are inferred, blocks use indentation or braces.
def greet(name, excited=false):
    text = f"Hello, {name}"
    return text + "!" if excited else text + "."

for name in ["Ada", "Budi", "Chen"]:
    print(greet(name, excited=name == "Budi"))

total = sum([n * n for n in range(1, 11)])
print(f"The sum of the first 10 squares is {total}")
`],
["en", "Shapes: enums and match", `enum Shape:
    Circle(r: float)
    Rect(w: float, h: float)
    Point

    def area(self) -> float:
        match self:
            case Circle(r): return 3.14159265 * r ** 2
            case Rect(w, h): return w * h
            case Point: return 0

shapes = [Shape.Circle(1.5), Shape.Rect(2, 3.5), Shape.Point]
for i, shape in enumerate(shapes, 1):
    print(f"{i}. {shape} has area {shape.area():.2f}")

print("Total:", f"{sum([s.area() for s in shapes]):.2f}")
`],
["en", "Bank: classes and errors", `class InsufficientFunds(Error):
    missing: int
    def __init__(self, missing: int):
        self.message = f"{missing} short"
        self.missing = missing

class Account:
    def __init__(self, owner: str, balance=0):
        self.owner = owner
        self.balance = balance

    def withdraw(self, amount: int):
        if amount > self.balance:
            raise InsufficientFunds(amount - self.balance)
        self.balance -= amount

    def __str__(self) -> str:
        return f"{self.owner}: {self.balance}"

account = Account("Ada", 100)
for amount in [30, 50, 40]:
    try:
        account.withdraw(amount)
        print(f"took {amount}, left {account.balance}")
    except InsufficientFunds as e:
        print(f"cannot take {amount}: {e.message}")
    finally:
        print("  ", account)
`],
["en", "Word count: dicts and closures", `text = """the quick brown fox jumps over the lazy dog
the dog sleeps and the fox runs"""

counts: dict[str, int] = {}
for word in text.split():
    counts[word] = counts.get(word, 0) + 1

ranked = sorted(counts.items(), key=(p) => (-p[1], p[0]))
for word, n in ranked[:4]:
    print(f"{word:<6} {'#' * n} {n}")

def longer_than(n: int) -> fn(str) -> bool:
    return word => len(word) > n

print("Long words:", filter(longer_than(4), list(counts.keys())))
`],
["en", "Vectors: structs and operators", `struct Vec2:
    x: float = 0
    y: float = 0

    def __add__(self, o: Vec2): return Vec2(self.x + o.x, self.y + o.y)
    def __mul__(self, k: float): return Vec2(self.x * k, self.y * k)
    def length(self) -> float: return (self.x ** 2 + self.y ** 2) ** 0.5

position = Vec2(0, 10)
velocity = Vec2(3, 0)
gravity = Vec2(0, -9.8)
dt = 0.1

for step in range(1, 101):
    velocity = velocity + gravity * dt
    position = position + velocity * dt
    if position.y <= 0:
        print(f"Landed after {step * dt:.1f} s at x = {position.x:.1f}")
        break
    print(f"{' ' * int(position.x * 8)}*  {position.y:.1f} m")

print(f"Speed: {velocity.length():.2f}")
`],
["en", "Primes: a tight loop", `def primes_below(limit: int) -> list[int]:
    sieve = [true] * limit
    found: list[int] = []
    for n in range(2, limit):
        if sieve[n]:
            found.append(n)
            for multiple in range(n * n, limit, n):
                sieve[multiple] = false
    return found

primes = primes_below(1_000_000)
print(f"{len(primes)} primes below one million")
print("The last five:", primes[-5:])
`],
["en", "Generic stack and optionals", `class Stack[T]:
    items: list[T]

    def push(self, x: T): self.items.append(x)
    def pop(self) -> T?:
        return self.items.pop() if self.items else none

stack = Stack[str]([])
for word in "one two three".split():
    stack.push(word)

while true:
    top = stack.pop()
    if top is none:
        break
    print(top.upper())     # here top is a str, not str?

print("empty:", stack.pop() ?? "nothing left")
`],
["en", "Input", `# Type lines into the Input tab, one for each input().
name = input("Your name? ")
age = input("Your age? ").to_int()

if name:
    print(f"Hi {name}!")
if age is not none:
    print(f"In ten years you will be {age + 10}.")
else:
    print("That is not a number.")
`],
["en", "Game: catch the coins", `# Arrow keys, A and D or the mouse move the basket.
import game
import random

game.window("Coins", 480, 320)

struct Coin:
    x: float
    y: float
    speed: float

basket = 240.0
score = 0
coins: list[Coin] = []
wait = 0.0

def frame(dt: float):
    global basket, score, wait
    if game.key_down("left") or game.key_down("a"):
        basket -= 320 * dt
    if game.key_down("right") or game.key_down("d"):
        basket += 320 * dt
    if game.mouse_down():
        basket = game.mouse_x()
    basket = min(max(basket, 30.0), 450.0)

    wait -= dt
    if wait <= 0:
        wait = 0.7
        coins.append(Coin(random.uniform(20, 460), -10, random.uniform(90, 200)))

    kept: list[Coin] = []
    for coin in coins:
        coin.y += coin.speed * dt
        if coin.y > 285 and abs(coin.x - basket) < 40:
            score += 1
            game.beep(880, 0.05)
        elif coin.y < 330:
            kept.append(coin)
    coins.clear()
    coins.extend(kept)

    game.clear(0x101820)
    for coin in coins:
        game.circle(coin.x, coin.y, 9, game.YELLOW)
    game.rect(basket - 30, 290, 60, 12, game.CYAN)
    game.text(f"Coins: {score}", 12, 10, 18, game.WHITE)

game.run(frame)
`],
["en", "Web page: a counter", `import web

count = 0
title = web.create("h1", "Count: 0")
button = web.create("button", "Add one")
web.body().add(title)
web.body().add(button)

def click():
    global count
    count += 1
    title.set_text(f"Count: {count}")
    print("clicked", count)

button.on("click", click)
`],
["en", "GPU: sunset at sea", `# The GPU calls this function once per pixel. Try moving the sun.
import gpu
import math

def sunset(x: float, y: float) -> gpu.Pixel:
    u = (x - 0.6 * gpu.width()) / gpu.height()
    v = y / gpu.height() - 0.35
    if v < 0:
        wave = math.sin(380 * v + 3 * math.sin(18 * u))
        shine = math.exp(-14 * abs(u)) * (0.55 + 0.45 * wave)
        return gpu.Pixel(0.1 + shine, 0.2 + 0.5 * shine + 0.3 * v, 0.4 + 0.5 * v, 1)

    if v < 0.05 + 0.03 * math.sin(9 * u) + 0.02 * math.sin(22 * u):
        return gpu.Pixel(0.22, 0.14, 0.35, 1)
    if u * u + (v - 0.14) ** 2 < 0.012:
        return gpu.Pixel(1, 0.98, 0.7, 1)
    return gpu.Pixel(1.15 - 1.5 * v, 0.18 + 0.55 * math.exp(-6 * v), 0.33 + 0.45 * v, 1)

if gpu.open(320, 200, require_hdr=false):
    gpu.draw(gpu.shader(sunset))
else:
    print("This example needs WebGL 2.")
`],
["id", "Halo", `# Tipe ditebak otomatis, blok memakai indentasi atau kurung kurawal.
fungsi sapa(nama, semangat=salah):
    teksnya = f"Halo, {nama}"
    kembalikan teksnya + "!" jika semangat lainnya teksnya + "."

untuk nama dalam ["Ayu", "Budi", "Citra"]:
    cetak(sapa(nama, semangat=nama == "Budi"))

total = jumlah([n * n untuk n dalam rentang(1, 11)])
cetak(f"Jumlah 10 kuadrat pertama adalah {total}")
`],
["id", "Gaya klasik (v1)", `// Program WeaR 1 tetap berjalan.
var angka = [10, 20, 30, 40, 50]
var i = 0

fungsi rata(daftar_angka) {
    var total = 0
    untuk n dalam daftar_angka { total += n }
    kembalikan total / panjang(daftar_angka)
}

selama (i < panjang(angka)) {
    cetak "Angka ke-" + i + " adalah: " + angka[i]
    i = i + 1
}

jika (rata(angka) > 25) {
    cetak "Rata-ratanya besar: " + rata(angka)
} lainnya {
    cetak "Rata-ratanya kecil."
}
`],
["id", "Warung: kelas dan galat", `kelas StokHabis(Error):
    lewati

kelas Warung:
    fungsi __init__(diri, nama: teks):
        diri.nama = nama
        diri.stok = {"kopi": 2, "teh": 1}

    fungsi jual(diri, barang: teks):
        sisa = diri.stok.get(barang, 0)
        jika sisa == 0:
            lempar StokHabis(f"{barang} habis")
        diri.stok[barang] = sisa - 1
        cetak(f"Terjual: {barang}, sisa {sisa - 1}")

warung = Warung("Warung Bu Sri")
untuk pesanan dalam ["kopi", "teh", "teh", "kopi", "roti"]:
    coba:
        warung.jual(pesanan)
    tangkap StokHabis sebagai e:
        cetak(f"Maaf, {e.message}")
`],
["id", "Bangun datar: pilihan dan cocokkan", `pilihan Bangun:
    Lingkaran(r: desimal)
    Persegi(sisi: desimal)
    Titik

    fungsi luas(diri) -> desimal:
        cocokkan diri:
            kasus Lingkaran(r): kembalikan 3.14159265 * r ** 2
            kasus Persegi(s): kembalikan s * s
            kasus Titik: kembalikan 0

untuk b dalam [Bangun.Lingkaran(7), Bangun.Persegi(4), Bangun.Titik]:
    cetak(f"{b} luasnya {b.luas():.1f}")
`],
["id", "Menara Hanoi: rekursi", `# Berapa langkah untuk n cakram?
fungsi hanoi(n: bulat, dari_tiang: teks, ke_tiang: teks, bantu: teks) -> bulat:
    jika n == 0:
        kembalikan 0
    langkah = hanoi(n - 1, dari_tiang, bantu, ke_tiang)
    jika n == 3:
        cetak(f"Pindahkan cakram terbesar dari {dari_tiang} ke {ke_tiang}")
    kembalikan langkah + 1 + hanoi(n - 1, bantu, ke_tiang, dari_tiang)

cetak("3 cakram:", hanoi(3, "A", "C", "B"), "langkah")

untuk n dalam rentang(1, 6):
    cetak(f"{n} cakram butuh {2 ** n - 1:>2} langkah {'|' * n}")
`],
["id", "Masukan", `# Tulis baris masukan di tab Masukan, satu untuk setiap masukan().
nama = masukan("Siapa namamu? ")
umur = masukan("Berapa umurmu? ").to_int()

jika nama:
    cetak(f"Hai {nama}!")
jika umur adalah bukan kosong:
    cetak(f"Sepuluh tahun lagi umurmu {umur + 10}.")
lainnya:
    cetak("Itu bukan bilangan.")
`],
];
