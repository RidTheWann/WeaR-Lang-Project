type M = Vec<Vec<f64>>;
fn matrix(n: usize, seed: f64) -> M { let t = seed / n as f64 / n as f64; (0..n as i64).map(|i| (0..n as i64).map(|j| t * (i - j) as f64 * (i + j) as f64).collect()).collect() }
fn mul(a: &M, b: &M) -> M {
    let (n, m, p) = (a.len(), b[0].len(), b.len());
    let c: M = (0..m).map(|j| (0..p).map(|i| b[i][j]).collect()).collect();
    (0..n).map(|i| { let ai = &a[i]; (0..m).map(|j| { let cj = &c[j]; let mut s = 0.0; for k in 0..p { s += ai[k] * cj[k]; } s }).collect() }).collect()
}
fn main() { const N: usize = 1000; let c = mul(&matrix(N, 1.0), &matrix(N, 2.0)); println!("{:.6}", c[N / 2][N / 2]); }
