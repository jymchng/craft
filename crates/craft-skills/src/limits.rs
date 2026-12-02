//! Hard resource limits. Every read in this crate is bounded by one of them;
//! a skill that exceeds a limit is reported and made unavailable, never
//! partially loaded.

/// Resource limits for discovery, parsing, hashing and rendering.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SkillLimits {
    /// Largest accepted `SKILL.md` (front matter plus body), in bytes.
    pub max_skill_md_bytes: u64,
    /// Largest accepted YAML front matter, in bytes.
    pub max_frontmatter_bytes: usize,
    /// Largest accepted Markdown body, in bytes.
    pub max_body_bytes: usize,
    /// Most files a skill directory may contain (after exclusions).
    pub max_files: usize,
    /// Largest total size of a skill directory, in bytes.
    pub max_total_bytes: u64,
    /// Deepest directory nesting inside a skill directory.
    pub max_skill_depth: usize,
    /// Most entries read from one directory while discovering skills.
    pub max_dir_entries: usize,
    /// Most skills accepted from one location.
    pub max_skills_per_location: usize,
    /// Largest accepted `skills-lock.json`, in bytes.
    pub max_lock_bytes: u64,
    /// Longest accepted skill name, in characters (Agent Skills spec: 64).
    pub max_name_chars: usize,
    /// Longest description before a warning, in characters (spec: 1024).
    pub max_description_chars: usize,
    /// Longest description shown in the catalog, in characters.
    pub catalog_description_chars: usize,
    /// Size budget of the always-on catalog snippet, in bytes.
    pub max_catalog_bytes: usize,
    /// How many workspaces the registry caches.
    pub max_cached_workspaces: usize,
}

impl Default for SkillLimits {
    fn default() -> Self {
        Self {
            max_skill_md_bytes: 256 * 1024,
            max_frontmatter_bytes: 32 * 1024,
            max_body_bytes: 224 * 1024,
            max_files: 5_000,
            max_total_bytes: 64 * 1024 * 1024,
            max_skill_depth: 16,
            max_dir_entries: 4_096,
            max_skills_per_location: 512,
            max_lock_bytes: 4 * 1024 * 1024,
            max_name_chars: 64,
            max_description_chars: 1_024,
            catalog_description_chars: 512,
            max_catalog_bytes: 12 * 1024,
            max_cached_workspaces: 64,
        }
    }
}
