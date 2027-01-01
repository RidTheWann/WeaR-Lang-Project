//! The parts of `runtime/js/wear_rt.js` that a program needs.

use std::collections::{BTreeSet, HashMap};

const SOURCE: &str = include_str!("../../../runtime/js/wear_rt.js");

/// Calls `f` for every `$name` in `text`.
fn dollar_names<'t>(text: &'t str, mut f: impl FnMut(&'t str)) {
    let mut rest = text;
    while let Some(i) = rest.find('$') {
        let tail = &rest[i + 1..];
        let len = tail.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(tail.len());
        // `${` in template literals and `$1` in replacement patterns are no names.
        if len > 0 && !tail.starts_with(|c: char| c.is_ascii_digit()) {
            f(&rest[i..i + 1 + len]);
        }
        rest = &tail[len..];
    }
}

struct Part {
    text: String,
    needs: Vec<&'static str>,
}

fn parts() -> (Vec<Part>, HashMap<&'static str, usize>) {
    let mut parts = vec![];
    let mut home = HashMap::new();
    for chunk in SOURCE.split("\n\n") {
        let code: Vec<&'static str> = chunk.lines().filter(|l| !l.trim_start().starts_with("//")).collect();
        if code.iter().all(|l| l.trim().is_empty()) {
            continue;
        }
        let mut needs = vec![];
        for line in &code {
            dollar_names(line, |n| needs.push(n));
            let declares = ["function ", "class ", "const ", "let "].iter().find_map(|w| line.strip_prefix(w));
            if let Some(names) = declares {
                // `let $a = 1, $b = 2;` declares several names; values never mention later ones.
                let function = line.starts_with("function") || line.starts_with("class");
                let mut first = true;
                dollar_names(names, |n| {
                    let at = n.as_ptr() as usize - names.as_ptr() as usize;
                    let before = names[..at].trim_end();
                    if first || (!function && before.ends_with(',') && names[at + n.len()..].starts_with(" =")) {
                        home.insert(n, parts.len());
                    }
                    first = false;
                });
            }
        }
        parts.push(Part { text: code.join("\n"), needs });
    }
    (parts, home)
}

/// Source of everything that `used` needs, in the order of the runtime file.
pub fn select(used: &BTreeSet<&'static str>) -> String {
    let (parts, home) = parts();
    let mut wanted = vec![false; parts.len()];
    let mut todo: Vec<&str> = used.iter().copied().collect();
    while let Some(name) = todo.pop() {
        if let Some(&i) = home.get(name) {
            if !std::mem::replace(&mut wanted[i], true) {
                todo.extend(&parts[i].needs);
            }
        }
    }
    let mut out = String::new();
    for (part, _) in parts.iter().zip(&wanted).filter(|(_, w)| **w) {
        out.push_str(&part.text);
        out.push('\n');
    }
    out
}

/// Whether the selected runtime mentions a name.
pub fn mentions(selected: &str, name: &str) -> bool {
    let mut found = false;
    dollar_names(selected, |n| found |= n == name);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_has_a_home() {
        let (parts, home) = parts();
        for p in &parts {
            for n in &p.needs {
                let known = ["$files", "$name", "$origin", "$object", "$called", "$inner"];
                assert!(home.contains_key(n) || known.contains(n), "{n} is not declared");
            }
        }
    }

    #[test]
    fn only_what_is_needed() {
        let text = select(&["$swap"].into());
        assert_eq!(text.lines().count(), 5);
        let text = select(&["$int"].into());
        assert!(text.contains("class $Panic") && !text.contains("$Dict"));
    }
}
