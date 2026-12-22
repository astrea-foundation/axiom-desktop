use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{File, OpenOptions},
    io::{Cursor, Read as _, Write as _},
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use git2::{DiffFormat, DiffOptions, Repository, StatusOptions};
use globset::Glob;
use ignore::WalkBuilder;
use image::{ImageDecoder as _, ImageFormat, ImageReader, metadata::Orientation};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use similar::{ChangeTag, TextDiff};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _},
    process::Command,
    sync::{Mutex, Semaphore, watch},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    AxiomError, Result,
    policy::{Effect, EffectAuthorizer},
};

pub(crate) fn reject_parent_components(input: &Path) -> Result<()> {
    if input
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(AxiomError::OutsideWorkspace(input.to_path_buf()));
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Workspace {
    root: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileRead {
    pub path: PathBuf,
    pub content: String,
    pub start_line: usize,
    pub end_line: usize,
    pub sha256: String,
    pub truncated: bool,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImageFileRead {
    pub path: PathBuf,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
    pub sha256: String,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileMetadata {
    pub path: PathBuf,
    pub kind: String,
    pub size_bytes: u64,
    pub readonly: bool,
    pub executable: bool,
    pub content: ContentClassification,
    pub provenance: SourceClassification,
    pub modified_unix_seconds: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentClassification {
    Text,
    Binary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceClassification {
    Authored,
    LikelyGenerated,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextRange {
    pub path: PathBuf,
    pub start_line: usize,
    pub end_line: usize,
    pub content: String,
    pub sha256: String,
    pub score: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitStatusEntry {
    pub path: PathBuf,
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitCommitSummary {
    pub id: String,
    pub summary: String,
    pub author: String,
    pub unix_seconds: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitInspection {
    pub branch: Option<String>,
    pub head: Option<String>,
    pub status: Vec<GitStatusEntry>,
    pub recent_commits: Vec<GitCommitSummary>,
    pub diff: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatchOutcome {
    pub path: PathBuf,
    pub old_sha256: Option<String>,
    pub new_sha256: String,
    pub diff: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructuredPatch {
    pub edits: Vec<EditIntent>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "operation", deny_unknown_fields)]
pub enum EditIntent {
    Create {
        path: PathBuf,
        content: String,
        #[serde(default, rename = "file_permissions", alias = "mode")]
        mode: Option<u32>,
    },
    Update {
        path: PathBuf,
        expected_sha256: String,
        content: String,
        #[serde(default = "default_true")]
        preserve_line_endings: bool,
    },
    Delete {
        path: PathBuf,
        expected_sha256: String,
    },
}

const fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StructuredEditOutcome {
    pub operation: String,
    pub path: PathBuf,
    pub old_sha256: Option<String>,
    pub new_sha256: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatchTransactionOutcome {
    pub edits: Vec<StructuredEditOutcome>,
    pub changed_paths: Vec<PathBuf>,
    pub diff: String,
    pub diff_truncated: bool,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreparedOperation {
    Create,
    Update,
    Delete,
}

struct PreparedEdit {
    operation: PreparedOperation,
    path: PathBuf,
    relative: PathBuf,
    expected_sha256: Option<String>,
    old_sha256: Option<String>,
    new_sha256: Option<String>,
    staged: Option<PathBuf>,
    backup: Option<PathBuf>,
    installed: bool,
    diff: String,
}

impl Workspace {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().canonicalize()?;
        if !root.is_dir() {
            return Err(AxiomError::Config(format!(
                "workspace is not a directory: {}",
                root.display()
            )));
        }
        Ok(Self { root })
    }

    /// Discover the nearest repository root, falling back to the supplied
    /// directory when it is not inside a Git worktree.
    pub fn discover(start: impl AsRef<Path>) -> Result<Self> {
        let start = start.as_ref().canonicalize()?;
        let directory = if start.is_dir() {
            start
        } else {
            start
                .parent()
                .ok_or_else(|| AxiomError::Config("workspace path has no parent".into()))?
                .to_path_buf()
        };
        let root = directory
            .ancestors()
            .find(|ancestor| ancestor.join(".git").exists())
            .unwrap_or(&directory)
            .to_path_buf();
        Self::new(root)
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn resolve_existing(&self, input: impl AsRef<Path>) -> Result<PathBuf> {
        let candidate = self.candidate(input.as_ref())?;
        let canonical = candidate.canonicalize()?;
        self.ensure_inside(canonical)
    }

    pub fn resolve_for_write(&self, input: impl AsRef<Path>) -> Result<PathBuf> {
        let candidate = self.candidate(input.as_ref())?;
        if candidate.exists() {
            return self.resolve_existing(candidate);
        }
        let parent = candidate
            .parent()
            .ok_or_else(|| AxiomError::OutsideWorkspace(candidate.clone()))?;
        let parent = parent.canonicalize()?;
        let parent = self.ensure_inside(parent)?;
        let name = candidate
            .file_name()
            .ok_or_else(|| AxiomError::OutsideWorkspace(candidate.clone()))?;
        Ok(parent.join(name))
    }

    /// Resolve a file that is about to be deleted. Parent folders may be links,
    /// but the named entry itself must not be one: its content and hash describe
    /// the target, so deleting either of them would be a guess.
    pub(crate) fn resolve_for_delete(&self, input: impl AsRef<Path>) -> Result<PathBuf> {
        let candidate = self.candidate(input.as_ref())?;
        let (Some(parent), Some(name)) = (candidate.parent(), candidate.file_name()) else {
            return Err(AxiomError::OutsideWorkspace(candidate));
        };
        let path = self.ensure_inside(parent.canonicalize()?)?.join(name);
        if std::fs::symlink_metadata(&path)?.file_type().is_symlink() {
            return Err(AxiomError::Tool(format!(
                "{} is a symbolic link; apply_patch deletes regular files only and did not change the link or its target",
                self.relative(&path).display()
            )));
        }
        // Use the name as stored on disk, also on case-insensitive volumes.
        self.resolve_existing(path)
    }

    pub fn list(&self, path: impl AsRef<Path>, max_entries: usize) -> Result<Vec<PathBuf>> {
        let directory = self.resolve_existing(path)?;
        let mut entries = std::fs::read_dir(directory)?
            .take(max_entries.saturating_add(1))
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        if entries.len() > max_entries {
            entries.truncate(max_entries);
        }
        entries.sort();
        Ok(entries
            .into_iter()
            .map(|path| self.relative(&path))
            .collect())
    }

    pub fn glob(
        &self,
        pattern: &str,
        max_entries: usize,
        include_ignored: bool,
    ) -> Result<Vec<PathBuf>> {
        self.glob_until(
            pattern,
            max_entries,
            include_ignored,
            &CancellationToken::new(),
        )
    }

    pub(crate) fn glob_until(
        &self,
        pattern: &str,
        max_entries: usize,
        include_ignored: bool,
        cancellation: &CancellationToken,
    ) -> Result<Vec<PathBuf>> {
        if pattern.trim().is_empty() {
            return Err(AxiomError::Tool("glob pattern cannot be empty".into()));
        }
        let matcher = Glob::new(pattern)
            .map_err(|error| AxiomError::Tool(format!("invalid glob pattern: {error}")))?
            .compile_matcher();
        let mut builder = WalkBuilder::new(&self.root);
        builder
            .hidden(false)
            .git_ignore(!include_ignored)
            .git_global(!include_ignored)
            .git_exclude(!include_ignored)
            .ignore(!include_ignored);
        let mut paths = Vec::new();
        for entry in builder.build().filter_map(std::result::Result::ok) {
            if cancellation.is_cancelled() {
                return Err(AxiomError::Cancelled);
            }
            let relative = self.relative(entry.path());
            if relative.as_os_str().is_empty()
                || relative.starts_with(".git")
                || !matcher.is_match(&relative)
            {
                continue;
            }
            paths.push(relative);
            if paths.len() >= max_entries {
                break;
            }
        }
        paths.sort();
        Ok(paths)
    }

    pub fn metadata(&self, path: impl AsRef<Path>) -> Result<FileMetadata> {
        let input = path.as_ref();
        let candidate = self.candidate(input)?;
        let link_metadata = std::fs::symlink_metadata(&candidate)?;
        let resolved = self.resolve_existing(&candidate)?;
        let metadata = std::fs::metadata(&resolved)?;
        let kind = if link_metadata.file_type().is_symlink() {
            "symlink"
        } else if metadata.is_file() {
            "file"
        } else if metadata.is_dir() {
            "directory"
        } else {
            "special"
        };
        let prefix = if metadata.is_file() {
            read_verified_prefix(&resolved, &self.root, 8192)?
        } else {
            Vec::new()
        };
        Ok(FileMetadata {
            path: self.relative(&candidate),
            kind: kind.into(),
            size_bytes: metadata.len(),
            readonly: metadata.permissions().readonly(),
            executable: is_executable(&resolved, &metadata),
            content: if looks_binary(&prefix) {
                ContentClassification::Binary
            } else {
                ContentClassification::Text
            },
            provenance: if likely_generated(&self.relative(&candidate), &prefix) {
                SourceClassification::LikelyGenerated
            } else {
                SourceClassification::Authored
            },
            modified_unix_seconds: metadata
                .modified()
                .ok()
                .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|value| value.as_secs()),
        })
    }

    pub async fn search(
        &self,
        query: &str,
        max_matches: usize,
        max_file_bytes: u64,
        authorization: &dyn EffectAuthorizer,
        cancellation: CancellationToken,
    ) -> Result<Vec<String>> {
        if query.is_empty() {
            return Err(AxiomError::Tool("search query cannot be empty".into()));
        }
        let mut matches = Vec::new();
        let walker = WalkBuilder::new(&self.root)
            .hidden(false)
            .git_ignore(true)
            .git_global(true)
            .build();
        for entry in walker.filter_map(std::result::Result::ok) {
            if matches.len() >= max_matches {
                break;
            }
            let metadata = match entry.metadata() {
                Ok(metadata) if metadata.is_file() && metadata.len() <= max_file_bytes => metadata,
                _ => continue,
            };
            let _ = metadata;
            let Ok(path) = self.resolve_existing(entry.path()) else {
                continue;
            };
            match authorization
                .authorize(
                    Effect::FileRead { path: path.clone() },
                    cancellation.clone(),
                )
                .await
            {
                Ok(()) => {}
                Err(AxiomError::PermissionDenied(_)) => continue,
                Err(error) => return Err(error),
            }
            let relative = self.relative(&path);
            let Ok(read) = self.read_resolved(
                &path,
                1,
                100_000,
                usize::try_from(max_file_bytes).unwrap_or(usize::MAX),
            ) else {
                continue;
            };
            for (index, line) in read.content.lines().enumerate() {
                if line.contains(query) {
                    matches.push(format!(
                        "{}:{}:{}",
                        relative.display(),
                        index + 1,
                        line.trim()
                    ));
                    if matches.len() >= max_matches {
                        break;
                    }
                }
            }
        }
        Ok(matches)
    }

    pub async fn select_context(
        &self,
        query: &str,
        max_files: usize,
        max_bytes: usize,
        authorization: &dyn EffectAuthorizer,
        cancellation: CancellationToken,
    ) -> Result<Vec<ContextRange>> {
        if query.trim().is_empty() {
            return Err(AxiomError::Tool("context query cannot be empty".into()));
        }
        let needle = query.to_lowercase();
        let mut candidates = Vec::new();
        let walker = WalkBuilder::new(&self.root)
            .hidden(false)
            .git_ignore(true)
            .git_global(true)
            .build();
        for entry in walker.filter_map(std::result::Result::ok) {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_file() || metadata.len() > 2 * 1024 * 1024 {
                continue;
            }
            let Ok(path) = self.resolve_existing(entry.path()) else {
                continue;
            };
            match authorization
                .authorize(
                    Effect::FileRead { path: path.clone() },
                    cancellation.clone(),
                )
                .await
            {
                Ok(()) => {}
                Err(AxiomError::PermissionDenied(_)) => continue,
                Err(error) => return Err(error),
            }
            let relative = self.relative(&path);
            let Ok(read) = self.read_resolved(&path, 1, 100_000, 2 * 1024 * 1024) else {
                continue;
            };
            let lines: Vec<_> = read.content.lines().collect();
            let matches: Vec<_> = lines
                .iter()
                .enumerate()
                .filter_map(|(index, line)| line.to_lowercase().contains(&needle).then_some(index))
                .collect();
            if matches.is_empty() {
                continue;
            }
            let first = matches[0];
            let start = first.saturating_sub(3);
            let end = (matches[matches.len() - 1] + 4).min(lines.len());
            let content = lines[start..end].join("\n");
            let name_bonus =
                usize::from(relative.to_string_lossy().to_lowercase().contains(&needle));
            candidates.push(ContextRange {
                path: relative,
                start_line: start + 1,
                end_line: end,
                content,
                sha256: read.sha256,
                score: matches
                    .len()
                    .saturating_mul(10)
                    .saturating_add(name_bonus * 25),
            });
        }
        candidates.sort_by(|left, right| {
            right
                .score
                .cmp(&left.score)
                .then_with(|| left.path.cmp(&right.path))
        });
        let mut retained = Vec::new();
        let mut retained_bytes = 0_usize;
        for mut range in candidates.into_iter().take(max_files) {
            let remaining = max_bytes.saturating_sub(retained_bytes);
            if remaining == 0 {
                break;
            }
            let mut truncated = false;
            range.content = truncate_utf8(&range.content, remaining, &mut truncated);
            range.end_line = range
                .start_line
                .saturating_add(range.content.lines().count().saturating_sub(1));
            retained_bytes = retained_bytes.saturating_add(range.content.len());
            retained.push(range);
            if truncated {
                break;
            }
        }
        Ok(retained)
    }

    pub async fn inspect_git(
        &self,
        max_status: usize,
        max_commits: usize,
        max_diff_bytes: usize,
        authorization: &dyn EffectAuthorizer,
        cancellation: CancellationToken,
    ) -> Result<GitInspection> {
        // Enumerating index/tree names does not open worktree content. Authorize
        // them before libgit2 status hashing or diff generation can read bytes.
        let candidates = self.git_read_candidates()?;
        let mut allowed = Vec::new();
        for path in candidates {
            let Ok(resolved) = self.resolve_for_write(&path) else {
                continue;
            };
            match authorization
                .authorize(Effect::FileRead { path: resolved }, cancellation.clone())
                .await
            {
                Ok(()) => allowed.push(path),
                Err(AxiomError::PermissionDenied(_)) => {}
                Err(error) => return Err(error),
            }
        }
        self.inspect_git_paths(max_status, max_commits, max_diff_bytes, &allowed)
    }

    fn git_read_candidates(&self) -> Result<Vec<PathBuf>> {
        let repository = Repository::discover(&self.root)
            .map_err(|error| AxiomError::Tool(format!("not a Git repository: {error}")))?;
        let workdir = repository
            .workdir()
            .ok_or_else(|| AxiomError::Tool("bare Git repositories are not supported".into()))?
            .canonicalize()?;
        if self.root != workdir {
            return Err(AxiomError::OutsideWorkspace(workdir));
        }
        let mut paths = std::collections::BTreeSet::new();
        for entry in repository.index()?.iter() {
            if let Ok(path) = std::str::from_utf8(&entry.path) {
                paths.insert(PathBuf::from(path));
            }
        }
        if let Ok(head) = repository.head()
            && let Ok(tree) = head.peel_to_tree()
        {
            tree.walk(git2::TreeWalkMode::PreOrder, |prefix, entry| {
                if entry.kind() != Some(git2::ObjectType::Tree)
                    && let Ok(name) = entry.name()
                {
                    paths.insert(PathBuf::from(format!("{prefix}{name}")));
                }
                git2::TreeWalkResult::Ok
            })?;
        }
        for path in self.glob("**/*", 10_000, false)? {
            if self.root.join(&path).is_file() {
                paths.insert(path);
            }
        }
        Ok(paths.into_iter().collect())
    }

    fn inspect_git_paths(
        &self,
        max_status: usize,
        max_commits: usize,
        max_diff_bytes: usize,
        allowed: &[PathBuf],
    ) -> Result<GitInspection> {
        let repository = Repository::discover(&self.root)
            .map_err(|error| AxiomError::Tool(format!("not a Git repository: {error}")))?;
        let workdir = repository
            .workdir()
            .ok_or_else(|| AxiomError::Tool("bare Git repositories are not supported".into()))?
            .canonicalize()?;
        if self.root != workdir {
            return Err(AxiomError::OutsideWorkspace(workdir));
        }
        let head = repository.head().ok();
        let branch = head
            .as_ref()
            .and_then(|head| head.shorthand().ok())
            .map(str::to_owned);
        let head_id = head
            .as_ref()
            .and_then(git2::Reference::target)
            .map(|id| id.to_string());

        let mut options = StatusOptions::new();
        options
            .include_untracked(true)
            .recurse_untracked_dirs(true)
            .include_ignored(false)
            .exclude_submodules(true)
            .disable_pathspec_match(true);
        for path in allowed {
            options.pathspec(path)?;
        }
        // Empty pathspec means all files to libgit2, so do not call it at all
        // when no worktree files were authorized.
        let statuses = if allowed.is_empty() {
            Vec::new()
        } else {
            repository
                .statuses(Some(&mut options))?
                .iter()
                .take(max_status)
                .map(|entry| GitStatusEntry {
                    path: PathBuf::from(entry.path().unwrap_or("(non-utf8 path)")),
                    status: format!("{:?}", entry.status()),
                })
                .collect()
        };

        let mut recent_commits = Vec::new();
        if let Ok(mut walk) = repository.revwalk()
            && walk.push_head().is_ok()
        {
            for id in walk.take(max_commits).filter_map(std::result::Result::ok) {
                let Ok(commit) = repository.find_commit(id) else {
                    continue;
                };
                recent_commits.push(GitCommitSummary {
                    id: id.to_string(),
                    summary: commit
                        .summary()
                        .ok()
                        .flatten()
                        .unwrap_or("(no summary)")
                        .to_owned(),
                    author: commit.author().name().unwrap_or("unknown").to_owned(),
                    unix_seconds: commit.time().seconds(),
                });
            }
        }

        let head_tree = repository
            .head()
            .ok()
            .and_then(|head| head.peel_to_tree().ok());
        let mut diff_options = DiffOptions::new();
        diff_options
            .disable_pathspec_match(true)
            .ignore_submodules(true);
        for path in allowed {
            diff_options.pathspec(path)?;
        }
        let output = std::cell::RefCell::new(Vec::new());
        let truncated = std::cell::Cell::new(false);
        if !allowed.is_empty() {
            let diff =
                repository.diff_tree_to_workdir(head_tree.as_ref(), Some(&mut diff_options))?;
            diff.print(DiffFormat::Patch, |_delta, _hunk, line| {
                let mut output = output.borrow_mut();
                let available = max_diff_bytes.saturating_sub(output.len());
                if available == 0 {
                    truncated.set(true);
                    return true;
                }
                let prefix =
                    matches!(line.origin(), '+' | '-' | ' ').then_some(line.origin() as u8);
                let content = line.content();
                let total = content.len().saturating_add(usize::from(prefix.is_some()));
                if let Some(prefix) = prefix
                    && output.len() < max_diff_bytes
                {
                    output.push(prefix);
                }
                let remaining = max_diff_bytes.saturating_sub(output.len());
                output.extend_from_slice(&content[..content.len().min(remaining)]);
                truncated.set(truncated.get() || total > available);
                true
            })?;
        }
        let diff = String::from_utf8_lossy(&output.into_inner()).into_owned();
        Ok(GitInspection {
            branch,
            head: head_id,
            status: statuses,
            recent_commits,
            diff,
            truncated: truncated.get(),
        })
    }

    pub fn read(
        &self,
        path: impl AsRef<Path>,
        start_line: usize,
        max_lines: usize,
        max_bytes: usize,
    ) -> Result<FileRead> {
        self.read_resolved(
            &self.resolve_existing(path)?,
            start_line,
            max_lines,
            max_bytes,
        )
    }

    // Do not resolve again after authorization: a replacement symlink must not
    // redirect an approved path to a different file.
    pub(crate) fn read_resolved(
        &self,
        path: &Path,
        start_line: usize,
        max_lines: usize,
        max_bytes: usize,
    ) -> Result<FileRead> {
        const MAX_INSPECT_BYTES: u64 = 8 * 1024 * 1024;
        let mut file = open_verified(path, &self.root)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(AxiomError::Tool(format!(
                "special file cannot be read: {}",
                self.relative(path).display()
            )));
        }
        if metadata.len() > MAX_INSPECT_BYTES {
            return Err(AxiomError::Tool(format!(
                "large file omitted: {} is {} bytes (limit {MAX_INSPECT_BYTES}); inspect metadata or select a smaller source file",
                self.relative(path).display(),
                metadata.len()
            )));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
        file.read_to_end(&mut bytes)?;
        if bytes.iter().take(8192).any(|byte| *byte == 0) {
            let hint = supported_image_mime(&bytes).map_or("", |_| {
                " (supported image file; use read_image with a vision-capable model to inspect it)"
            });
            return Err(AxiomError::Tool(format!(
                "binary file cannot be read as text: {}{hint}",
                self.relative(path).display()
            )));
        }
        let sha256 = digest(&bytes);
        let full = std::str::from_utf8(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
            .map_err(|_| {
            let hint = supported_image_mime(&bytes).map_or("", |_| {
                " (supported image file; use read_image with a vision-capable model to inspect it)"
            });
            AxiomError::Tool(format!(
                "text file is not valid UTF-8: {}{hint}",
                self.relative(path).display()
            ))
        })?;
        let start_line = start_line.max(1);
        let lines: Vec<_> = full
            .lines()
            .skip(start_line - 1)
            .take(max_lines.saturating_add(1))
            .collect();
        let mut truncated = lines.len() > max_lines;
        let selected = lines
            .into_iter()
            .take(max_lines)
            .collect::<Vec<_>>()
            .join("\n");
        let content = truncate_utf8(&selected, max_bytes, &mut truncated);
        let line_count = content.lines().count();
        Ok(FileRead {
            path: self.relative(path),
            content,
            start_line,
            end_line: start_line.saturating_add(line_count.saturating_sub(1)),
            sha256,
            truncated,
            size_bytes: metadata.len(),
        })
    }

    pub fn read_image(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<(ImageFileRead, axiom_inference::ImageContent)> {
        self.read_image_resolved(&self.resolve_existing(path)?)
    }

    pub(crate) fn read_image_resolved(
        &self,
        path: &Path,
    ) -> Result<(ImageFileRead, axiom_inference::ImageContent)> {
        const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;
        let max_bytes = axiom_inference::MAX_IMAGE_BYTES;
        let file = open_verified(path, &self.root)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(AxiomError::Tool(format!(
                "special file cannot be read as an image: {}",
                self.relative(path).display()
            )));
        }
        if metadata.len() > max_bytes as u64 {
            return Err(AxiomError::Tool(format!(
                "image file too large: {} is {} bytes (limit {max_bytes})",
                self.relative(path).display(),
                metadata.len()
            )));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
        file.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > max_bytes {
            return Err(AxiomError::Tool(format!(
                "image file too large: {} exceeds {max_bytes} bytes",
                self.relative(path).display()
            )));
        }
        let Some((format, mime_type)) = supported_image_format(&bytes) else {
            return Err(AxiomError::Tool(format!(
                "unsupported image format: {} (expected PNG, JPEG, WebP, or GIF)",
                self.relative(path).display()
            )));
        };
        let mut reader = ImageReader::with_format(Cursor::new(bytes.as_slice()), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let mut decoder = reader.into_decoder().map_err(|_| {
            AxiomError::Tool(format!(
                "could not decode image file: {}",
                self.relative(path).display()
            ))
        })?;
        let (raw_width, raw_height) = decoder.dimensions();
        if raw_width == 0
            || raw_height == 0
            || u64::from(raw_width) * u64::from(raw_height) > MAX_IMAGE_PIXELS
        {
            return Err(AxiomError::Tool(format!(
                "image dimensions out of bounds: {} ({raw_width}x{raw_height})",
                self.relative(path).display()
            )));
        }
        let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
        let (width, height) = match orientation {
            Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH => (raw_height, raw_width),
            _ => (raw_width, raw_height),
        };
        let sha256 = digest(&bytes);
        let size_bytes = bytes.len() as u64;
        let image = axiom_inference::ImageContent {
            mime_type: mime_type.into(),
            data: STANDARD.encode(&bytes),
        };
        image.validate().map_err(|_| {
            AxiomError::Tool(format!(
                "invalid image file: {}",
                self.relative(path).display()
            ))
        })?;
        Ok((
            ImageFileRead {
                path: self.relative(path),
                mime_type: mime_type.into(),
                width,
                height,
                size_bytes,
                sha256,
                note: "The image is supplied as visual input after the tool responses.".into(),
            },
            image,
        ))
    }

    pub fn apply_structured_patch(
        &self,
        patch: &StructuredPatch,
        max_diff_bytes: usize,
    ) -> Result<PatchTransactionOutcome> {
        self.apply_structured_patch_inner(patch, max_diff_bytes, None)
    }

    fn apply_structured_patch_inner(
        &self,
        patch: &StructuredPatch,
        max_diff_bytes: usize,
        fail_after_commits: Option<usize>,
    ) -> Result<PatchTransactionOutcome> {
        const MAX_EDITS: usize = 100;
        const MAX_CONTENT_BYTES: usize = 8 * 1024 * 1024;
        if patch.edits.is_empty() || patch.edits.len() > MAX_EDITS {
            return Err(AxiomError::Tool(format!(
                "a patch must contain between 1 and {MAX_EDITS} edits"
            )));
        }
        let mut prepared = Vec::with_capacity(patch.edits.len());
        let mut paths = HashSet::new();
        let mut content_bytes = 0_usize;
        for edit in &patch.edits {
            let item = match self.prepare_edit(edit, &mut content_bytes, MAX_CONTENT_BYTES) {
                Ok(item) => item,
                Err(error) => {
                    cleanup_staged(&prepared);
                    return Err(error);
                }
            };
            if !paths.insert(item.path.clone()) {
                cleanup_staged(&prepared);
                if let Some(staged) = &item.staged {
                    let _ = std::fs::remove_file(staged);
                }
                return Err(AxiomError::Tool(format!(
                    "patch contains duplicate target {}",
                    item.relative.display()
                )));
            }
            prepared.push(item);
        }

        let commit = (|| -> Result<()> {
            for (index, edit) in prepared.iter_mut().enumerate() {
                match edit.operation {
                    PreparedOperation::Create => {
                        if std::fs::symlink_metadata(&edit.path).is_ok() {
                            return Err(AxiomError::Tool(format!(
                                "create conflict: {} now exists",
                                edit.relative.display()
                            )));
                        }
                        std::fs::rename(
                            edit.staged.as_ref().expect("create has staged file"),
                            &edit.path,
                        )?;
                        edit.staged = None;
                        edit.installed = true;
                    }
                    PreparedOperation::Update | PreparedOperation::Delete => {
                        let current = read_edit_target(&edit.path, &self.root, MAX_CONTENT_BYTES)?;
                        let current_sha = digest(&current.0);
                        if edit.expected_sha256.as_deref() != Some(&current_sha) {
                            return Err(AxiomError::Tool(format!(
                                "stale edit during commit for {}: expected {}, found {current_sha}",
                                edit.relative.display(),
                                edit.expected_sha256.as_deref().unwrap_or("(missing)")
                            )));
                        }
                        let backup = sibling_artifact(&edit.path, "backup");
                        std::fs::rename(&edit.path, &backup)?;
                        edit.backup = Some(backup);
                        if edit.operation == PreparedOperation::Update {
                            std::fs::rename(
                                edit.staged.as_ref().expect("update has staged file"),
                                &edit.path,
                            )?;
                            edit.staged = None;
                            edit.installed = true;
                        }
                    }
                }
                if fail_after_commits == Some(index + 1) {
                    return Err(AxiomError::Tool(format!(
                        "injected commit failure after {} edit(s)",
                        index + 1
                    )));
                }
            }
            Ok(())
        })();

        if let Err(error) = commit {
            let rollback_errors = rollback_prepared(&mut prepared);
            if rollback_errors.is_empty() {
                return Err(error);
            }
            return Err(AxiomError::Tool(format!(
                "{error}; rollback needs manual recovery: {}",
                rollback_errors.join("; ")
            )));
        }

        let mut warnings = Vec::new();
        for edit in &prepared {
            if let Some(backup) = &edit.backup
                && let Err(error) = std::fs::remove_file(backup)
            {
                warnings.push(format!(
                    "committed edit but could not remove backup {}: {error}",
                    backup.display()
                ));
            }
        }
        let mut diff = prepared
            .iter()
            .map(|edit| edit.diff.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let mut diff_truncated = false;
        diff = truncate_utf8(&diff, max_diff_bytes, &mut diff_truncated);
        let changed_paths = prepared
            .iter()
            .map(|edit| edit.relative.clone())
            .collect::<Vec<_>>();
        let edits = prepared
            .into_iter()
            .map(|edit| StructuredEditOutcome {
                operation: match edit.operation {
                    PreparedOperation::Create => "create",
                    PreparedOperation::Update => "update",
                    PreparedOperation::Delete => "delete",
                }
                .into(),
                path: edit.relative,
                old_sha256: edit.old_sha256,
                new_sha256: edit.new_sha256,
            })
            .collect();
        Ok(PatchTransactionOutcome {
            edits,
            changed_paths,
            diff,
            diff_truncated,
            warnings,
        })
    }

    fn prepare_edit(
        &self,
        edit: &EditIntent,
        total_content_bytes: &mut usize,
        max_content_bytes: usize,
    ) -> Result<PreparedEdit> {
        match edit {
            EditIntent::Create {
                path,
                content,
                mode,
            } => {
                if mode.is_some_and(|mode| mode > 0o777) {
                    return Err(AxiomError::Tool(
                        "create mode must be between 0000 and 0777".into(),
                    ));
                }
                *total_content_bytes = total_content_bytes.saturating_add(content.len());
                ensure_patch_content_budget(*total_content_bytes, max_content_bytes)?;
                let path = self.resolve_for_write(path)?;
                if std::fs::symlink_metadata(&path).is_ok() {
                    return Err(AxiomError::Tool(format!(
                        "create target already exists: {}",
                        self.relative(&path).display()
                    )));
                }
                let staged = stage_content(&path, content.as_bytes(), None, *mode)?;
                let relative = self.relative(&path);
                Ok(PreparedEdit {
                    operation: PreparedOperation::Create,
                    relative: relative.clone(),
                    path: path.clone(),
                    expected_sha256: None,
                    old_sha256: None,
                    new_sha256: Some(digest(content.as_bytes())),
                    staged: Some(staged),
                    backup: None,
                    installed: false,
                    diff: file_diff(&relative, None, Some(content)),
                })
            }
            EditIntent::Update {
                path,
                expected_sha256,
                content,
                preserve_line_endings,
            } => {
                let path = self.resolve_existing(path)?;
                let (old, permissions) = read_edit_target(&path, &self.root, max_content_bytes)?;
                let old_sha256 = digest(&old);
                if expected_sha256 != &old_sha256 {
                    return Err(AxiomError::Tool(format!(
                        "stale edit: expected {expected_sha256}, found {old_sha256}"
                    )));
                }
                let old_text = String::from_utf8(old).map_err(|_| {
                    AxiomError::Tool("structured updates require a UTF-8 target".into())
                })?;
                let content = if *preserve_line_endings {
                    preserve_newlines(&old_text, content)
                } else {
                    content.clone()
                };
                *total_content_bytes = total_content_bytes.saturating_add(content.len());
                ensure_patch_content_budget(*total_content_bytes, max_content_bytes)?;
                let staged = stage_content(&path, content.as_bytes(), Some(permissions), None)?;
                let relative = self.relative(&path);
                Ok(PreparedEdit {
                    operation: PreparedOperation::Update,
                    relative: relative.clone(),
                    path: path.clone(),
                    expected_sha256: Some(expected_sha256.clone()),
                    old_sha256: Some(old_sha256),
                    new_sha256: Some(digest(content.as_bytes())),
                    staged: Some(staged),
                    backup: None,
                    installed: false,
                    diff: file_diff(&relative, Some(&old_text), Some(&content)),
                })
            }
            EditIntent::Delete {
                path,
                expected_sha256,
            } => {
                let path = self.resolve_for_delete(path)?;
                let (old, _permissions) = read_edit_target(&path, &self.root, max_content_bytes)?;
                let old_sha256 = digest(&old);
                if expected_sha256 != &old_sha256 {
                    return Err(AxiomError::Tool(format!(
                        "stale delete: expected {expected_sha256}, found {old_sha256}"
                    )));
                }
                let old_text = String::from_utf8(old).map_err(|_| {
                    AxiomError::Tool("structured deletes require a UTF-8 target".into())
                })?;
                let relative = self.relative(&path);
                Ok(PreparedEdit {
                    operation: PreparedOperation::Delete,
                    relative: relative.clone(),
                    path: path.clone(),
                    expected_sha256: Some(expected_sha256.clone()),
                    old_sha256: Some(old_sha256),
                    new_sha256: None,
                    staged: None,
                    backup: None,
                    installed: false,
                    diff: file_diff(&relative, Some(&old_text), None),
                })
            }
        }
    }

    pub fn apply_replacement(
        &self,
        path: impl AsRef<Path>,
        old: &str,
        new: &str,
        expected_sha256: Option<&str>,
    ) -> Result<PatchOutcome> {
        let path = self.resolve_for_write(path)?;
        let (old_content, old_sha256) = if path.exists() {
            let (bytes, _permissions) = read_edit_target(&path, &self.root, 8 * 1024 * 1024)?;
            let sha = digest(&bytes);
            if let Some(expected) = expected_sha256
                && expected != sha
            {
                return Err(AxiomError::Tool(format!(
                    "stale edit: expected {expected}, found {sha}"
                )));
            }
            (
                String::from_utf8(bytes)
                    .map_err(|_| AxiomError::Tool("cannot edit a non-UTF-8 file".into()))?,
                Some(sha),
            )
        } else {
            if !old.is_empty() {
                return Err(AxiomError::Tool(
                    "new file replacement must use an empty old string".into(),
                ));
            }
            (String::new(), None)
        };

        let new_content = if old.is_empty() {
            if old_content.is_empty() {
                new.to_owned()
            } else {
                return Err(AxiomError::Tool(
                    "empty replacement is allowed only for a new/empty file".into(),
                ));
            }
        } else {
            let count = old_content.matches(old).count();
            if count != 1 {
                return Err(AxiomError::Tool(format!(
                    "replacement must match exactly once; found {count} matches"
                )));
            }
            old_content.replacen(old, new, 1)
        };

        let relative = self.relative(&path);
        let edit = if let Some(old_sha256) = &old_sha256 {
            EditIntent::Update {
                path: relative.clone(),
                expected_sha256: old_sha256.clone(),
                content: new_content.clone(),
                preserve_line_endings: false,
            }
        } else {
            EditIntent::Create {
                path: relative.clone(),
                content: new_content.clone(),
                mode: None,
            }
        };
        self.apply_structured_patch(&StructuredPatch { edits: vec![edit] }, 128 * 1024)?;

        Ok(PatchOutcome {
            path: relative,
            old_sha256,
            new_sha256: digest(new_content.as_bytes()),
            diff: unified_diff(&old_content, &new_content),
        })
    }

    fn candidate(&self, input: &Path) -> Result<PathBuf> {
        reject_parent_components(input)?;
        Ok(if input.is_absolute() {
            input.to_path_buf()
        } else {
            self.root.join(input)
        })
    }

    fn ensure_inside(&self, path: PathBuf) -> Result<PathBuf> {
        if path.starts_with(&self.root) {
            Ok(path)
        } else {
            Err(AxiomError::OutsideWorkspace(path))
        }
    }

    fn relative(&self, path: &Path) -> PathBuf {
        path.strip_prefix(&self.root).unwrap_or(path).to_path_buf()
    }
}

fn ensure_patch_content_budget(bytes: usize, max_bytes: usize) -> Result<()> {
    if bytes > max_bytes {
        Err(AxiomError::Tool(format!(
            "patch content exceeds the {max_bytes}-byte transaction budget"
        )))
    } else {
        Ok(())
    }
}

fn read_edit_target(
    path: &Path,
    root: &Path,
    max_bytes: usize,
) -> Result<(Vec<u8>, std::fs::Permissions)> {
    let mut file = open_verified(path, root)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(AxiomError::Tool(format!(
            "edit target is not a regular file: {}",
            path.display()
        )));
    }
    if metadata.len() > u64::try_from(max_bytes).unwrap_or(u64::MAX) {
        return Err(AxiomError::Tool(format!(
            "edit target exceeds the {max_bytes}-byte transaction budget: {}",
            path.display()
        )));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    file.read_to_end(&mut bytes)?;
    Ok((bytes, metadata.permissions()))
}

fn stage_content(
    path: &Path,
    content: &[u8],
    permissions: Option<std::fs::Permissions>,
    mode: Option<u32>,
) -> Result<PathBuf> {
    let staged = sibling_artifact(path, "stage");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(nix::libc::O_NOFOLLOW);
    }
    let result = (|| -> Result<()> {
        let mut file = options.open(&staged)?;
        file.write_all(content)?;
        file.sync_all()?;
        if let Some(permissions) = permissions {
            std::fs::set_permissions(&staged, permissions)?;
        }
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&staged);
        return Err(error);
    }
    Ok(staged)
}

fn sibling_artifact(path: &Path, purpose: &str) -> PathBuf {
    path.with_file_name(format!(
        ".{}.axiomcli-{purpose}-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("edit"),
        Uuid::new_v4()
    ))
}

fn cleanup_staged(prepared: &[PreparedEdit]) {
    for edit in prepared {
        if let Some(staged) = &edit.staged {
            let _ = std::fs::remove_file(staged);
        }
    }
}

fn rollback_prepared(prepared: &mut [PreparedEdit]) -> Vec<String> {
    let mut errors = Vec::new();
    for edit in prepared.iter_mut().rev() {
        if edit.installed
            && edit.path.exists()
            && let Err(error) = std::fs::remove_file(&edit.path)
        {
            errors.push(format!("remove {}: {error}", edit.path.display()));
            continue;
        }
        if let Some(backup) = &edit.backup
            && backup.exists()
            && let Err(error) = std::fs::rename(backup, &edit.path)
        {
            errors.push(format!(
                "restore {} from {}: {error}",
                edit.path.display(),
                backup.display()
            ));
        }
        if let Some(staged) = &edit.staged {
            let _ = std::fs::remove_file(staged);
        }
    }
    errors
}

fn preserve_newlines(old: &str, new: &str) -> String {
    let old_crlf = old
        .as_bytes()
        .windows(2)
        .filter(|pair| *pair == b"\r\n")
        .count();
    let old_lf = old.split('\n').count().saturating_sub(1);
    if old_crlf > 0 && old_crlf == old_lf {
        new.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        new.to_owned()
    }
}

fn file_diff(path: &Path, old: Option<&str>, new: Option<&str>) -> String {
    let display = path.to_string_lossy();
    let old_label = if old.is_some() {
        format!("a/{display}")
    } else {
        "/dev/null".into()
    };
    let new_label = if new.is_some() {
        format!("b/{display}")
    } else {
        "/dev/null".into()
    };
    format!(
        "--- {old_label}\n+++ {new_label}\n{}",
        unified_diff(old.unwrap_or_default(), new.unwrap_or_default())
    )
}

fn open_verified(path: &Path, root: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(AxiomError::Tool(format!(
                "refusing to follow a Windows reparse point: {}",
                path.display()
            )));
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd as _;
        let actual = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd())).canonicalize()?;
        if !actual.starts_with(root) || actual != path {
            return Err(AxiomError::OutsideWorkspace(actual));
        }
    }
    #[cfg(target_os = "macos")]
    {
        use nix::fcntl::{FcntlArg, fcntl};
        let mut actual = PathBuf::new();
        fcntl(&file, FcntlArg::F_GETPATH(&mut actual)).map_err(|error| {
            AxiomError::Tool(format!(
                "could not validate opened macOS workspace path: {error}"
            ))
        })?;
        let actual = actual.canonicalize()?;
        if !actual.starts_with(root) || actual != path {
            return Err(AxiomError::OutsideWorkspace(actual));
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let actual = path.canonicalize()?;
        if !actual.starts_with(root) || actual != path {
            return Err(AxiomError::OutsideWorkspace(actual));
        }
    }
    Ok(file)
}

fn read_verified_prefix(path: &Path, root: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    let file = open_verified(path, root)?;
    let mut bytes = Vec::new();
    file.take(u64::try_from(max_bytes).unwrap_or(u64::MAX))
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn supported_image_format(bytes: &[u8]) -> Option<(ImageFormat, &'static str)> {
    match image::guess_format(bytes).ok()? {
        ImageFormat::Png => Some((ImageFormat::Png, "image/png")),
        ImageFormat::Jpeg => Some((ImageFormat::Jpeg, "image/jpeg")),
        ImageFormat::WebP => Some((ImageFormat::WebP, "image/webp")),
        ImageFormat::Gif => Some((ImageFormat::Gif, "image/gif")),
        _ => None,
    }
}

fn supported_image_mime(bytes: &[u8]) -> Option<&'static str> {
    supported_image_format(bytes).map(|(_, mime)| mime)
}

fn looks_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0)
        || (!bytes.is_empty()
            && bytes
                .iter()
                .filter(|byte| byte.is_ascii_control() && !matches!(byte, b'\n' | b'\r' | b'\t'))
                .count()
                .saturating_mul(20)
                > bytes.len())
}

fn likely_generated(path: &Path, prefix: &[u8]) -> bool {
    let generated_directory = path.components().any(|component| {
        matches!(
            component.as_os_str().to_str(),
            Some("target" | "node_modules" | "dist" | "build" | "vendor" | "generated")
        )
    });
    let header = String::from_utf8_lossy(prefix).to_lowercase();
    generated_directory
        || header.lines().take(5).any(|line| {
            line.contains("generated file")
                || line.contains("code generated")
                || line.contains("do not edit")
        })
}

#[cfg(unix)]
fn is_executable(_path: &Path, metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(windows)]
fn is_executable(path: &Path, _metadata: &std::fs::Metadata) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "exe" | "com" | "bat" | "cmd" | "ps1"
            )
        })
}

#[cfg(not(any(unix, windows)))]
fn is_executable(_path: &Path, _metadata: &std::fs::Metadata) -> bool {
    false
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessRequest {
    pub program: String,
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: PathBuf,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub timeout_secs: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessOutcome {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackgroundSnapshot {
    pub id: String,
    pub sequence: u64,
    pub state: String,
    pub program: String,
    pub cwd: PathBuf,
    pub permission_profile: String,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub outcome: Option<ProcessOutcome>,
}

#[derive(Clone)]
struct BackgroundTask {
    session: Option<crate::app::SessionId>,
    retired: bool,
    cancellation: CancellationToken,
    state: Arc<Mutex<BackgroundSnapshot>>,
    completion: watch::Receiver<String>,
}

#[derive(Clone)]
pub struct ProcessManager {
    tasks: Arc<Mutex<HashMap<String, BackgroundTask>>>,
    max_output_bytes: usize,
    slots: Arc<Semaphore>,
    next_sequence: Arc<AtomicU64>,
    owner: Arc<ProcessManagerOwner>,
}

struct ProcessManagerOwner {
    process_groups: crate::process_env::ProcessGroupRegistry,
}

impl Drop for ProcessManagerOwner {
    fn drop(&mut self) {
        self.process_groups.terminate_all();
    }
}

impl Default for ProcessManager {
    fn default() -> Self {
        Self::new(64 * 1024)
    }
}

impl ProcessManager {
    #[must_use]
    pub fn new(max_output_bytes: usize) -> Self {
        Self::with_process_group_registry(
            max_output_bytes,
            crate::process_env::ProcessGroupRegistry::default(),
        )
    }

    #[must_use]
    pub(crate) fn with_process_group_registry(
        max_output_bytes: usize,
        process_groups: crate::process_env::ProcessGroupRegistry,
    ) -> Self {
        Self {
            tasks: Arc::new(Mutex::new(HashMap::new())),
            max_output_bytes: max_output_bytes.max(1024),
            slots: Arc::new(Semaphore::new(4)),
            next_sequence: Arc::new(AtomicU64::new(1)),
            owner: Arc::new(ProcessManagerOwner { process_groups }),
        }
    }

    pub async fn run(
        &self,
        workspace: &Workspace,
        request: &ProcessRequest,
        cancellation: CancellationToken,
    ) -> Result<ProcessOutcome> {
        Self::run_inner(
            self.max_output_bytes,
            self.owner.process_groups.clone(),
            workspace,
            request,
            cancellation,
            None,
        )
        .await
    }

    async fn run_inner(
        max_output_bytes: usize,
        process_groups: crate::process_env::ProcessGroupRegistry,
        workspace: &Workspace,
        request: &ProcessRequest,
        cancellation: CancellationToken,
        live: Option<Arc<Mutex<BackgroundSnapshot>>>,
    ) -> Result<ProcessOutcome> {
        if request.program.trim().is_empty() {
            return Err(AxiomError::Tool("program cannot be empty".into()));
        }
        if request.program.contains('\0')
            || request.args.iter().any(|argument| argument.contains('\0'))
        {
            return Err(AxiomError::Tool(
                "program and arguments must not contain NUL bytes".into(),
            ));
        }
        for (key, value) in &request.env {
            if !crate::policy::is_allowed_child_env_key(key) || value.contains('\0') {
                return Err(AxiomError::Tool(format!(
                    "child environment variable `{key}` is not allowlisted"
                )));
            }
        }
        let cwd = if request.cwd.as_os_str().is_empty() {
            workspace.root().to_path_buf()
        } else {
            workspace.resolve_existing(&request.cwd)?
        };
        if !cwd.is_dir() {
            return Err(AxiomError::Tool(format!(
                "process cwd is not a directory: {}",
                cwd.display()
            )));
        }
        let mut command = sandboxed_command(workspace, &cwd, request)?;
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        {
            command.process_group(0);
        }
        let mut child = spawn_command(command)?;
        let pid = child.id();
        // Registration is synchronous and happens before the first await after
        // spawn. If this future is cancelled or the runtime is torn down from
        // this point onward, the guard kills the complete, separately-created
        // tool process group from Drop.
        let mut process_group = process_groups.register(pid);
        #[cfg(windows)]
        let stdout = child.stdout().take();
        #[cfg(not(windows))]
        let stdout = child.stdout.take();
        let stdout = stdout.ok_or_else(|| AxiomError::Tool("missing stdout pipe".into()))?;
        #[cfg(windows)]
        let stderr = child.stderr().take();
        #[cfg(not(windows))]
        let stderr = child.stderr.take();
        let stderr = stderr.ok_or_else(|| AxiomError::Tool("missing stderr pipe".into()))?;
        let retained = Arc::new(AtomicUsize::new(0));
        let max = max_output_bytes;
        let stdout_task = tokio::spawn(read_bounded(
            stdout,
            max,
            retained.clone(),
            live.clone(),
            OutputStream::Stdout,
        ));
        let stderr_task = tokio::spawn(read_bounded(
            stderr,
            max,
            retained,
            live,
            OutputStream::Stderr,
        ));
        let mut readers = OutputReaders {
            stdout: stdout_task,
            stderr: stderr_task,
        };
        let timeout = Duration::from_secs(request.timeout_secs.clamp(1, 3600));
        let status = tokio::select! {
            () = cancellation.cancelled() => {
                terminate_process_group(pid, &mut child, &mut process_group).await;
                return Err(AxiomError::Cancelled);
            }
            result = tokio::time::timeout(timeout, wait_command_leader(&mut child)) => if let Ok(status) = result {
                status?
            } else {
                terminate_process_group(pid, &mut child, &mut process_group).await;
                return Err(AxiomError::Tool(format!("process timed out after {} seconds", timeout.as_secs())));
            }
        };
        // A process leader can exit successfully after daemonizing children.
        // End the group before waiting for output pipes, both to close inherited
        // descriptors and to ensure `run_command` never becomes an unmanaged
        // background-process escape hatch.
        process_group.terminate().await;
        #[cfg(windows)]
        child.start_kill()?;
        let ((mut stdout, stdout_truncated), (mut stderr, stderr_truncated)) =
            readers.finish(cancellation).await?;
        let mut encoding_truncated = false;
        stdout = truncate_utf8(&stdout, max_output_bytes, &mut encoding_truncated);
        let remaining = max_output_bytes.saturating_sub(stdout.len());
        stderr = truncate_utf8(&stderr, remaining, &mut encoding_truncated);
        Ok(ProcessOutcome {
            exit_code: status.code(),
            stdout,
            stderr,
            truncated: stdout_truncated || stderr_truncated || encoding_truncated,
        })
    }

    pub async fn start(
        &self,
        workspace: Workspace,
        request: ProcessRequest,
        parent: CancellationToken,
        permission_profile: String,
    ) -> Result<String> {
        self.start_owned(None, workspace, request, parent, permission_profile)
            .await
    }

    pub(crate) async fn retire_session(&self, id: &crate::app::SessionId) {
        self.tasks.lock().await.retain(|_, task| {
            if task.session.as_ref() != Some(id) {
                return true;
            }
            task.retired = true;
            task.completion.borrow().as_str() == "running"
        });
    }

    pub(crate) async fn start_owned(
        &self,
        session: Option<crate::app::SessionId>,
        workspace: Workspace,
        request: ProcessRequest,
        parent: CancellationToken,
        permission_profile: String,
    ) -> Result<String> {
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| AxiomError::Tool("background concurrency limit reached (4)".into()))?;
        let id = Uuid::new_v4().to_string();
        let cancellation = parent.child_token();
        let sequence = self.next_sequence.fetch_add(1, Ordering::Relaxed);
        let cwd = if request.cwd.as_os_str().is_empty() {
            workspace.root().to_path_buf()
        } else {
            workspace.resolve_existing(&request.cwd)?
        };
        let state = Arc::new(Mutex::new(BackgroundSnapshot {
            id: id.clone(),
            sequence,
            state: "running".into(),
            program: request.program.clone(),
            cwd,
            permission_profile,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            outcome: None,
        }));
        let (completion_tx, completion) = watch::channel("running".to_owned());
        self.tasks.lock().await.insert(
            id.clone(),
            BackgroundTask {
                session,
                retired: false,
                cancellation: cancellation.clone(),
                state: state.clone(),
                completion,
            },
        );
        // Do not capture a ProcessManager clone here. The last registry/tool
        // owner must be able to drop and synchronously terminate every group
        // even while detached background bookkeeping is still alive.
        let max_output_bytes = self.max_output_bytes;
        let process_groups = self.owner.process_groups.clone();
        let tasks = Arc::downgrade(&self.tasks);
        let completed_id = id.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let outcome = Self::run_inner(
                max_output_bytes,
                process_groups,
                &workspace,
                &request,
                cancellation,
                Some(state.clone()),
            )
            .await;
            let mut snapshot = state.lock().await;
            match outcome {
                Ok(outcome) => {
                    snapshot.state = match outcome.exit_code {
                        Some(0) => "completed".into(),
                        Some(code) => format!("failed: process exited with code {code}"),
                        None => "failed: process ended without an exit code".into(),
                    };
                    snapshot.stdout.clone_from(&outcome.stdout);
                    snapshot.stderr.clone_from(&outcome.stderr);
                    snapshot.truncated = outcome.truncated;
                    snapshot.outcome = Some(outcome);
                }
                Err(AxiomError::Cancelled) => snapshot.state = "cancelled".into(),
                Err(error) => {
                    snapshot.state = format!("failed: {error}");
                }
            }
            let _ = completion_tx.send(snapshot.state.clone());
            drop(snapshot);
            if let Some(tasks) = tasks.upgrade() {
                let mut tasks = tasks.lock().await;
                if tasks.get(&completed_id).is_some_and(|task| task.retired) {
                    tasks.remove(&completed_id);
                }
            }
        });
        Ok(id)
    }

    pub async fn snapshot(&self, id: &str) -> Result<BackgroundSnapshot> {
        let state = self
            .tasks
            .lock()
            .await
            .get(id)
            .map(|task| task.state.clone())
            .ok_or_else(|| AxiomError::Tool(format!("unknown background task `{id}`")))?;
        let snapshot = state.lock().await.clone();
        Ok(snapshot)
    }

    pub async fn stop(&self, id: &str) -> Result<()> {
        let task = self
            .tasks
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| AxiomError::Tool(format!("unknown background task `{id}`")))?;
        task.cancellation.cancel();
        drop(task);
        let _ = self.wait(id, 10).await?;
        Ok(())
    }

    pub async fn list(&self) -> Vec<BackgroundSnapshot> {
        let states = self
            .tasks
            .lock()
            .await
            .values()
            .map(|task| task.state.clone())
            .collect::<Vec<_>>();
        let mut snapshots = Vec::with_capacity(states.len());
        for state in states {
            snapshots.push(state.lock().await.clone());
        }
        snapshots.sort_by_key(|snapshot| snapshot.sequence);
        snapshots
    }

    pub async fn wait(&self, id: &str, timeout_secs: u64) -> Result<BackgroundSnapshot> {
        let mut completion = self
            .tasks
            .lock()
            .await
            .get(id)
            .map(|task| task.completion.clone())
            .ok_or_else(|| AxiomError::Tool(format!("unknown background task `{id}`")))?;
        if completion.borrow().as_str() == "running" {
            let timeout_secs = timeout_secs.clamp(1, 3600);
            tokio::time::timeout(Duration::from_secs(timeout_secs), completion.changed())
                .await
                .map_err(|_| {
                    AxiomError::Tool(format!(
                        "background wait timed out after {timeout_secs} seconds"
                    ))
                })?
                .map_err(|_| AxiomError::Tool("background task watcher closed".into()))?;
        }
        self.snapshot(id).await
    }

    /// Stop every managed background command and synchronously terminate all
    /// process groups before awaiting task bookkeeping. This is safe to call at
    /// ACP EOF while Tokio is still alive; guard Drop remains the fallback for
    /// abrupt runtime teardown.
    pub async fn shutdown(&self) {
        let mut completions = {
            let tasks = self.tasks.lock().await;
            tasks
                .values()
                .map(|task| {
                    task.cancellation.cancel();
                    task.completion.clone()
                })
                .collect::<Vec<_>>()
        };
        self.owner.process_groups.terminate_all();
        for completion in &mut completions {
            if completion.borrow().as_str() == "running" {
                let _ = tokio::time::timeout(Duration::from_secs(2), completion.changed()).await;
            }
        }
    }
}

#[derive(Clone, Copy)]
enum OutputStream {
    Stdout,
    Stderr,
}

async fn read_bounded(
    mut reader: impl AsyncRead + Unpin,
    max_bytes: usize,
    retained_bytes: Arc<AtomicUsize>,
    live: Option<Arc<Mutex<BackgroundSnapshot>>>,
    stream: OutputStream,
) -> Result<(String, bool)> {
    let mut text = String::new();
    let mut buffer = [0_u8; 8192];
    let mut pending = Vec::new();
    let mut parser = TerminalState::default();
    let mut truncated = false;
    loop {
        let read = reader.read(&mut buffer).await?;
        if truncated {
            if read == 0 {
                break;
            }
            continue;
        }
        let accepted = reserve_output(&retained_bytes, max_bytes, read);
        truncated = accepted < read;
        pending.extend_from_slice(&buffer[..accepted]);
        let mut used = 0;
        let start = text.len();
        while used < pending.len() {
            match std::str::from_utf8(&pending[used..]) {
                Ok(s) => {
                    parser.feed(s, &mut text);
                    used = pending.len();
                }
                Err(error) => {
                    let end = used + error.valid_up_to();
                    parser.feed(
                        std::str::from_utf8(&pending[used..end]).expect("valid prefix"),
                        &mut text,
                    );
                    used = end;
                    if let Some(len) = error.error_len() {
                        used += len;
                    } else if truncated || read == 0 {
                        used = pending.len();
                    } else {
                        break;
                    }
                    parser.feed("\u{fffd}", &mut text);
                }
            }
        }
        pending.drain(..used);
        if let Some(live) = &live
            && (text.len() > start || truncated)
        {
            let mut snapshot = live.lock().await;
            match stream {
                OutputStream::Stdout => snapshot.stdout.push_str(&text[start..]),
                OutputStream::Stderr => snapshot.stderr.push_str(&text[start..]),
            }
            snapshot.truncated |= truncated;
        }
        if read == 0 {
            break;
        }
    }
    Ok((text, truncated))
}

fn reserve_output(retained: &AtomicUsize, maximum: usize, requested: usize) -> usize {
    let mut current = retained.load(Ordering::Relaxed);
    loop {
        let accepted = requested.min(maximum.saturating_sub(current));
        match retained.compare_exchange_weak(
            current,
            current.saturating_add(accepted),
            Ordering::AcqRel,
            Ordering::Relaxed,
        ) {
            Ok(_) => return accepted,
            Err(actual) => current = actual,
        }
    }
}

#[derive(Default)]
enum TerminalState {
    #[default]
    Text,
    Escape,
    Csi,
    Osc,
    OscEscape,
}

impl TerminalState {
    fn feed(&mut self, input: &str, output: &mut String) {
        use TerminalState::{Csi, Escape, Osc, OscEscape, Text};
        for character in input.chars() {
            *self = match (&*self, character) {
                (Text, '\x1b') => Escape,
                (Text, c) => {
                    if c == '\n' || c == '\t' || !c.is_control() {
                        output.push(c);
                    }
                    Text
                }
                (Escape, '[') => Csi,
                (Escape, ']') => Osc,
                (Escape, _) | (Csi, '@'..='~') | (Osc | OscEscape, '\x07') | (OscEscape, '\\') => {
                    Text
                }
                (Csi, _) => Csi,
                (Osc | OscEscape, '\x1b') => OscEscape,
                (Osc | OscEscape, _) => Osc,
            };
        }
    }
}

#[tokio::test]
async fn split_output_preserves_unicode_and_terminal_state() {
    use tokio::io::AsyncWriteExt as _;
    let (mut writer, reader) = tokio::io::duplex(1);
    let bytes = "日\x1b[31m本\x1b]0;title\x1b\\語".as_bytes();
    let send = async {
        writer.write_all(bytes).await.unwrap();
        drop(writer);
    };
    let ((), result) = tokio::join!(
        send,
        read_bounded(reader, 128, Arc::default(), None, OutputStream::Stdout)
    );
    assert_eq!(result.unwrap(), ("日本語".into(), false));
}

#[cfg_attr(
    all(not(target_os = "linux"), not(windows)),
    allow(
        clippy::unnecessary_wraps,
        reason = "Linux and Windows launchers are fallible; retain their shared Result contract"
    )
)]
fn sandboxed_command(
    workspace: &Workspace,
    cwd: &Path,
    request: &ProcessRequest,
) -> Result<Command> {
    // Only the Linux launcher uses the workspace to construct its isolation
    // policy. Other platforms build their command from the cwd and request.
    #[cfg(not(target_os = "linux"))]
    let _ = workspace;

    #[cfg(target_os = "linux")]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let inherited_path = std::env::var_os("PATH");
        linux_sandboxed_command(
            workspace,
            cwd,
            request,
            home.as_deref(),
            inherited_path.as_deref(),
            &linuxbrew_prefixes(),
        )
    }

    #[cfg(windows)]
    {
        let program = crate::process_env::resolve_windows_program(&request.program, cwd)
            .ok_or_else(|| {
                AxiomError::Tool(
                    "program was not found in the sanitized Windows PATH or is not a file".into(),
                )
            })?;
        if crate::process_env::windows_program_requires_shell(&program) {
            return Err(AxiomError::Tool(
                "Windows .cmd, .bat, and .ps1 programs require run_shell so their shell semantics are explicit and approval-gated"
                    .into(),
            ));
        }
        let mut command = Command::new(program);
        crate::process_env::apply_sanitized_environment(&mut command);
        command.args(&request.args).current_dir(cwd);
        for (key, value) in &request.env {
            command.env(key, value);
        }
        Ok(command)
    }

    #[cfg(all(not(target_os = "linux"), not(windows)))]
    {
        let mut command = Command::new(&request.program);
        crate::process_env::apply_sanitized_environment(&mut command);
        command.args(&request.args).current_dir(cwd);
        for (key, value) in &request.env {
            command.env(key, value);
        }
        Ok(command)
    }
}

#[cfg(target_os = "linux")]
const MAX_LINUX_PATH_INPUTS: usize = 128;
#[cfg(target_os = "linux")]
const MAX_LINUX_TOOLCHAIN_PATHS: usize = 24;
#[cfg(target_os = "linux")]
const MAX_LINUX_TOOLCHAIN_MOUNTS: usize = 12;

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxToolchainKind {
    Nvm,
    Pyenv,
    Local,
    Volta,
    Bun,
    Deno,
    Pnpm,
    Linuxbrew,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
struct LinuxToolchainMatch {
    root: PathBuf,
    kind: LinuxToolchainKind,
    environment_root: Option<PathBuf>,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Default)]
struct LinuxToolchainPlan {
    path_entries: Vec<PathBuf>,
    mounts: Vec<PathBuf>,
    environment: BTreeMap<&'static str, PathBuf>,
}

#[cfg(target_os = "linux")]
fn linuxbrew_prefixes() -> Vec<PathBuf> {
    ["/home/linuxbrew/.linuxbrew", "/linuxbrew/.linuxbrew"]
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

#[cfg(target_os = "linux")]
fn linux_sandboxed_command(
    workspace: &Workspace,
    cwd: &Path,
    request: &ProcessRequest,
    home: Option<&Path>,
    inherited_path: Option<&std::ffi::OsStr>,
    brew_prefixes: &[PathBuf],
) -> Result<Command> {
    let bwrap = Path::new("/usr/bin/bwrap");
    if !bwrap.is_file() {
        return Err(AxiomError::Tool(
            "process isolation requires /usr/bin/bwrap on Linux".into(),
        ));
    }
    let toolchains = discover_linux_toolchains(home, inherited_path, brew_prefixes);
    let mut command = Command::new(bwrap);
    command.env_clear().args([
        "--die-with-parent",
        "--unshare-all",
        "--clearenv",
        "--ro-bind",
        "/usr",
        "/usr",
        "--ro-bind",
        "/etc",
        "/etc",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
        "--dir",
        "/tmp/axiom-home",
        "--dir",
        "/tmp/cargo-home",
        "--dir",
        "/opt",
        "--dir",
        "/opt/axiomcli",
    ]);
    for system_path in ["/bin", "/lib", "/lib64", "/sbin"] {
        if Path::new(system_path).exists() {
            command.args(["--ro-bind", system_path, system_path]);
        }
    }
    bind_linux_toolchains(&mut command, &toolchains.mounts);
    let cargo_bin_bound = bind_development_cache(&mut command, home);
    command
        .arg("--bind")
        .arg(workspace.root())
        .arg(workspace.root())
        .arg("--chdir")
        .arg(cwd)
        .args(["--setenv", "HOME", "/tmp/axiom-home"])
        .args(["--setenv", "CARGO_HOME", "/tmp/cargo-home"])
        .args(["--setenv", "LANG", "C.UTF-8"]);
    for (key, value) in &toolchains.environment {
        command.arg("--setenv").arg(key).arg(value);
    }
    let path = linux_sandbox_path(&toolchains.path_entries, cargo_bin_bound);
    command.arg("--setenv").arg("PATH").arg(path);
    for (key, value) in &request.env {
        command.args(["--setenv", key, value]);
    }
    command.arg("--").arg(&request.program).args(&request.args);
    Ok(command)
}

#[cfg(target_os = "linux")]
fn discover_linux_toolchains(
    home: Option<&Path>,
    inherited_path: Option<&std::ffi::OsStr>,
    brew_prefixes: &[PathBuf],
) -> LinuxToolchainPlan {
    let home = home
        .filter(|path| path.is_absolute())
        .and_then(|path| path.canonicalize().ok())
        .filter(|path| path.is_dir());
    let brew_prefixes = brew_prefixes
        .iter()
        .filter_map(|path| canonical_brew_prefix(path))
        .collect::<Vec<_>>();
    let mut plan = LinuxToolchainPlan::default();
    let Some(inherited_path) = inherited_path else {
        return plan;
    };
    let mut seen_paths = HashSet::new();
    for candidate in std::env::split_paths(inherited_path).take(MAX_LINUX_PATH_INPUTS) {
        if plan.path_entries.len() >= MAX_LINUX_TOOLCHAIN_PATHS
            || !candidate.is_absolute()
            || std::env::join_paths([candidate.as_path()]).is_err()
            || !is_executable_directory(&candidate)
        {
            continue;
        }
        let Ok(candidate) = candidate.canonicalize() else {
            continue;
        };
        if !seen_paths.insert(candidate.clone()) {
            continue;
        }
        let Some(toolchain) =
            classify_linux_toolchain(&candidate, home.as_deref(), brew_prefixes.as_slice())
        else {
            continue;
        };
        if !admit_linux_toolchain_mount(&mut plan.mounts, &toolchain.root) {
            continue;
        }
        if let Some((key, value)) = linux_toolchain_environment(&toolchain) {
            plan.environment.entry(key).or_insert(value);
        }
        plan.path_entries.push(candidate);
    }
    plan.mounts.sort();
    plan
}

#[cfg(target_os = "linux")]
fn canonical_brew_prefix(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    // A configured prefix must remain a specific installation tree. This
    // rejects a replaced prefix symlink that would otherwise expose `/`.
    (canonical.is_dir()
        && canonical.components().count() >= 3
        && canonical.starts_with(path)
        && canonical != Path::new("/usr")
        && canonical != Path::new("/etc"))
    .then_some(canonical)
}

#[cfg(target_os = "linux")]
fn classify_linux_toolchain(
    candidate: &Path,
    home: Option<&Path>,
    brew_prefixes: &[PathBuf],
) -> Option<LinuxToolchainMatch> {
    if let Some(home) = home {
        let roots = [
            (".nvm", LinuxToolchainKind::Nvm),
            (".pyenv", LinuxToolchainKind::Pyenv),
            (".local", LinuxToolchainKind::Local),
            (".volta", LinuxToolchainKind::Volta),
            (".bun", LinuxToolchainKind::Bun),
            (".deno", LinuxToolchainKind::Deno),
            (".pnpm", LinuxToolchainKind::Pnpm),
            (".pnpm-global", LinuxToolchainKind::Pnpm),
            (".linuxbrew", LinuxToolchainKind::Linuxbrew),
        ];
        for (name, kind) in roots {
            let declared = home.join(name);
            let Ok(root) = declared.canonicalize() else {
                continue;
            };
            if !root.is_dir() || root == home || !root.starts_with(home) {
                continue;
            }
            if let Some(toolchain) = match_home_toolchain(candidate, &root, kind) {
                return Some(toolchain);
            }
        }
    }
    for root in brew_prefixes {
        if candidate == root.join("bin") || candidate == root.join("sbin") {
            return Some(LinuxToolchainMatch {
                root: root.clone(),
                kind: LinuxToolchainKind::Linuxbrew,
                environment_root: Some(root.clone()),
            });
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn match_home_toolchain(
    candidate: &Path,
    root: &Path,
    kind: LinuxToolchainKind,
) -> Option<LinuxToolchainMatch> {
    let relative = candidate.strip_prefix(root).ok()?;
    let components = relative.components().collect::<Vec<_>>();
    let is_bin = relative.file_name().is_some_and(|name| name == "bin");
    let mut matched_kind = kind;
    let (coherent_root, environment_root) = match kind {
        LinuxToolchainKind::Nvm
            if is_bin
                && components.len() == 4
                && components[0].as_os_str() == "versions"
                && components[1].as_os_str() == "node" =>
        {
            (candidate.parent()?.to_path_buf(), None)
        }
        LinuxToolchainKind::Pyenv
            if relative == Path::new("bin") || relative == Path::new("shims") =>
        {
            (root.to_path_buf(), Some(root.to_path_buf()))
        }
        LinuxToolchainKind::Pyenv
            if is_bin && components.len() >= 3 && components[0].as_os_str() == "versions" =>
        {
            (candidate.parent()?.to_path_buf(), None)
        }
        // Keep generic user binaries narrow: `.local/share` can contain
        // credentials and unrelated application data. Explicit tool roots
        // such as pnpm are mounted independently below.
        LinuxToolchainKind::Local if relative == Path::new("bin") => {
            (candidate.to_path_buf(), None)
        }
        LinuxToolchainKind::Local if relative == Path::new("share/pnpm") => {
            matched_kind = LinuxToolchainKind::Pnpm;
            (candidate.to_path_buf(), Some(candidate.to_path_buf()))
        }
        LinuxToolchainKind::Volta | LinuxToolchainKind::Bun | LinuxToolchainKind::Deno
            if relative == Path::new("bin") =>
        {
            (root.to_path_buf(), Some(root.to_path_buf()))
        }
        LinuxToolchainKind::Pnpm
            if relative == Path::new("bin") || relative.as_os_str().is_empty() =>
        {
            (root.to_path_buf(), Some(candidate.to_path_buf()))
        }
        LinuxToolchainKind::Linuxbrew
            if relative == Path::new("bin") || relative == Path::new("sbin") =>
        {
            (root.to_path_buf(), Some(root.to_path_buf()))
        }
        _ => return None,
    };
    Some(LinuxToolchainMatch {
        root: coherent_root,
        kind: matched_kind,
        environment_root,
    })
}

#[cfg(target_os = "linux")]
fn linux_toolchain_environment(toolchain: &LinuxToolchainMatch) -> Option<(&'static str, PathBuf)> {
    let root = toolchain.environment_root.clone()?;
    let key = match toolchain.kind {
        LinuxToolchainKind::Pyenv => "PYENV_ROOT",
        LinuxToolchainKind::Volta => "VOLTA_HOME",
        LinuxToolchainKind::Bun => "BUN_INSTALL",
        LinuxToolchainKind::Deno => "DENO_INSTALL",
        LinuxToolchainKind::Pnpm => "PNPM_HOME",
        LinuxToolchainKind::Linuxbrew => "HOMEBREW_PREFIX",
        LinuxToolchainKind::Nvm | LinuxToolchainKind::Local => return None,
    };
    Some((key, root))
}

#[cfg(target_os = "linux")]
fn admit_linux_toolchain_mount(mounts: &mut Vec<PathBuf>, root: &Path) -> bool {
    if !root.is_absolute() || !is_executable_directory(root) {
        return false;
    }
    if mounts.iter().any(|mount| root.starts_with(mount)) {
        return true;
    }
    let replaces_descendant = mounts.iter().any(|mount| mount.starts_with(root));
    if mounts.len() >= MAX_LINUX_TOOLCHAIN_MOUNTS && !replaces_descendant {
        return false;
    }
    mounts.retain(|mount| !mount.starts_with(root));
    mounts.push(root.to_path_buf());
    true
}

#[cfg(target_os = "linux")]
fn is_executable_directory(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(target_os = "linux")]
fn bind_linux_toolchains(command: &mut Command, mounts: &[PathBuf]) {
    let mut created = HashSet::from([
        PathBuf::from("/tmp"),
        PathBuf::from("/opt"),
        PathBuf::from("/opt/axiomcli"),
    ]);
    for source in mounts {
        let mut parents = source
            .ancestors()
            .skip(1)
            .filter(|path| *path != Path::new("/"))
            .map(Path::to_path_buf)
            .collect::<Vec<_>>();
        parents.reverse();
        for parent in parents {
            if created.insert(parent.clone()) {
                command.arg("--dir").arg(parent);
            }
        }
        command.arg("--ro-bind").arg(source).arg(source);
    }
}

#[cfg(target_os = "linux")]
fn linux_sandbox_path(toolchain_paths: &[PathBuf], cargo_bin_bound: bool) -> std::ffi::OsString {
    let mut paths = toolchain_paths.to_vec();
    if cargo_bin_bound {
        push_unique_linux_path(&mut paths, PathBuf::from("/opt/axiomcli/cargo-bin"));
    }
    for system in ["/usr/local/bin", "/usr/bin", "/bin"] {
        if Path::new(system).is_dir() {
            push_unique_linux_path(&mut paths, PathBuf::from(system));
        }
    }
    std::env::join_paths(paths).unwrap_or_else(|_| std::ffi::OsString::from("/usr/bin:/bin"))
}

#[cfg(target_os = "linux")]
fn push_unique_linux_path(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.contains(&path) {
        paths.push(path);
    }
}

#[cfg(target_os = "linux")]
fn bind_development_cache(command: &mut Command, home: Option<&Path>) -> bool {
    let Some(home) = home.filter(|path| path.is_absolute()) else {
        return false;
    };
    let cargo = home.join(".cargo");
    let mounts = [
        (cargo.join("bin"), PathBuf::from("/opt/axiomcli/cargo-bin")),
        (home.join(".rustup"), PathBuf::from("/opt/axiomcli/rustup")),
        (
            cargo.join("registry"),
            PathBuf::from("/tmp/cargo-home/registry"),
        ),
        (cargo.join("git"), PathBuf::from("/tmp/cargo-home/git")),
    ];
    let mut cargo_bin_bound = false;
    for (source, target) in mounts {
        if source.exists() {
            command.arg("--ro-bind").arg(source).arg(&target);
            cargo_bin_bound |= target == Path::new("/opt/axiomcli/cargo-bin");
        }
    }
    if home.join(".rustup").exists() {
        command.args(["--setenv", "RUSTUP_HOME", "/opt/axiomcli/rustup"]);
    }
    cargo_bin_bound
}

#[cfg(windows)]
type CommandChild = Box<dyn process_wrap::tokio::ChildWrapper>;
#[cfg(not(windows))]
type CommandChild = tokio::process::Child;

fn spawn_command(command: Command) -> std::io::Result<CommandChild> {
    #[cfg(windows)]
    {
        use process_wrap::tokio::{CommandWrap, JobObject, KillOnDrop};
        // JobObject spawns suspended, assigns the child before any user code
        // can spawn descendants, then resumes it. Keep the CLI-wide exit job
        // intact: this is a nested job owned only by this command.
        CommandWrap::from(command)
            .wrap(KillOnDrop)
            .wrap(JobObject)
            .spawn()
    }
    #[cfg(not(windows))]
    {
        let mut command = command;
        command.spawn()
    }
}

async fn wait_command_leader(
    child: &mut CommandChild,
) -> std::io::Result<std::process::ExitStatus> {
    // The JobObject wrapper's wait waits for the whole job. Observe the leader
    // instead, then terminate any descendants before joining inherited pipes.
    #[cfg(windows)]
    {
        child.inner_mut().wait().await
    }
    #[cfg(not(windows))]
    child.wait().await
}

async fn terminate_process_group(
    _pid: Option<u32>,
    child: &mut CommandChild,
    process_group: &mut crate::process_env::ProcessGroupGuard,
) {
    process_group.terminate().await;
    // On Windows this targets the Job Object, even after leader exit. On Unix
    // the group guard already killed descendants and this reaps the leader.
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), wait_command_leader(child)).await;
}

type CapturedOutput = (String, bool);

struct OutputReaders {
    stdout: tokio::task::JoinHandle<Result<CapturedOutput>>,
    stderr: tokio::task::JoinHandle<Result<CapturedOutput>>,
}

impl OutputReaders {
    async fn finish(
        &mut self,
        cancellation: CancellationToken,
    ) -> Result<(CapturedOutput, CapturedOutput)> {
        let readers = async {
            let stdout = (&mut self.stdout)
                .await
                .map_err(|error| AxiomError::Tool(error.to_string()))??;
            let stderr = (&mut self.stderr)
                .await
                .map_err(|error| AxiomError::Tool(error.to_string()))??;
            Ok((stdout, stderr))
        };
        tokio::select! {
            () = cancellation.cancelled() => Err(AxiomError::Cancelled),
            output = tokio::time::timeout(Duration::from_secs(2), readers) => output.map_err(|_| AxiomError::Tool("process output pipes did not close after termination".into()))?,
        }
    }
}

impl Drop for OutputReaders {
    fn drop(&mut self) {
        // Dropping a JoinHandle alone detaches it. Always stop readers when a
        // timeout, cancellation, error or dropped run future ends the command.
        self.stdout.abort();
        self.stderr.abort();
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn truncate_utf8(input: &str, max_bytes: usize, truncated: &mut bool) -> String {
    if input.len() <= max_bytes {
        return input.into();
    }
    let mut end = max_bytes;
    while !input.is_char_boundary(end) {
        end -= 1;
    }
    *truncated = true;
    input[..end].into()
}

fn unified_diff(old: &str, new: &str) -> String {
    let mut output = String::new();
    for change in TextDiff::from_lines(old, new).iter_all_changes() {
        let marker = match change.tag() {
            ChangeTag::Delete => '-',
            ChangeTag::Insert => '+',
            ChangeTag::Equal => ' ',
        };
        output.push(marker);
        output.push_str(change.value());
    }
    output
}

#[cfg(test)]
mod tests {
    use git2::{IndexAddOption, Signature};
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn traversal_and_symlink_escape_are_rejected() {
        let root = tempdir().expect("root");
        let outside = tempdir().expect("outside");
        let workspace = Workspace::new(root.path()).expect("workspace");
        assert!(workspace.resolve_for_write("../escape").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), root.path().join("link")).expect("symlink");
            assert!(workspace.resolve_existing("link").is_err());
        }
    }

    #[test]
    fn replacement_is_atomic_and_hash_checked() {
        let root = tempdir().expect("root");
        std::fs::write(root.path().join("file.txt"), "old\n").expect("fixture");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let read = workspace.read("file.txt", 1, 100, 1000).expect("read");
        let outcome = workspace
            .apply_replacement("file.txt", "old", "new", Some(&read.sha256))
            .expect("patch");
        assert!(outcome.diff.contains("-old"));
        assert_eq!(
            std::fs::read_to_string(root.path().join("file.txt")).expect("result"),
            "new\n"
        );
        assert!(
            workspace
                .apply_replacement("file.txt", "new", "again", Some(&read.sha256))
                .is_err()
        );
    }

    #[tokio::test]
    async fn discovery_glob_metadata_and_context_are_bounded_and_stable() {
        let root = tempdir().expect("root");
        Repository::init(root.path()).expect("repository");
        std::fs::create_dir_all(root.path().join("src/nested")).expect("src");
        std::fs::write(root.path().join(".gitignore"), "ignored.txt\n").expect("ignore");
        std::fs::write(
            root.path().join("src/lib.rs"),
            "pub fn cherry_router() {\n    // cherry context\n}\n",
        )
        .expect("rust");
        std::fs::write(
            root.path().join("src/nested/app.py"),
            "def cherry_worker():\n    return 'context'\n",
        )
        .expect("python");
        std::fs::write(root.path().join("ignored.txt"), "cherry secret\n").expect("ignored");
        std::fs::write(
            root.path().join("generated.rs"),
            "// Code generated; DO NOT EDIT.\npub const VALUE: u8 = 1;\n",
        )
        .expect("generated");
        let discovered = Workspace::discover(root.path().join("src/nested")).expect("discover");
        assert_eq!(discovered.root(), root.path().canonicalize().expect("root"));
        assert_eq!(
            discovered.glob("**/*.rs", 10, false).expect("glob"),
            vec![PathBuf::from("generated.rs"), PathBuf::from("src/lib.rs")]
        );
        assert!(
            !discovered
                .glob("**/*.txt", 10, false)
                .expect("ignored glob")
                .contains(&PathBuf::from("ignored.txt"))
        );
        assert!(
            discovered
                .glob("**/*.txt", 10, true)
                .expect("override glob")
                .contains(&PathBuf::from("ignored.txt"))
        );
        let metadata = discovered.metadata("generated.rs").expect("metadata");
        assert_eq!(metadata.provenance, SourceClassification::LikelyGenerated);
        assert_eq!(metadata.content, ContentClassification::Text);

        let authorization = crate::policy::ExecutionAuthorizer {
            policy: crate::policy::PolicyEngine::for_workspace(root.path()).unwrap(),
            profile: crate::app::PermissionProfile::FullAccess,
            approval: None,
            events: None,
        };
        let first = discovered
            .select_context("cherry", 8, 120, &authorization, CancellationToken::new())
            .await
            .expect("context");
        let second = discovered
            .select_context("cherry", 8, 120, &authorization, CancellationToken::new())
            .await
            .expect("stable context");
        assert_eq!(
            serde_json::to_string(&first).expect("first"),
            serde_json::to_string(&second).expect("second")
        );
        assert!(first.iter().all(|range| !range.path.is_absolute()));
        assert!(first.iter().map(|range| range.content.len()).sum::<usize>() <= 120);
        assert!(
            first
                .iter()
                .any(|range| range.path == Path::new("src/lib.rs"))
        );
    }

    #[test]
    fn binary_large_invalid_encoding_special_and_symlink_swap_fail_safely() {
        let root = tempdir().expect("root");
        let outside = tempdir().expect("outside");
        std::fs::write(root.path().join("binary.bin"), b"abc\0def").expect("binary");
        std::fs::write(root.path().join("invalid.txt"), [0xff, 0xfe, 0x41]).expect("encoding");
        let large = File::create(root.path().join("large.txt")).expect("large");
        large.set_len(9 * 1024 * 1024).expect("sparse length");
        std::fs::write(root.path().join("victim.txt"), "inside").expect("victim");
        std::fs::write(outside.path().join("secret.txt"), "outside").expect("outside");
        let workspace = Workspace::new(root.path()).expect("workspace");
        assert!(workspace.read("binary.bin", 1, 10, 100).is_err());
        assert!(workspace.read("invalid.txt", 1, 10, 100).is_err());
        let large_error = workspace
            .read("large.txt", 1, 10, 100)
            .expect_err("large file");
        assert!(large_error.to_string().contains("large file omitted"));

        #[cfg(unix)]
        {
            use std::os::unix::{fs::symlink, net::UnixListener};
            let socket_path = root.path().join("special.sock");
            let _socket = UnixListener::bind(&socket_path).expect("socket");
            assert!(workspace.read("special.sock", 1, 10, 100).is_err());

            let _checked = workspace
                .resolve_existing("victim.txt")
                .expect("policy check");
            std::fs::remove_file(root.path().join("victim.txt")).expect("remove victim");
            symlink(
                outside.path().join("secret.txt"),
                root.path().join("victim.txt"),
            )
            .expect("swap");
            assert!(workspace.read("victim.txt", 1, 10, 100).is_err());
        }
    }

    #[tokio::test]
    async fn git_inspection_uses_library_and_returns_bounded_status_diff_and_log() {
        let root = tempdir().expect("root");
        let repository = Repository::init(root.path()).expect("repository");
        std::fs::write(root.path().join("tracked.txt"), "old\n").expect("tracked");
        let mut index = repository.index().expect("index");
        index
            .add_all(["tracked.txt"], IndexAddOption::DEFAULT, None)
            .expect("add");
        let tree_id = index.write_tree().expect("tree id");
        let tree = repository.find_tree(tree_id).expect("tree");
        let signature = Signature::now("AxiomCLI test", "test@example.invalid").expect("signature");
        repository
            .commit(
                Some("HEAD"),
                &signature,
                &signature,
                "initial fixture",
                &tree,
                &[],
            )
            .expect("commit");
        drop(tree);
        std::fs::write(root.path().join("tracked.txt"), "new\n").expect("modify");
        std::fs::write(root.path().join("untracked.txt"), "new\n").expect("untracked");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let authorization = crate::policy::ExecutionAuthorizer {
            policy: crate::policy::PolicyEngine::for_workspace(root.path()).unwrap(),
            profile: crate::app::PermissionProfile::FullAccess,
            approval: None,
            events: None,
        };
        let inspection = workspace
            .inspect_git(10, 5, 32, &authorization, CancellationToken::new())
            .await
            .expect("inspect");
        assert!(inspection.head.is_some());
        assert_eq!(inspection.recent_commits[0].summary, "initial fixture");
        assert!(
            inspection
                .status
                .iter()
                .any(|entry| entry.path == Path::new("tracked.txt"))
        );
        assert!(inspection.diff.len() <= 32);
    }

    #[test]
    fn structured_patch_creates_updates_deletes_and_preserves_newlines_and_mode() {
        let root = tempdir().expect("root");
        std::fs::write(root.path().join("update.txt"), "old\r\nline\r\n").expect("update");
        std::fs::write(root.path().join("delete.txt"), "remove me\n").expect("delete");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(
                root.path().join("update.txt"),
                std::fs::Permissions::from_mode(0o744),
            )
            .expect("mode");
        }
        let workspace = Workspace::new(root.path()).expect("workspace");
        let update_hash = workspace
            .read("update.txt", 1, 20, 1024)
            .expect("read update")
            .sha256;
        let delete_hash = workspace
            .read("delete.txt", 1, 20, 1024)
            .expect("read delete")
            .sha256;
        let patch = StructuredPatch {
            edits: vec![
                EditIntent::Update {
                    path: PathBuf::from("update.txt"),
                    expected_sha256: update_hash,
                    content: "new\n🌸\n".into(),
                    preserve_line_endings: true,
                },
                EditIntent::Create {
                    path: PathBuf::from("created.txt"),
                    content: "created λ\n".into(),
                    mode: Some(0o640),
                },
                EditIntent::Delete {
                    path: PathBuf::from("delete.txt"),
                    expected_sha256: delete_hash,
                },
            ],
        };
        let outcome = workspace
            .apply_structured_patch(&patch, 16 * 1024)
            .expect("transaction");
        assert_eq!(outcome.edits.len(), 3);
        assert_eq!(
            std::fs::read(root.path().join("update.txt")).expect("updated"),
            "new\r\n🌸\r\n".as_bytes()
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("created.txt")).expect("created"),
            "created λ\n"
        );
        assert!(!root.path().join("delete.txt").exists());
        assert!(outcome.diff.contains("--- a/update.txt"));
        assert!(outcome.diff.contains("+++ /dev/null"));
        assert!(outcome.diff.contains("+++ b/created.txt"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(root.path().join("update.txt"))
                    .expect("updated metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o744
            );
            assert_eq!(
                std::fs::metadata(root.path().join("created.txt"))
                    .expect("created metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o640
            );
        }
        let created_hash = workspace
            .read("created.txt", 1, 20, 1024)
            .expect("created hash")
            .sha256;
        let truncated = workspace
            .apply_structured_patch(
                &StructuredPatch {
                    edits: vec![EditIntent::Update {
                        path: PathBuf::from("created.txt"),
                        expected_sha256: created_hash,
                        content: "a substantially longer replacement\n".into(),
                        preserve_line_endings: true,
                    }],
                },
                8,
            )
            .expect("truncated preview");
        assert!(truncated.diff_truncated);
        assert!(truncated.diff.len() <= 8);
    }

    #[test]
    fn structured_patch_prevalidation_conflict_and_partial_commit_roll_back() {
        let root = tempdir().expect("root");
        std::fs::write(root.path().join("first.txt"), "first old\n").expect("first");
        std::fs::write(root.path().join("second.txt"), "second old\n").expect("second");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let first_hash = workspace
            .read("first.txt", 1, 20, 1024)
            .expect("first read")
            .sha256;
        let conflict = StructuredPatch {
            edits: vec![
                EditIntent::Update {
                    path: PathBuf::from("first.txt"),
                    expected_sha256: first_hash.clone(),
                    content: "first new\n".into(),
                    preserve_line_endings: true,
                },
                EditIntent::Update {
                    path: PathBuf::from("second.txt"),
                    expected_sha256: "0".repeat(64),
                    content: "second new\n".into(),
                    preserve_line_endings: true,
                },
            ],
        };
        assert!(workspace.apply_structured_patch(&conflict, 4096).is_err());
        assert_eq!(
            std::fs::read_to_string(root.path().join("first.txt")).expect("unchanged"),
            "first old\n"
        );

        let rollback = StructuredPatch {
            edits: vec![
                EditIntent::Update {
                    path: PathBuf::from("first.txt"),
                    expected_sha256: first_hash,
                    content: "first new\n".into(),
                    preserve_line_endings: true,
                },
                EditIntent::Create {
                    path: PathBuf::from("created.txt"),
                    content: "created\n".into(),
                    mode: None,
                },
            ],
        };
        let error = workspace
            .apply_structured_patch_inner(&rollback, 4096, Some(1))
            .expect_err("injected failure");
        assert!(error.to_string().contains("injected commit failure"));
        assert_eq!(
            std::fs::read_to_string(root.path().join("first.txt")).expect("rolled back"),
            "first old\n"
        );
        assert!(!root.path().join("created.txt").exists());
        assert!(
            std::fs::read_dir(root.path())
                .expect("entries")
                .all(|entry| !entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .contains(".axiomcli-"))
        );
    }

    #[test]
    fn structured_patch_rejects_escape_duplicate_unknown_and_symlink_targets() {
        let root = tempdir().expect("root");
        let outside = tempdir().expect("outside");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let escape = StructuredPatch {
            edits: vec![EditIntent::Create {
                path: PathBuf::from("../escape.txt"),
                content: "no".into(),
                mode: None,
            }],
        };
        assert!(workspace.apply_structured_patch(&escape, 4096).is_err());
        assert!(!outside.path().join("escape.txt").exists());
        let duplicate = StructuredPatch {
            edits: vec![
                EditIntent::Create {
                    path: PathBuf::from("same.txt"),
                    content: "one".into(),
                    mode: None,
                },
                EditIntent::Create {
                    path: PathBuf::from("same.txt"),
                    content: "two".into(),
                    mode: None,
                },
            ],
        };
        assert!(workspace.apply_structured_patch(&duplicate, 4096).is_err());
        assert!(!root.path().join("same.txt").exists());
        assert!(
            serde_json::from_value::<StructuredPatch>(serde_json::json!({
                "edits": [{"operation":"create", "path":"x", "content":"x", "surprise":true}]
            }))
            .is_err()
        );

        #[cfg(unix)]
        {
            std::fs::write(outside.path().join("secret"), "outside").expect("outside file");
            std::os::unix::fs::symlink(outside.path().join("secret"), root.path().join("link"))
                .expect("symlink");
            let patch = StructuredPatch {
                edits: vec![EditIntent::Delete {
                    path: PathBuf::from("link"),
                    expected_sha256: digest(b"outside"),
                }],
            };
            assert!(workspace.apply_structured_patch(&patch, 4096).is_err());
            assert_eq!(
                std::fs::read_to_string(outside.path().join("secret")).expect("outside intact"),
                "outside"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn structured_patch_never_deletes_through_a_link_but_updates_through_it() {
        use std::os::unix::fs::symlink;

        let root = tempdir().expect("root");
        let workspace = Workspace::new(root.path()).expect("workspace");
        std::fs::create_dir(root.path().join("real")).expect("folder");
        std::fs::write(root.path().join("real/file.txt"), "kept\n").expect("target");
        symlink("real/file.txt", root.path().join("link.txt")).expect("file link");
        symlink("real", root.path().join("folder")).expect("folder link");
        symlink("missing", root.path().join("dangling")).expect("dangling link");
        let delete = |path: &str, content: &[u8]| StructuredPatch {
            edits: vec![EditIntent::Delete {
                path: PathBuf::from(path),
                expected_sha256: digest(content),
            }],
        };

        for link in ["link.txt", "dangling"] {
            let error = workspace
                .apply_structured_patch(&delete(link, b"kept\n"), 4096)
                .expect_err("a link is not deleted through its target");
            assert!(error.to_string().contains("symbolic link"), "{error}");
            assert!(std::fs::symlink_metadata(root.path().join(link)).is_ok());
        }
        assert_eq!(
            std::fs::read_to_string(root.path().join("real/file.txt")).expect("target"),
            "kept\n"
        );

        let update = StructuredPatch {
            edits: vec![EditIntent::Update {
                path: PathBuf::from("link.txt"),
                expected_sha256: digest(b"kept\n"),
                content: "updated\n".into(),
                preserve_line_endings: true,
            }],
        };
        workspace
            .apply_structured_patch(&update, 4096)
            .expect("an update follows the link");
        assert_eq!(
            std::fs::read_to_string(root.path().join("real/file.txt")).expect("target"),
            "updated\n"
        );
        assert!(root.path().join("link.txt").is_symlink());

        workspace
            .apply_structured_patch(&delete("folder/file.txt", b"updated\n"), 4096)
            .expect("a real file below a linked folder is deleted");
        assert!(!root.path().join("real/file.txt").exists());
        assert!(root.path().join("folder").is_symlink());
    }

    #[tokio::test]
    async fn structured_diff_and_git_diff_agree_on_changed_lines() {
        let root = tempdir().expect("root");
        let repository = Repository::init(root.path()).expect("repository");
        std::fs::write(root.path().join("file.txt"), "old\n").expect("file");
        let mut index = repository.index().expect("index");
        index.add_path(Path::new("file.txt")).expect("add");
        let tree_id = index.write_tree().expect("tree");
        let tree = repository.find_tree(tree_id).expect("tree");
        let signature = Signature::now("AxiomCLI", "test@example.invalid").expect("signature");
        repository
            .commit(Some("HEAD"), &signature, &signature, "base", &tree, &[])
            .expect("commit");
        drop(tree);
        let workspace = Workspace::new(root.path()).expect("workspace");
        let hash = workspace.read("file.txt", 1, 10, 100).expect("read").sha256;
        let outcome = workspace
            .apply_structured_patch(
                &StructuredPatch {
                    edits: vec![EditIntent::Update {
                        path: PathBuf::from("file.txt"),
                        expected_sha256: hash,
                        content: "new content\n".into(),
                        preserve_line_endings: true,
                    }],
                },
                4096,
            )
            .expect("patch");
        let authorization = crate::policy::ExecutionAuthorizer {
            policy: crate::policy::PolicyEngine::for_workspace(root.path()).unwrap(),
            profile: crate::app::PermissionProfile::FullAccess,
            approval: None,
            events: None,
        };
        let git = workspace
            .inspect_git(10, 1, 4096, &authorization, CancellationToken::new())
            .await
            .expect("git diff");
        for line in ["-old", "+new content"] {
            assert!(outcome.diff.contains(line), "structured {line}");
            assert!(git.diff.contains(line), "git {line}: {:?}", git.diff);
        }
    }

    #[cfg(target_os = "linux")]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;

        let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).expect("executable mode");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_toolchain_discovery_maps_only_allowlisted_roots_and_deduplicates() {
        let fixture = tempdir().expect("fixture");
        let home = fixture.path().join("home");
        let brew = fixture.path().join("linuxbrew");
        let nvm_bin = home.join(".nvm/versions/node/v22.1.0/bin");
        let pyenv_shims = home.join(".pyenv/shims");
        let local_bin = home.join(".local/bin");
        let pnpm = home.join(".local/share/pnpm");
        let volta_bin = home.join(".volta/bin");
        let bun_bin = home.join(".bun/bin");
        let deno_bin = home.join(".deno/bin");
        let brew_bin = brew.join("bin");
        let arbitrary = home.join("custom/bin");
        for directory in [
            &nvm_bin,
            &pyenv_shims,
            &local_bin,
            &pnpm,
            &volta_bin,
            &bun_bin,
            &deno_bin,
            &brew_bin,
            &arbitrary,
        ] {
            std::fs::create_dir_all(directory).expect("toolchain directory");
        }
        let inherited = std::env::join_paths([
            arbitrary.as_path(),
            nvm_bin.as_path(),
            nvm_bin.as_path(),
            pyenv_shims.as_path(),
            pnpm.as_path(),
            local_bin.as_path(),
            volta_bin.as_path(),
            bun_bin.as_path(),
            deno_bin.as_path(),
            brew_bin.as_path(),
            Path::new("relative/bin"),
        ])
        .expect("PATH fixture");

        let plan =
            discover_linux_toolchains(Some(&home), Some(&inherited), std::slice::from_ref(&brew));
        let canonical = |path: &Path| path.canonicalize().expect("canonical fixture");
        assert_eq!(
            plan.path_entries,
            [
                &nvm_bin,
                &pyenv_shims,
                &pnpm,
                &local_bin,
                &volta_bin,
                &bun_bin,
                &deno_bin,
                &brew_bin,
            ]
            .into_iter()
            .map(|path| canonical(path))
            .collect::<Vec<_>>()
        );
        assert!(!plan.path_entries.contains(&canonical(&arbitrary)));
        assert!(plan.mounts.contains(&canonical(&local_bin)));
        assert!(plan.mounts.contains(&canonical(&pnpm)));
        assert!(!plan.mounts.contains(&canonical(&home.join(".local"))));
        assert!(
            plan.mounts
                .contains(&canonical(&home.join(".nvm/versions/node/v22.1.0")))
        );
        assert_eq!(
            plan.environment.get("VOLTA_HOME"),
            Some(&canonical(&home.join(".volta")))
        );
        assert_eq!(plan.environment.get("PNPM_HOME"), Some(&canonical(&pnpm)));
        assert!(plan.path_entries.len() <= MAX_LINUX_TOOLCHAIN_PATHS);
        assert!(plan.mounts.len() <= MAX_LINUX_TOOLCHAIN_MOUNTS);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_toolchain_discovery_rejects_symlink_escape_and_non_executable_path() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let fixture = tempdir().expect("fixture");
        let home = fixture.path().join("home");
        let outside = fixture.path().join("outside");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(outside.join("bin")).expect("outside");
        symlink(&outside, home.join(".volta")).expect("escaping toolchain symlink");
        let locked = home.join(".bun/bin");
        std::fs::create_dir_all(&locked).expect("locked directory");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600))
            .expect("locked mode");
        let inherited =
            std::env::join_paths([outside.join("bin"), locked]).expect("synthetic inherited PATH");

        let plan = discover_linux_toolchains(Some(&home), Some(&inherited), &[]);
        assert!(plan.path_entries.is_empty());
        assert!(plan.mounts.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_sandbox_resolves_relative_symlink_from_discovered_toolchain() {
        use std::os::unix::fs::symlink;

        if !Path::new("/usr/bin/bwrap").is_file() {
            return;
        }
        let fixture = tempdir().expect("fixture");
        let home = fixture.path().join("home");
        let version = home.join(".nvm/versions/node/v-test");
        let bin = version.join("bin");
        let libexec = version.join("libexec");
        std::fs::create_dir_all(&bin).expect("bin");
        std::fs::create_dir_all(&libexec).expect("libexec");
        let executable = libexec.join("axiom-relative-tool");
        std::fs::write(
            &executable,
            "#!/bin/sh\nprintf '%s|relative-tool-ok' \"$HOME\"\n",
        )
        .expect("tool");
        make_executable(&executable);
        symlink(
            "../libexec/axiom-relative-tool",
            bin.join("axiom-relative-tool"),
        )
        .expect("relative symlink");
        let inherited = std::env::join_paths([bin.as_path()]).expect("PATH");
        let root = tempdir().expect("workspace");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let request = process_request("axiom-relative-tool", &[]);
        let mut command = linux_sandboxed_command(
            &workspace,
            workspace.root(),
            &request,
            Some(&home),
            Some(&inherited),
            &[],
        )
        .expect("sandbox command");
        let output = command.output().await.expect("sandbox process");
        assert!(
            output.status.success(),
            "bwrap stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "/tmp/axiom-home|relative-tool-ok"
        );
    }

    #[tokio::test]
    async fn process_output_is_bounded() {
        let root = tempdir().expect("root");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let manager = ProcessManager::new(1024);
        let outcome = manager
            .run(
                &workspace,
                &ProcessRequest {
                    program: "sh".into(),
                    args: vec!["-c".into(), "yes x | head -c 4096".into()],
                    cwd: PathBuf::new(),
                    env: BTreeMap::new(),
                    timeout_secs: 5,
                },
                CancellationToken::new(),
            )
            .await
            .expect("process");
        assert!(outcome.truncated);
        assert_eq!(outcome.stdout.len(), 1024);

        let escaped = manager
            .run(
                &workspace,
                &ProcessRequest {
                    program: "printf".into(),
                    args: vec!["\u{1b}[31mred\n".into()],
                    cwd: PathBuf::new(),
                    env: BTreeMap::new(),
                    timeout_secs: 5,
                },
                CancellationToken::new(),
            )
            .await
            .expect("escaped process");
        assert!(!escaped.stdout.contains('\u{1b}'));
        assert!(!escaped.stdout.contains("[31m"));
    }

    fn process_request(program: &str, args: &[&str]) -> ProcessRequest {
        ProcessRequest {
            program: program.into(),
            args: args.iter().map(|argument| (*argument).into()).collect(),
            cwd: PathBuf::new(),
            env: BTreeMap::new(),
            timeout_secs: 5,
        }
    }

    #[tokio::test]
    async fn background_nonzero_exit_preserves_the_failure_and_output() {
        let root = tempdir().unwrap();
        let workspace = Workspace::new(root.path()).unwrap();
        let manager = ProcessManager::new(4096);
        let script = if cfg!(windows) {
            "Write-Output 'found'; [Console]::Error.WriteLine('missing'); exit 7"
        } else {
            "echo found; echo missing >&2; exit 7"
        };
        let (program, args) = crate::process_env::native_shell(script.into());
        let mut request = process_request(&program, &[]);
        request.args = args;
        let id = manager
            .start(
                workspace,
                request,
                CancellationToken::new(),
                "full_access".into(),
            )
            .await
            .unwrap();
        let snapshot = manager.wait(&id, 10).await.unwrap();
        assert_eq!(snapshot.state, "failed: process exited with code 7");
        assert_eq!(snapshot.outcome.unwrap().exit_code, Some(7));
        assert_eq!(snapshot.stdout.trim(), "found");
        assert_eq!(snapshot.stderr.trim(), "missing");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn process_isolated_from_network_host_files_and_credentials() {
        let root = tempdir().expect("root");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let manager = ProcessManager::new(4096);

        let host_read = manager
            .run(
                &workspace,
                &process_request(
                    "sh",
                    &[
                        "-c",
                        "test ! -e /home/*/.ssh && test ! -e /home/*/.config && test ! -e /root/.ssh && test ! -e /root/.config",
                    ],
                ),
                CancellationToken::new(),
            )
            .await
            .expect("host boundary");
        assert_eq!(host_read.exit_code, Some(0));

        // Credential-shaped variables are absent from the deliberately tiny
        // child environment, even when callers have them in their environment.
        let environment = manager
            .run(
                &workspace,
                &process_request("sh", &["-c", "printf '%s' \"${AXIOM_API_KEY-unset}\""]),
                CancellationToken::new(),
            )
            .await
            .expect("environment");
        assert_eq!(environment.stdout, "unset");

        let network = manager
            .run(
                &workspace,
                &process_request(
                    "python3",
                    &[
                        "-c",
                        "import socket; socket.socket().connect(('1.1.1.1', 53))",
                    ],
                ),
                CancellationToken::new(),
            )
            .await
            .expect("network attempt returns an outcome");
        assert_ne!(network.exit_code, Some(0));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn process_cwd_and_environment_are_explicit_and_allowlisted() {
        let root = tempdir().expect("root");
        std::fs::create_dir(root.path().join("nested")).expect("nested");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let manager = ProcessManager::new(4096);
        let mut request = process_request("sh", &["-c", "printf '%s:%s' \"$PWD\" \"$CI\""]);
        request.cwd = PathBuf::from("nested");
        request.env.insert("CI".into(), "true".into());
        let outcome = manager
            .run(&workspace, &request, CancellationToken::new())
            .await
            .expect("process");
        assert_eq!(outcome.exit_code, Some(0));
        assert_eq!(
            outcome.stdout,
            format!("{}:true", root.path().join("nested").display())
        );

        request.env.insert("AXIOM_API_KEY".into(), "blocked".into());
        assert!(
            manager
                .run(&workspace, &request, CancellationToken::new())
                .await
                .is_err()
        );
        request.env.clear();
        request.cwd = PathBuf::from("..");
        assert!(
            manager
                .run(&workspace, &request, CancellationToken::new())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn output_reader_joins_are_bounded_and_cancellable() {
        struct Finished(Arc<AtomicUsize>);
        impl Drop for Finished {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        for cancel in [false, true] {
            let finished = Arc::new(AtomicUsize::new(0));
            let reader = |finished: Arc<AtomicUsize>| {
                tokio::spawn(async move {
                    let _finished = Finished(finished);
                    std::future::pending::<Result<CapturedOutput>>().await
                })
            };
            let mut readers = OutputReaders {
                stdout: reader(finished.clone()),
                stderr: reader(finished.clone()),
            };
            tokio::task::yield_now().await;
            let cancellation = CancellationToken::new();
            if cancel {
                cancellation.cancel();
            }
            let result = tokio::time::timeout(Duration::from_secs(3), readers.finish(cancellation))
                .await
                .unwrap();
            if cancel {
                assert!(matches!(result, Err(AxiomError::Cancelled)));
            } else {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("pipes did not close")
                );
            }
            drop(readers);
            tokio::time::timeout(Duration::from_secs(1), async {
                while finished.load(Ordering::SeqCst) != 2 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "subprocess fixture invoked by the Windows job regression"]
    fn windows_command_job_fixture() {
        let fixture: serde_json::Value =
            serde_json::from_str(&std::env::var("CI").unwrap()).unwrap();
        let root = PathBuf::from(fixture["root"].as_str().unwrap());
        let mode = fixture["mode"].as_str().unwrap();
        if mode == "descendant" {
            std::fs::write(root.join("ready"), b"ready").unwrap();
            while !root.join("release").exists() {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::fs::write(root.join("survived"), b"escaped job").unwrap();
        } else {
            let mut descendant = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "workspace::tests::windows_command_job_fixture",
                    "--ignored",
                    "--nocapture",
                ])
                .env(
                    "CI",
                    serde_json::json!({"mode":"descendant", "root":root}).to_string(),
                )
                .spawn()
                .unwrap();
            while !root.join("ready").exists() {
                std::thread::sleep(Duration::from_millis(10));
            }
            if mode == "leader_exit" {
                std::process::exit(0);
            }
            descendant.wait().unwrap();
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_command_jobs_own_descendants_after_leader_exit_timeout_cancel_and_abort() {
        // Exercise nested membership without letting the test harness itself
        // be killed when this parent job handle closes. The CLI's existing
        // process-wide job additionally enables kill-on-close.
        let parent_job = win32job::Job::create().unwrap();
        parent_job.assign_current_process().unwrap();
        for mode in ["leader_exit", "timeout", "cancel", "abort"] {
            let root = tempdir().unwrap();
            let workspace = Workspace::new(root.path()).unwrap();
            let manager = ProcessManager::new(4096);
            let mut request = process_request(
                std::env::current_exe().unwrap().to_str().unwrap(),
                &[
                    "--exact",
                    "workspace::tests::windows_command_job_fixture",
                    "--ignored",
                    "--nocapture",
                ],
            );
            request.env.insert(
                "CI".into(),
                serde_json::json!({"mode":mode,"root":root.path()}).to_string(),
            );
            request.timeout_secs = 2;
            let cancellation = CancellationToken::new();
            let trigger = cancellation.clone();
            let run =
                tokio::spawn(async move { manager.run(&workspace, &request, cancellation).await });
            tokio::time::timeout(Duration::from_secs(5), async {
                while !root.path().join("ready").exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("descendant must start inside the command job");
            if mode == "cancel" {
                trigger.cancel();
            }
            if mode == "abort" {
                run.abort();
            }
            let outcome = tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .expect("bounded command completion");
            match mode {
                "leader_exit" => assert_eq!(outcome.unwrap().unwrap().exit_code, Some(0)),
                "cancel" => assert!(matches!(outcome.unwrap(), Err(AxiomError::Cancelled))),
                "abort" => assert!(outcome.unwrap_err().is_cancelled()),
                _ => assert!(
                    outcome
                        .unwrap()
                        .unwrap_err()
                        .to_string()
                        .contains("timed out")
                ),
            }
            std::fs::write(root.path().join("release"), b"release after cleanup").unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(
                !root.path().join("survived").exists(),
                "{mode}: descendant escaped command job"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_terminates_the_process_tree() {
        let root = tempdir().expect("root");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let manager = ProcessManager::new(4096);
        let cancellation = CancellationToken::new();
        let cancel = cancellation.clone();
        let request = process_request(
            "sh",
            &["-c", "(sleep 1; printf survived > child-survived) & wait"],
        );
        let run = manager.run(&workspace, &request, cancellation);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel.cancel();
        });
        assert!(matches!(run.await, Err(AxiomError::Cancelled)));
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(!root.path().join("child-survived").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn successful_leader_exit_terminates_lingering_process_group_descendants() {
        let root = tempdir().expect("root");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let registry = crate::process_env::ProcessGroupRegistry::default();
        let manager = ProcessManager::with_process_group_registry(4096, registry.clone());
        let outcome = manager
            .run(
                &workspace,
                &process_request(
                    "sh",
                    &["-c", "(sleep 1; printf survived > leader-child-survived) &"],
                ),
                CancellationToken::new(),
            )
            .await
            .expect("leader exits successfully");

        assert_eq!(outcome.exit_code, Some(0));
        assert_eq!(registry.active_count(), 0);
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(!root.path().join("leader-child-survived").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_last_manager_owner_kills_separate_background_process_group() {
        let root = tempdir().expect("root");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let registry = crate::process_env::ProcessGroupRegistry::default();
        let manager = ProcessManager::with_process_group_registry(4096, registry.clone());
        manager
            .start(
                workspace,
                process_request(
                    "sh",
                    &[
                        "-c",
                        "(sleep 1; printf survived > dropped-manager-child-survived) & wait",
                    ],
                ),
                CancellationToken::new(),
                "test".into(),
            )
            .await
            .expect("background process");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while registry.active_count() == 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(registry.active_count(), 1);
        drop(manager);
        assert_eq!(registry.active_count(), 0);

        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(!root.path().join("dropped-manager-child-survived").exists());
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn owner_drop_before_background_spawn_closes_registry_and_kills_late_group() {
        let root = tempdir().expect("root");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let registry = crate::process_env::ProcessGroupRegistry::default();
        let manager = ProcessManager::with_process_group_registry(4096, registry.clone());
        manager
            .start(
                workspace,
                process_request(
                    "sh",
                    &[
                        "-c",
                        "(sleep 1; printf survived > late-spawn-child-survived) & wait",
                    ],
                ),
                CancellationToken::new(),
                "test".into(),
            )
            .await
            .expect("schedule background process");

        // Tokio never polls a newly spawned task inline on a current-thread
        // runtime. Drop the sole manager owner before the task can spawn and
        // register its child, then let the late registration race execute.
        assert_eq!(registry.active_count(), 0);
        drop(manager);
        assert!(registry.is_closed());
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(1100)).await;

        assert_eq!(registry.active_count(), 0);
        assert!(!root.path().join("late-spawn-child-survived").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn aborting_process_future_drops_guard_and_kills_its_group() {
        let root = tempdir().expect("root");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let registry = crate::process_env::ProcessGroupRegistry::default();
        let manager = ProcessManager::with_process_group_registry(4096, registry.clone());
        let run_manager = manager.clone();
        let run = tokio::spawn(async move {
            run_manager
                .run(
                    &workspace,
                    &process_request(
                        "sh",
                        &[
                            "-c",
                            "(printf ready > aborted-future-child-ready; while [ ! -e release-aborted-future-child ]; do sleep 0.02; done; printf survived > aborted-future-child-survived) & wait",
                        ],
                    ),
                    CancellationToken::new(),
                )
                .await
        });

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while (registry.active_count() == 0
            || !root.path().join("aborted-future-child-ready").exists())
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(registry.active_count(), 1);
        assert!(root.path().join("aborted-future-child-ready").exists());
        run.abort();
        assert!(run.await.expect_err("task was aborted").is_cancelled());
        assert_eq!(registry.active_count(), 0);

        // Release the child's work only after abort and guard destruction.
        // A loaded host can delay the test task beyond a fixed child sleep;
        // that must not turn work done before cancellation into a cleanup failure.
        std::fs::write(root.path().join("release-aborted-future-child"), "go")
            .expect("release child after abort");
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(!root.path().join("aborted-future-child-survived").exists());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn timeout_invalid_bytes_and_background_lifecycle_are_recoverable() {
        let root = tempdir().expect("root");
        let workspace = Workspace::new(root.path()).expect("workspace");
        let manager = ProcessManager::new(1024);

        let mut timeout = process_request("sleep", &["5"]);
        timeout.timeout_secs = 1;
        assert!(
            manager
                .run(&workspace, &timeout, CancellationToken::new())
                .await
                .is_err()
        );

        let invalid = manager
            .run(
                &workspace,
                &process_request(
                    "python3",
                    &["-c", "import os; os.write(1, b'\\xff\\xfe\\x1b[31mred')"],
                ),
                CancellationToken::new(),
            )
            .await
            .expect("invalid bytes");
        assert!(!invalid.stdout.contains('\u{1b}'));
        assert!(!invalid.stdout.contains("[31m"));
        assert!(invalid.stdout.len() <= 1024);

        let id = manager
            .start(
                workspace.clone(),
                process_request("sh", &["-c", "printf start; sleep 5"]),
                CancellationToken::new(),
                "test".into(),
            )
            .await
            .expect("start");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let running = manager.snapshot(&id).await.expect("snapshot");
        assert_eq!(running.state, "running");
        assert!(running.stdout.contains("start"));
        assert!(manager.list().await.iter().any(|task| task.id == id));
        manager.stop(&id).await.expect("stop");
        let stopped = manager.snapshot(&id).await.expect("stopped snapshot");
        assert_eq!(stopped.state, "cancelled");

        let mut active = Vec::new();
        for _ in 0..4 {
            let parent = CancellationToken::new();
            let id = manager
                .start(
                    workspace.clone(),
                    process_request("sleep", &["5"]),
                    parent.clone(),
                    "workspace".into(),
                )
                .await
                .expect("bounded slot");
            active.push((id, parent));
        }
        let overflow = manager
            .start(
                workspace.clone(),
                process_request("sleep", &["5"]),
                CancellationToken::new(),
                "workspace".into(),
            )
            .await
            .expect_err("fifth concurrent task is rejected");
        assert!(overflow.to_string().contains("concurrency limit"));

        active[0].1.cancel();
        let cancelled = manager.wait(&active[0].0, 2).await.expect("parent cancel");
        assert_eq!(cancelled.state, "cancelled");
        assert_eq!(cancelled.permission_profile, "workspace");
        for (id, _) in active.iter().skip(1) {
            manager.stop(id).await.expect("cleanup");
        }
        let ordered = manager.list().await;
        assert!(
            ordered
                .windows(2)
                .all(|pair| pair[0].sequence < pair[1].sequence)
        );
    }
}
