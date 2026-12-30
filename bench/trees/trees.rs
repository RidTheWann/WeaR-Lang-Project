struct Node { left: Option<Box<Node>>, right: Option<Box<Node>> }
fn build(d: i32) -> Box<Node> { if d == 0 { Box::new(Node { left: None, right: None }) } else { Box::new(Node { left: Some(build(d - 1)), right: Some(build(d - 1)) }) } }
fn check(n: &Node) -> i64 { match (&n.left, &n.right) { (Some(l), Some(r)) => 1 + check(l) + check(r), _ => 1 } }
fn main() {
    const MAX: i32 = 18;
    println!("stretch tree of depth {}\t check: {}", MAX + 1, check(&build(MAX + 1)));
    let live = build(MAX);
    for d in (4..=MAX).step_by(4) { let it = 1i64 << (MAX - d + 4); let mut t = 0; for _ in 0..it { t += check(&build(d)); } println!("{it}\t trees of depth {d}\t check: {t}"); }
    println!("long lived tree of depth {MAX}\t check: {}", check(&live));
}
