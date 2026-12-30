fn count_primes(n: usize) -> i64 {
    let mut composite = vec![false; n + 1];
    let mut count = 0;
    for i in 2..=n {
        if !composite[i] { count += 1; let mut j = i * i; while j <= n { composite[j] = true; j += i; } }
    }
    count
}
fn main() { let mut t = 0; for _ in 0..5 { t += count_primes(20_000_000); } println!("{t}"); }
