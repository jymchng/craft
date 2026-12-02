//! `memory.export` and `memory.import`: the Claude Code file layout
//! (`MEMORY.md` plus one Markdown file per entry, `craft_memory::codec`).
//!
//! Files travel **in the request and the response**; the daemon never reads
//! or writes a filesystem path for export or import, so a client cannot make
//! the daemon touch an arbitrary directory, and remote clients work the same
//! as local ones. The client writes the files where the user chooses (the
//! CLI) or offers them as a download (web). Both operations are explicit user
//! actions; nothing is exported or imported automatically, and an exported
//! directory inside a repository is never loaded as memory.
//!
//! One export covers **one scope** (names are unique among the active
//! entries of a scope, so file names cannot collide). An import writes each
//! file into the scope given by the request or, by default, the scope its
//! type defaults to (`user` for `type: user`, `project` otherwise). Imported
//! text passes the same `prepare` as every other write: secrets are refused,
//! markup is neutralised, sizes are capped.

use craft_domain::entities::{MemoryActor, MemoryEntry, MemoryName, MemoryScopeKind};
use craft_domain::ids::MemoryId;
use craft_memory::codec::file_name;
use craft_memory::{MemoryFile, render_memory_md};

use super::AgenticMemoryService;
use super::access::{MemoryAccess, MemoryContext};
use crate::ports::{BodyEdit, MemoryPatch, MemorySave, MemoryServiceError, MemoryTarget};
use crate::services::error::{ServiceError, ServiceResult};
use crate::services::principal::Principal;

/// The index file of the layout.
pub const INDEX_FILE: &str = "MEMORY.md";

/// Bounds of one export or import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferLimits {
    /// Most files in one import.
    pub max_files: usize,
    /// Most bytes of one imported file.
    pub max_file_bytes: usize,
    /// Most bytes of all imported files together.
    pub max_total_bytes: usize,
}

impl Default for TransferLimits {
    fn default() -> Self {
        Self {
            max_files: 2_001,
            max_file_bytes: 64 * 1024,
            max_total_bytes: 8 * 1024 * 1024,
        }
    }
}

/// One file of the layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedFile {
    /// File name relative to the export directory (`MEMORY.md`, `<name>.md`).
    pub path: String,
    /// UTF-8 content.
    pub content: String,
}

/// One file offered to `memory.import`.
pub type ImportFile = ExportedFile;

/// What to do when an imported name is already active in the target scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImportConflict {
    /// Keep the existing entry (default).
    #[default]
    Skip,
    /// Overwrite its description and body (a new revision).
    Update,
}

/// An import.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportRequest {
    /// The files (`MEMORY.md` is accepted and ignored: entries come from
    /// their own files).
    pub files: Vec<ImportFile>,
    /// Target scope kind for every file; `None` uses each type's default.
    pub scope: Option<MemoryScopeKind>,
    /// Name clashes.
    pub on_conflict: ImportConflict,
}

/// What happened to one imported file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportOutcome {
    /// A new entry.
    Created,
    /// A new revision of an existing entry.
    Updated,
    /// The existing entry already had this content.
    Unchanged,
    /// Not imported (index file, name clash with `skip`, duplicate in the
    /// request).
    Skipped,
    /// Refused (parse error, secret, size, scope).
    Failed,
}

/// The result for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportResult {
    /// The file.
    pub path: String,
    /// Outcome.
    pub outcome: ImportOutcome,
    /// The entry created or updated (or the clashing one).
    pub memory_id: Option<MemoryId>,
    /// Name of the entry.
    pub name: Option<MemoryName>,
    /// Why it was skipped or refused (never quotes file content).
    pub reason: Option<String>,
}

impl ImportResult {
    fn new(path: &str, outcome: ImportOutcome) -> Self {
        Self {
            path: path.to_owned(),
            outcome,
            memory_id: None,
            name: None,
            reason: None,
        }
    }

    fn because(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    fn entry(mut self, e: &MemoryEntry) -> Self {
        self.memory_id = Some(e.id);
        self.name = Some(e.content.name.clone());
        self
    }
}

/// A file name the layout can contain: one path segment ending in `.md`.
fn valid_file_name(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 128
        && !path.contains(['/', '\\', '\0'])
        && !path.starts_with('.')
        && path.ends_with(".md")
}

impl AgenticMemoryService {
    /// `memory.export`: the active entries of one scope of the context, as
    /// `MEMORY.md` followed by one file per entry in name order.
    pub async fn export_as(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        scope: MemoryScopeKind,
    ) -> ServiceResult<Vec<ExportedFile>> {
        let caller = self
            .caller_for(principal, context, MemoryAccess::Read)
            .await?;
        let scope = caller
            .scopes
            .scope_of(scope)
            .ok_or(MemoryServiceError::Forbidden)?;
        let mut entries = self.scope_entries(&scope).await?;
        entries.sort_by(|a, b| a.content.name.cmp(&b.content.name).then(a.id.cmp(&b.id)));
        let mut files = Vec::with_capacity(entries.len() + 1);
        files.push(ExportedFile {
            path: INDEX_FILE.to_owned(),
            content: render_memory_md(&entries),
        });
        files.extend(entries.iter().map(|e| ExportedFile {
            path: file_name(&e.content.name),
            content: MemoryFile::from_entry(e).render(),
        }));
        Ok(files)
    }

