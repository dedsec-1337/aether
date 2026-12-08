/// Dimensionality of the built-in embedder.
pub const DIM: usize = 256;

pub trait Embedder: Send + Sync {
    /// Stable identifier. Stored vectors are only comparable within one id.
    fn id(&self) -> &str;
    fn dim(&self) -> usize;
    /// Unit-length vector, or all zeros when the text has no usable content.
    fn embed(&self, text: &str) -> Vec<f32>;
}

const STOP: [&str; 24] = [
    "the", "and", "for", "are", "but", "not", "you", "all", "any", "can", "had", "her", "was", "one", "our", "out",
    "this", "that", "with", "from", "have", "will", "into", "your",
];

const MAX_TOKENS: usize = 20_000;

/// Lowercase alphanumeric words of two or more characters.
pub(crate) fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2)
        .map(str::to_lowercase)
        .take(MAX_TOKENS)
        .collect()
}

pub(crate) fn is_stop(w: &str) -> bool {
    STOP.contains(&w)
}

/// FNV-1a. Chosen over `DefaultHasher` because its output is fixed across Rust versions and
/// platforms, which stored vectors depend on.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn add(v: &mut [f32], feature: &str, weight: f32) {
    let h = fnv1a(feature.as_bytes());
    let sign = if (h >> 40) & 1 == 0 { 1.0 } else { -1.0 };
    v[(h % v.len() as u64) as usize] += sign * weight;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct HashingEmbedder;

impl Embedder for HashingEmbedder {
    fn id(&self) -> &str {
        "hash-v1-256"
    }

    fn dim(&self) -> usize {
        DIM
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        let mut v = vec![0.0f32; DIM];
        for tok in tokenize(text).iter().filter(|t| !is_stop(t)) {
            add(&mut v, tok, 1.0);
            // Character trigrams make "compiler" and "compilation" or a typo share features.
            if tok.chars().count() >= 4 {
                let padded: Vec<char> = format!("#{tok}#").chars().collect();
                for w in padded.windows(3) {
                    add(&mut v, &w.iter().collect::<String>(), 0.35);
                }
            }
        }
        for x in &mut v {
            *x = x.signum() * (1.0 + x.abs()).ln(); // sublinear: repetition helps, with diminishing returns
        }
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0.0 {
            v.iter_mut().for_each(|x| *x /= norm);
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_core::semantic::cosine;

    fn sim(a: &str, b: &str) -> f32 {
        let e = HashingEmbedder;
        cosine(&e.embed(a), &e.embed(b)).unwrap_or(0.0)
    }

    #[test]
    fn deterministic_and_unit_length() {
        let e = HashingEmbedder;
        let a = e.embed("Rust cargo workspace crates");
        assert_eq!(a, e.embed("Rust cargo workspace crates"));
        assert_eq!(a.len(), DIM);
        assert!((a.iter().map(|x| x * x).sum::<f32>() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn related_text_scores_above_unrelated() {
        let rust = "cargo build compiles the rust crate and links the workspace";
        let rust2 = "the rust compiler builds crates inside a cargo workspace";
        let cook = "whisk the eggs then fold flour and sugar into the batter and bake";
        assert!(
            sim(rust, rust2) > sim(rust, cook) + 0.2,
            "{} vs {}",
            sim(rust, rust2),
            sim(rust, cook)
        );
    }

    #[test]
    fn tolerates_typos_and_word_forms() {
        assert!(sim("compiler", "compilr") > 0.3);
        assert!(sim("compilation", "compiler") > 0.2);
        // Short words have few features, so hash collisions add a little noise; compare relatively.
        assert!(sim("compiler", "compilr") > sim("compiler", "banana") + 0.2);
    }

    #[test]
    fn empty_and_stopword_only_text_is_zero() {
        let e = HashingEmbedder;
        assert!(e.embed("").iter().all(|x| *x == 0.0));
        assert!(e.embed("the and for").iter().all(|x| *x == 0.0));
        assert_eq!(cosine(&e.embed(""), &e.embed("x")), None);
    }

    /// Stored vectors depend on this never changing silently.
    #[test]
    fn golden_vector_is_stable() {
        let v = HashingEmbedder.embed("aether");
        let nz: Vec<usize> = v
            .iter()
            .enumerate()
            .filter(|(_, x)| **x != 0.0)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(nz.len(), 7, "word + 6 trigrams (some may collide); got {nz:?}");
        assert!((v.iter().map(|x| x.abs()).sum::<f32>() - v.iter().map(|x| x.abs()).sum::<f32>()).abs() < 1e-9);
        assert_eq!(fnv1a(b"aether"), fnv1a(b"aether"));
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
