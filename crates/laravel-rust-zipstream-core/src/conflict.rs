use std::collections::HashMap;

use crate::{ConflictStrategy, ZipStreamError, sanitize_directory_name, sanitize_entry_name};

/// The action selected by Laravel's `Queue::addItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NameRegistration {
    /// Keep the entry already registered.
    Skip,
    /// Add the entry at this position with its resolved path.
    Insert {
        /// Queue index.
        index: usize,
        /// Resolved ZIP path.
        name: String,
    },
    /// Replace the current entry at its existing queue position.
    Replace {
        /// Queue index.
        index: usize,
        /// Replacement ZIP path.
        name: String,
    },
}

/// Tracks normalized path conflicts as in Laravel's `Queue`.
#[derive(Debug, Clone)]
pub struct EntryNameRegistry {
    indices: HashMap<String, usize>,
    next_suffix: HashMap<String, usize>,
    strategy: ConflictStrategy,
    case_insensitive: bool,
}

impl EntryNameRegistry {
    /// Creates a registry using Laravel's `conflict_strategy` and `case_insensitive_conflicts`.
    pub fn new(strategy: ConflictStrategy, case_insensitive: bool) -> Self {
        Self {
            indices: HashMap::new(),
            next_suffix: HashMap::new(),
            strategy,
            case_insensitive,
        }
    }

    /// Resolves and records a path, as in Laravel's `Queue::addItem`.
    ///
    /// ```
    /// use laravel_rust_zipstream_core::{ConflictStrategy, EntryNameRegistry, NameRegistration};
    /// let mut registry = EntryNameRegistry::new(ConflictStrategy::Skip, true);
    /// registry.register("a.txt")?;
    /// assert_eq!(registry.register("A.txt")?, NameRegistration::Skip);
    /// # Ok::<(), laravel_rust_zipstream_core::ZipStreamError>(())
    /// ```
    pub fn register(&mut self, path: &str) -> Result<NameRegistration, ZipStreamError> {
        let directory = path.ends_with('/');
        let mut name = if directory {
            sanitize_directory_name(path, false)?
        } else {
            sanitize_entry_name(path, false)?
        };
        let mut key = self.key(&name);
        if let Some(&index) = self.indices.get(&key) {
            match self.strategy {
                ConflictStrategy::Skip => return Ok(NameRegistration::Skip),
                ConflictStrategy::Replace => return Ok(NameRegistration::Replace { index, name }),
                ConflictStrategy::Rename => {
                    let (unique, next) = self.unique_name(&name, &key)?;
                    self.next_suffix.insert(key, next);
                    name = unique;
                    key = self.key(&name);
                }
            }
        }
        let index = self.indices.len();
        self.indices.insert(key, index);
        Ok(NameRegistration::Insert { index, name })
    }

    /// Finds an unused path as in PHP's `Queue::uniqueZipPath`, without registering it.
    ///
    /// The input is a normalized path. The candidate receives a numeric suffix.
    pub fn unique_zip_path(&self, path: &str) -> Result<String, ZipStreamError> {
        self.unique_name(path, &self.key(path)).map(|(name, _)| name)
    }

    fn key(&self, name: &str) -> String {
        if self.case_insensitive {
            name.to_ascii_lowercase()
        } else {
            name.into()
        }
    }

    fn unique_name(&self, name: &str, key: &str) -> Result<(String, usize), ZipStreamError> {
        let directory = name.ends_with('/');
        let bare = name.trim_end_matches('/');
        let filename = bare.rsplit('/').next().unwrap_or(bare);
        let prefix = &bare[..bare.len() - filename.len()];
        let (stem, extension) = if directory {
            (filename, "")
        } else {
            filename.rsplit_once('.').unwrap_or((filename, ""))
        };
        let dot = if extension.is_empty() { "" } else { "." };
        let slash = if directory { "/" } else { "" };
        for suffix in self.next_suffix.get(key).copied().unwrap_or(1)..usize::MAX {
            let candidate = format!("{prefix}{stem}_{suffix}{dot}{extension}{slash}");
            if !self.indices.contains_key(&self.key(&candidate)) {
                let candidate = if directory {
                    sanitize_directory_name(&candidate, false)?
                } else {
                    sanitize_entry_name(&candidate, false)?
                };
                return Ok((candidate, suffix + 1));
            }
        }
        Err(ZipStreamError::Overflow {
            context: "conflict suffix",
        })
    }
}
