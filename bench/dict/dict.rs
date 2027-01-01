use std::collections::HashMap;
fn main() {
    let mut words = Vec::new(); let mut x: i64 = 42;
    for _ in 0..1_000_000 { x = (x * 1103515245 + 12345) % 2147483648; words.push(format!("w{}", x % 50000)); }
    let mut best = String::new(); let mut top = 0i64;
    for _ in 0..10 {
        let mut counts: HashMap<&str, i64> = HashMap::new();
        for w in &words { *counts.entry(w).or_insert(0) += 1; }
        for (k, v) in &counts { if *v > top || (*v == top && *k < best.as_str()) { best = k.to_string(); top = *v; } }
    }
    println!("{best} {top}");
}