    /// `memory.import`: write the files into the context's scopes. Every
    /// file gets a result; one bad file does not stop the others.
    pub async fn import_as(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        request: ImportRequest,
    ) -> ServiceResult<Vec<ImportResult>> {
        let limits = self.config.transfer;
        if request.files.len() > limits.max_files {
            return Err(ServiceError::from(MemoryServiceError::LimitExceeded {
                what: "files per import".to_owned(),
                limit: limits.max_files as u64,
            }));
        }
        let total: usize = request.files.iter().map(|f| f.content.len()).sum();
        if total > limits.max_total_bytes {
            return Err(ServiceError::from(MemoryServiceError::LimitExceeded {
                what: "bytes per import".to_owned(),
                limit: limits.max_total_bytes as u64,
            }));
        }
        let mut caller = self
            .caller_for(principal, context, MemoryAccess::Write)
            .await?;
        caller.origin.actor = MemoryActor::Import;
        let cmd = self.client_command(principal, "memory.import");

        let mut seen: Vec<(MemoryScopeKind, MemoryName)> = Vec::new();
        let mut results = Vec::with_capacity(request.files.len());
        for file in &request.files {
            let path = file.path.as_str();
            if path == INDEX_FILE {
                results.push(
                    ImportResult::new(path, ImportOutcome::Skipped)
                        .because("the index is derived from the entries"),
                );
                continue;
            }
            if !valid_file_name(path) {
                results.push(
                    ImportResult::new(path, ImportOutcome::Failed)
                        .because("not a memory file name (one `.md` file name, no directories)"),
                );
                continue;
            }
            if file.content.len() > limits.max_file_bytes {
                results.push(
                    ImportResult::new(path, ImportOutcome::Failed).because(format!(
                        "file is larger than {} bytes",
                        limits.max_file_bytes
                    )),
                );
                continue;
            }
            let imported = match MemoryFile::parse(&file.content)
                .and_then(|f| f.to_import(path.strip_suffix(".md")))
            {
                Ok(i) => i,
                Err(e) => {
                    results.push(
                        ImportResult::new(path, ImportOutcome::Failed).because(e.to_string()),
                    );
                    continue;
                }
            };
            let kind = request
                .scope
                .unwrap_or_else(|| imported.memory_type.default_scope_kind());
            if seen.contains(&(kind, imported.name.clone())) {
                results.push(
                    ImportResult::new(path, ImportOutcome::Skipped)
                        .because("another file of this import has the same name"),
                );
                continue;
            }
            seen.push((kind, imported.name.clone()));
            let saved = self
                .do_save(
                    &caller,
                    MemorySave {
                        name: imported.name.clone(),
                        memory_type: imported.memory_type,
                        description: imported.description.clone(),
                        body: imported.body.clone(),
                        scope: Some(kind),
                        links: Vec::new(),
                    },
                    &cmd,
                )
                .await;
            let result = match saved {
                Ok(s) => ImportResult::new(path, ImportOutcome::Created).entry(&s.entry),
                Err(MemoryServiceError::AlreadyExists { .. })
                    if request.on_conflict == ImportConflict::Update =>
                {
                    let target = MemoryTarget::Name {
                        name: imported.name.clone(),
                        scope: Some(kind),
                    };
                    let before = self.resolve(&caller, &target, false).await.ok();
                    match self
                        .do_update(
                            &caller,
                            MemoryPatch {
                                target,
                                expected_revision: None,
                                name: None,
                                description: Some(imported.description.clone()),
                                body: Some(BodyEdit::Replace(imported.body.clone())),
                            },
                            &cmd,
                        )
                        .await
                    {
                        Ok(e) if before.as_ref().is_some_and(|b| b.revision == e.revision) => {
                            ImportResult::new(path, ImportOutcome::Unchanged).entry(&e)
                        }
                        Ok(e) => ImportResult::new(path, ImportOutcome::Updated).entry(&e),
                        Err(e) => {
                            ImportResult::new(path, ImportOutcome::Failed).because(e.to_string())
                        }
                    }
                }
                Err(MemoryServiceError::AlreadyExists {
                    near_duplicates, ..
                }) => {
                    let mut r = ImportResult::new(path, ImportOutcome::Skipped)
                        .because("a memory with this name already exists in the target scope");
                    if let Some(existing) = near_duplicates
                        .iter()
                        .find(|e| e.content.name == imported.name)
                    {
                        r = r.entry(existing);
                    }
                    r
                }
                Err(e @ MemoryServiceError::Port(_)) => return Err(e.into()),
                Err(e) => ImportResult::new(path, ImportOutcome::Failed).because(e.to_string()),
            };
            results.push(result);
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names() {
        assert!(valid_file_name("build-command.md"));
        assert!(!valid_file_name("../x.md"));
        assert!(!valid_file_name("dir/x.md"));
        assert!(!valid_file_name(".hidden.md"));
        assert!(!valid_file_name("x.txt"));
        assert!(!valid_file_name(""));
    }
}
