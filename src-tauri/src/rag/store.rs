use anyhow::{Context, Result};
use log::{debug, info};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// Document stored in the vector store
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub doc_type: String,
    pub content: String,
    pub embedding: Vec<f32>,
    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_file: Option<String>,
    /// Importance (1-5)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub importance: Option<u8>,
    /// Sentiment (joy|sadness|anger|surprise|fear|neutral)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sentiment: Option<String>,
}

/// Search result
pub struct SearchResult<'a> {
    pub document: &'a Document,
    pub score: f32,
}

/// JSON file persistence + in-memory vector store
pub struct VectorStore {
    documents: Vec<Document>,
    file_path: PathBuf,
    /// Append-mode file handle (opened on first write, kept open thereafter)
    writer: Option<File>,
}

impl VectorStore {
    /// Load store.jsonl into memory
    pub fn load(file_path: &Path) -> Result<Self> {
        let mut documents = Vec::new();

        if file_path.exists() {
            let file = fs::File::open(file_path)
                .with_context(|| format!("Failed to read store.jsonl: {}", file_path.display()))?;
            let reader = BufReader::new(file);

            for (i, line) in reader.lines().enumerate() {
                let line =
                    line.with_context(|| format!("Failed to read line {} of store.jsonl", i + 1))?;
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Document>(trimmed) {
                    Ok(doc) => documents.push(doc),
                    Err(e) => {
                        log::warn!(
                            "Failed to parse line {} of store.jsonl (skipping): {}",
                            i + 1,
                            e
                        );
                    }
                }
            }

            info!("VectorStore: loaded {} documents", documents.len());
        } else {
            info!("VectorStore: creating new store ({})", file_path.display());
        }

        Ok(Self {
            documents,
            file_path: file_path.to_path_buf(),
            writer: None,
        })
    }

    /// Get the append-mode file handle (opens on first call)
    fn get_writer(&mut self) -> Result<&mut File> {
        if self.writer.is_none() {
            if let Some(parent) = self.file_path.parent() {
                fs::create_dir_all(parent).with_context(|| {
                    format!("Failed to create data directory: {}", parent.display())
                })?;
            }

            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.file_path)
                .with_context(|| {
                    format!("Failed to open store.jsonl: {}", self.file_path.display())
                })?;

            self.writer = Some(file);
        }
        Ok(self.writer.as_mut().unwrap())
    }

    /// Add a document (in-memory + file append)
    pub fn add(&mut self, doc: Document) -> Result<()> {
        let json = serde_json::to_string(&doc).with_context(|| "Failed to serialize document")?;

        let writer = self
            .get_writer()
            .with_context(|| "Failed to prepare writer for store.jsonl")?;
        writeln!(writer, "{}", json).with_context(|| "Failed to write to store.jsonl")?;
        writer
            .flush()
            .with_context(|| "Failed to flush store.jsonl")?;

        debug!("Document added: id={}, type={}", doc.id, doc.doc_type);

        // Add to memory
        self.documents.push(doc);

        Ok(())
    }

    /// Top-k search by cosine similarity
    pub fn search(
        &self,
        query_embedding: &[f32],
        top_k: usize,
        threshold: f32,
    ) -> Vec<SearchResult<'_>> {
        let mut results: Vec<SearchResult> = self
            .documents
            .iter()
            .filter_map(|doc| {
                let score = cosine_similarity(query_embedding, &doc.embedding);
                if score >= threshold {
                    Some(SearchResult {
                        document: doc,
                        score,
                    })
                } else {
                    None
                }
            })
            .collect();

        // Sort by score descending
        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        results.truncate(top_k);

        debug!(
            "Search results: {} hits (threshold: {}, top_k: {})",
            results.len(),
            threshold,
            top_k
        );

        results
    }

    /// Check if a document with the given source_file exists
    pub fn has_source(&self, source_file: &str) -> bool {
        self.documents
            .iter()
            .any(|doc| doc.source_file.as_deref() == Some(source_file))
    }
}

/// Calculate cosine similarity
fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }

    let mut dot = 0.0_f32;
    let mut norm_a = 0.0_f32;
    let mut norm_b = 0.0_f32;

    for (ai, bi) in a.iter().zip(b.iter()) {
        dot += ai * bi;
        norm_a += ai * ai;
        norm_b += bi * bi;
    }

    let denominator = norm_a.sqrt() * norm_b.sqrt();
    if denominator == 0.0 {
        return 0.0;
    }

    dot / denominator
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cosine_similarity_identical() {
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![1.0, 0.0, 0.0];
        let score = cosine_similarity(&a, &b);
        assert!((score - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_cosine_similarity_orthogonal() {
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![0.0, 1.0, 0.0];
        let score = cosine_similarity(&a, &b);
        assert!(score.abs() < 1e-6);
    }

    #[test]
    fn test_cosine_similarity_opposite() {
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![-1.0, 0.0, 0.0];
        let score = cosine_similarity(&a, &b);
        assert!((score - (-1.0)).abs() < 1e-6);
    }

    #[test]
    fn test_cosine_similarity_empty() {
        let a: Vec<f32> = vec![];
        let b: Vec<f32> = vec![];
        assert_eq!(cosine_similarity(&a, &b), 0.0);
    }

    #[test]
    fn test_cosine_similarity_different_lengths() {
        let a = vec![1.0, 0.0];
        let b = vec![1.0, 0.0, 0.0];
        assert_eq!(cosine_similarity(&a, &b), 0.0);
    }
}
