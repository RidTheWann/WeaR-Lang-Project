fn caesar(s: &str, k: u32) -> String { let mut o = String::new(); for ch in s.chars() { let c = ch as u32; if (97..=122).contains(&c) { o.push(char::from_u32((c - 97 + k) % 26 + 97).unwrap()); } else { o.push(ch); } } o }
fn main() {
    let mut s = vec!["the quick brown fox jumps over the lazy dog"; 20000].join(" ");
    for k in 1..26 { s = caesar(&s, k); }
    let parts: Vec<String> = s.split(' ').map(|p| p.to_string()).collect();
    let longest = parts.iter().map(|p| p.chars().count()).max().unwrap();
    println!("{} {} {} {}", s.chars().count(), parts.len(), longest, &s[..43]);
}
