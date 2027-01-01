#include <cstdint>
#include <cstdio>
#include <memory>
struct Node { std::unique_ptr<Node> left, right; };
static std::unique_ptr<Node> build(int d) { auto n = std::make_unique<Node>(); if (d > 0) { n->left = build(d - 1); n->right = build(d - 1); } return n; }
static int64_t check(const Node* n) { return n->left && n->right ? 1 + check(n->left.get()) + check(n->right.get()) : 1; }
int main() {
    const int MAX = 18;
    printf("stretch tree of depth %d\t check: %ld\n", MAX + 1, (long)check(build(MAX + 1).get()));
    auto live = build(MAX);
    for (int d = 4; d <= MAX; d += 4) { int64_t it = 1LL << (MAX - d + 4), t = 0; for (int64_t i = 0; i < it; i++) t += check(build(d).get()); printf("%ld\t trees of depth %d\t check: %ld\n", (long)it, d, (long)t); }
    printf("long lived tree of depth %d\t check: %ld\n", MAX, (long)check(live.get()));
}
