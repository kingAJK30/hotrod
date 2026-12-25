//! Compares texts by what they mean, with a small model that turns a text into a list of numbers.

use anyhow::Result;
use async_trait::async_trait;

#[async_trait]
pub trait Meaning: Send + Sync {
    /// Names the model, since numbers from different models cannot be compared.
    fn name(&self) -> &str;
    /// One list of numbers per text. `question` says whether these are searches rather than documents.
    async fn numbers(&self, texts: &[String], question: bool) -> Result<Vec<Vec<f32>>>;
}

/// Numbers kept per piece of text. The model puts the most telling ones first, so the rest can go.
const KEEP: usize = 256;
/// Characters per piece, and pieces per document.
const PIECE: usize = 1200;
const PIECES: usize = 16;

/// Shrink a list of numbers to one byte each, at length one, so that comparing is a simple sum.
pub fn pack(numbers: &[f32]) -> Vec<u8> {
    let mean = numbers.iter().sum::<f32>() / numbers.len().max(1) as f32;
    let kept: Vec<f32> = numbers.iter().take(KEEP).map(|n| n - mean).collect();
    let length = kept.iter().map(|n| n * n).sum::<f32>().sqrt().max(f32::MIN_POSITIVE);
    // No single number comes near one, so a factor uses the byte's range better.
    kept.iter().map(|n| (n / length * 400.0).round().clamp(-127.0, 127.0) as i8 as u8).collect()
}

/// How close two packed texts are: about 1 for the same, 0 for unrelated.
pub fn closeness(a: &[u8], b: &[u8]) -> f32 {
    let sum = |x: &[u8], y: &[u8]| x.iter().zip(y).map(|(p, q)| i32::from(*p as i8) * i32::from(*q as i8)).sum::<i32>() as f32;
    let size = (sum(a, a) * sum(b, b)).sqrt();
    if size == 0.0 || a.len() != b.len() { 0.0 } else { sum(a, b) / size }
}

/// Cut a document into pieces at line breaks. Long documents are represented by pieces spread over all of it.
pub fn pieces(text: &str) -> Vec<String> {
    let mut all = vec![String::new()];
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let mut rest = line;
        while !rest.is_empty() {
            let room = PIECE.saturating_sub(all.last().map_or(0, String::len));
            if room < 200 && rest.len() > room {
                all.push(String::new());
                continue;
            }
            let mut end = rest.len().min(room);
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            if end < rest.len()
                && let Some(space) = rest[..end].rfind(' ').filter(|s| *s > 0)
            {
                end = space;
            }
            if let Some(last) = all.last_mut() {
                last.push_str(rest[..end].trim());
                last.push('\n');
            }
            rest = rest[end..].trim_start();
            if !rest.is_empty() {
                all.push(String::new());
            }
        }
    }
    all.retain(|p| p.chars().filter(|c| c.is_alphabetic()).count() > 20);
    if all.len() > PIECES {
        let step = all.len() as f32 / PIECES as f32;
        all = (0..PIECES).map(|i| all[(i as f32 * step) as usize].clone()).collect();
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_numbers_still_compare() {
        let a: Vec<f32> = (0..768).map(|i| ((i * 37 % 101) as f32 - 50.0) / 50.0).collect();
        let near: Vec<f32> = a.iter().enumerate().map(|(i, n)| n + if i % 9 == 0 { 0.1 } else { 0.0 }).collect();
        let far: Vec<f32> = (0..768).map(|i| ((i * 53 % 97) as f32 - 48.0) / 50.0).collect();
        let (a, near, far) = (pack(&a), pack(&near), pack(&far));
        assert_eq!(a.len(), 256);
        assert!(closeness(&a, &a) > 0.99 && closeness(&a, &near) > 0.95 && closeness(&a, &far).abs() < 0.4);
        assert_eq!(closeness(&a, &[]), 0.0);
    }

    #[test]
    fn long_texts_are_cut_and_sampled() {
        assert!(pieces("  \n 12 34 \n").is_empty());
        assert_eq!(pieces("A short note about bees and their honey.").len(), 1);
        let long = "Every word of this é sentence counts. ".repeat(100);
        let cut = pieces(&long);
        assert!(cut.len() >= 3 && cut.iter().all(|p| p.len() <= PIECE + 10), "{:?}", cut.iter().map(String::len).collect::<Vec<_>>());
        assert_eq!(cut.join(" ").matches("Every").count(), 100, "nothing is lost");
        assert_eq!(pieces(&"A line that is long enough to be kept as text.\n".repeat(3000)).len(), PIECES);
    }
}
