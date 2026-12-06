use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagSource {
    User,
    /// Produced by the local embedding model. Never from the network.
    LocalModel,
}

/// Opaque handle into the on-disk embedding store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EmbeddingId(pub u64);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticTag {
    pub label: String,
    pub source: TagSource,
    /// 0.0..=1.0. User tags are always 1.0.
    pub confidence: f32,
    pub embedding: Option<EmbeddingId>,
}

impl SemanticTag {
    pub fn user(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            source: TagSource::User,
            confidence: 1.0,
            embedding: None,
        }
    }

    pub fn model(label: impl Into<String>, confidence: f32, embedding: EmbeddingId) -> Self {
        Self {
            label: label.into(),
            source: TagSource::LocalModel,
            confidence: confidence.clamp(0.0, 1.0),
            embedding: Some(embedding),
        }
    }
}

/// Cosine similarity of two equal-length vectors; `None` on length mismatch or zero norm.
pub fn cosine(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    let (mut dot, mut na, mut nb) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = (na * nb).sqrt();
    (denom > 0.0).then(|| dot / denom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosine_basics() {
        assert_eq!(cosine(&[1.0, 0.0], &[1.0, 0.0]), Some(1.0));
        assert_eq!(cosine(&[1.0, 0.0], &[0.0, 1.0]), Some(0.0));
        assert_eq!(cosine(&[1.0], &[1.0, 2.0]), None);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 1.0]), None);
    }

    #[test]
    fn model_confidence_is_clamped() {
        assert_eq!(SemanticTag::model("x", 3.0, EmbeddingId(1)).confidence, 1.0);
    }
}
