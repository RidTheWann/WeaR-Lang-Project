#include <algorithm>
#include <cstdio>
#include <string>
#include <vector>
static std::string caesar(const std::string& s, int k) { std::string o; for (char c : s) { if (c >= 97 && c <= 122) o += char((c - 97 + k) % 26 + 97); else o += c; } return o; }
int main() {
    std::string s; for (int i = 0; i < 20000; i++) { if (i) s += " "; s += "the quick brown fox jumps over the lazy dog"; }
    for (int k = 1; k < 26; k++) s = caesar(s, k);
    std::vector<std::string> parts; size_t p = 0, longest = 0;
    for (;;) { size_t q = s.find(' ', p); parts.push_back(s.substr(p, q == std::string::npos ? q : q - p)); if (q == std::string::npos) break; p = q + 1; }
    for (auto& w : parts) longest = std::max(longest, w.size());
    printf("%zu %zu %zu %s\n", s.size(), parts.size(), longest, s.substr(0, 43).c_str());
}
