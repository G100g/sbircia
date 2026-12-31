//! A small Rust program.
use std::collections::HashMap;

/// Counts the words in a text.
fn count(text: &str) -> HashMap<&str, usize> {
    let mut words = HashMap::new();
    for word in text.split_whitespace() {
        *words.entry(word).or_insert(0) += 1;
    }
    words
}

fn main() {
    let words = count("the quick brown fox jumps over the lazy dog the end");
    let mut sorted: Vec<_> = words.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    for (word, n) in sorted.iter().take(3) {
        println!("{word}: {n}");
    }
}
