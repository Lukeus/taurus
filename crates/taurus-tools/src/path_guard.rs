//! Confines filesystem access to the workspace.
//!
//! Lexical normalization alone is not enough: `workspace/link -> /etc` passes
//! any string check while resolving outside the boundary. So we canonicalize
//! the deepest ancestor that actually exists (which resolves every symlink on
//! the way) and only then re-attach the not-yet-created tail. That covers both
//! reads of existing paths and writes of new ones.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::tool::ToolError;

/// Resolves `candidate` against `root` and rejects anything that escapes it.
///
/// Relative paths are taken as relative to `root`. The returned path is
/// absolute and symlink-free up to the first component that does not exist.
pub fn resolve(root: &Path, candidate: &str) -> Result<PathBuf, ToolError> {
    resolve_within(root, &[], candidate)
}

/// Resolves `candidate` against `root`, also accepting anything under one of
/// `also`.
///
/// For read-only tools, whose reach is widened by the skill directories the
/// catalog loaded. Writes never call this: a skill's own files are somebody
/// else's — often another client's — and the workspace stays the only place
/// this agent modifies.
///
/// `root` alone anchors relative paths, so which directory `references/x.md`
/// means never depends on the allowlist. A skill's procedure is given absolute
/// paths for exactly that reason.
pub fn resolve_within(
    root: &Path,
    also: &[PathBuf],
    candidate: &str,
) -> Result<PathBuf, ToolError> {
    not_empty(candidate)?;
    let root = canonical_root(root)?;
    resolve_under(&root, also, candidate)
}

/// [`resolve_within`] for a caller that already holds the workspace root in
/// canonical form, so the check does not resolve it again. See [`HeldRoot`].
///
/// `root` has to be canonical: every comparison below is made in that form.
pub(crate) fn resolve_under(
    root: &Path,
    also: &[PathBuf],
    candidate: &str,
) -> Result<PathBuf, ToolError> {
    not_empty(candidate)?;
    let raw = Path::new(candidate);
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };

    let lexical = lexically_normalize(&joined);

    // Walk back to the deepest existing ancestor, canonicalize it, then replay
    // the remaining components.
    let mut existing = lexical.as_path();
    let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
    let resolved = loop {
        match existing.canonicalize() {
            Ok(p) => break p,
            // A name that is there but will not resolve is not a name that is
            // missing. `canonicalize` fails on a symlink to nothing exactly as
            // it does on an absent file, and popping the link would re-attach
            // its name to a resolved parent — which passes the check below —
            // while the write that follows goes through the link and creates
            // its target wherever that is.
            Err(_) if is_symlink(existing) => {
                return Err(ToolError::Rejected(format!(
                    "cannot resolve path: {candidate}. {} is a symbolic link that does not \
                     resolve — its target is missing, or it loops — so where it leads cannot \
                     be checked against the workspace. Remove the link, or point it at \
                     something that exists inside the workspace.",
                    display_under(root, existing)
                )))
            }
            Err(_) => match existing.parent() {
                Some(parent) => {
                    if let Some(name) = existing.file_name() {
                        tail.push(name);
                    }
                    existing = parent;
                }
                // Ran out of ancestors without finding one that exists.
                None => {
                    return Err(ToolError::InvalidInput(format!(
                        "cannot resolve path: {candidate}"
                    )))
                }
            },
        }
    };

    let mut full = resolved;
    for name in tail.into_iter().rev() {
        full.push(name);
    }

    // Each allowed root is canonicalized too, or a symlinked skill directory
    // would never match the resolved path it is supposed to permit.
    let permitted = full.starts_with(root)
        || also
            .iter()
            .filter_map(|dir| dir.canonicalize().ok())
            .any(|dir| full.starts_with(&dir));

    if !permitted {
        return Err(ToolError::OutsideWorkspace {
            path: full.display().to_string(),
            root: root.display().to_string(),
        });
    }
    Ok(full)
}

fn not_empty(candidate: &str) -> Result<(), ToolError> {
    if candidate.trim().is_empty() {
        return Err(ToolError::InvalidInput("path must not be empty".into()));
    }
    Ok(())
}

/// The workspace root, resolved once and trusted after that for as long as it
/// is still there.
///
/// Canonicalizing the root was most of what a path check cost — about 8 µs a
/// call on a local disk, against well under one for the `stat` that confirms
/// the resolved form still exists — and a glob that hit two thousand files
/// paid it two thousand times over. Held by a [`crate::ToolContext`], shared by
/// its clones, and keyed by the workspace it was resolved from.
///
/// The `stat` is what keeps [`canonical_root`]'s sentence: a workspace deleted
/// or unmounted mid-turn still fails with the message that says so, rather
/// than with a bare error from whatever the tool tried next. What it gives up
/// is a workspace that is itself a symlink retargeted mid-turn, which keeps
/// resolving to where it pointed when the context was made — the directory
/// the turn was confined to from its start.
#[derive(Clone, Default)]
pub struct HeldRoot(Arc<OnceLock<(PathBuf, PathBuf)>>);

impl HeldRoot {
    /// `root` in canonical form, from what is held when it still stands.
    pub fn resolve(&self, root: &Path) -> Result<PathBuf, ToolError> {
        if let Some((given, canonical)) = self.0.get() {
            if given == root && std::fs::metadata(canonical).is_ok() {
                return Ok(canonical.clone());
            }
            return canonical_root(root);
        }
        let canonical = canonical_root(root)?;
        let _ = self.0.set((root.to_path_buf(), canonical.clone()));
        Ok(canonical)
    }
}

fn canonical_root(root: &Path) -> Result<PathBuf, ToolError> {
    root.canonicalize().map_err(|_| {
        // Hit on every tool call once the directory goes away, so it has to
        // explain itself rather than surface a bare errno.
        ToolError::Failed(format!(
            "The workspace {} no longer exists. It may have been deleted or unmounted. \
             Choose another workspace to continue.",
            root.display()
        ))
    })
}

/// Whether writing to `path` changes what runs on this machine without anyone
/// being asked.
///
/// Most of what a standing grant for `write_file` covers is the project's own
/// work. These files aren't: `.taurus/permissions.json` is a list of grants,
/// `.taurus/hooks.json`, `.taurus/mcp.json` and anything under `.taurus/plugins`
/// start programs, `providers.json` and `search.json` decide where data goes,
/// and git runs `.git/hooks/*` and whatever `.git/config` or `.gitconfig` names. A grant to edit
/// source must not be a way to give itself every other grant.
///
/// `path` has to be what [`resolve`] returned, so a symlink has already become
/// the file it leads to. Compared with each name folded, because the file
/// systems this runs on will open `.GIT/Hooks` for `.git/hooks`, and Windows
/// will open `.git.`, `.git::$INDEX_ALLOCATION` and `git~1` too.
///
/// `.git` counts at any depth, and with the path above the workspace included,
/// because a submodule keeps its hooks in `.git/modules/x/hooks` and a workspace
/// can be opened inside a repository's own directory. `.taurus` counts relative
/// to the folder holding the workspace: a workspace that is `~/.taurus` still
/// holds these files, and one kept under `~/.taurus/plugins` is somebody writing
/// a plugin, not a plugin being installed behind their back.
pub fn decides_what_runs(root: &Path, path: &Path) -> bool {
    let folded = |path: &Path| -> Vec<String> {
        path.components()
            .filter_map(|c| match c {
                Component::Normal(name) => Some(fold_name(&name.to_string_lossy())),
                _ => None,
            })
            .collect()
    };

    let whole = folded(path);
    let git = whole
        .iter()
        .enumerate()
        .filter(|(_, name)| name.as_str() == ".git")
        .any(|(at, _)| {
            let rest = &whole[at + 1..];
            // The `.git` itself: in a submodule it's a file saying where the
            // real one is, and pointing that elsewhere is the same act.
            // `commondir` says where the rest of the git directory is, `config`
            // and `hooks` included: git reads it in a main repository's `.git`
            // as well as a linked worktree's, so writing `../x` there hands
            // git a config and hooks in a folder nothing else here protects.
            rest.is_empty()
                || rest.last().is_some_and(|name| {
                    name == "config" || name == "config.worktree" || name == "commondir"
                })
                || rest.iter().any(|name| name == "hooks")
        });
    // What `~/.gitconfig` says, git does in every repository, and the same
    // goes for the file git reads beside it, `~/.config/git/config` (or
    // `$XDG_CONFIG_HOME/git/config`). Matched by its last names rather than by
    // where the home is, the way `.gitconfig` is, so `cd ~/.config/git && cp x
    // config` lands on it however the `~` was read.
    if git
        || whole.last().is_some_and(|name| name == ".gitconfig")
        || whole.ends_with(&["git".to_string(), "config".to_string()])
            && (whole.len() >= 3 && whole[whole.len() - 3] == ".config"
                || xdg_git_config().is_some_and(|xdg| folded(&xdg) == whole))
    {
        return true;
    }

    // A file a git setting includes: `include.path` or `includeIf`. What it
    // says, git reads as if `.git/config` or `~/.gitconfig` said it.
    if included_git_configs(root)
        .iter()
        .any(|file| folded(file) == whole)
    {
        return true;
    }

    // Where `core.hooksPath` sends git instead of `.git/hooks`: husky's
    // `.husky`, a team's `githooks`. Written there, a file runs on the next
    // commit as surely as one in `.git/hooks` does.
    if configured_hook_dirs(root)
        .iter()
        .any(|dir| whole.starts_with(&folded(dir)))
    {
        return true;
    }

    // A hook manager's own file: what pre-commit, lefthook or overcommit read
    // at the top of the working tree and then run on the next commit, through
    // a hook that never changes. Only with a repository, since without one
    // there's no commit for them to run on.
    if let Some(top) = crate::protected::dot_git(root)
        .as_deref()
        .and_then(Path::parent)
        .map(&folded)
    {
        if whole.starts_with(&top) && is_hook_manager_file(&whole[top.len()..]) {
            return true;
        }
    }

    let near = folded(
        path.strip_prefix(root.parent().unwrap_or(root))
            .unwrap_or(path),
    );
    near.iter()
        .enumerate()
        .filter(|(_, name)| name.as_str() == ".taurus")
        .any(|(at, _)| match &near[at + 1..] {
            [] => false,
            [first, ..] if first == "plugins" => true,
            [file] => crate::protected::TAURUS_FILES.contains(&file.as_str()),
            _ => false,
        })
}

/// Whether `rest`, folded and relative to the top of the working tree, is a
/// file a hook manager reads to decide what a commit runs: pre-commit's
/// `.pre-commit-config.yaml`, lefthook's `lefthook.yml` in any of the names and
/// formats it looks for (and its `-local` override), or overcommit's
/// `.overcommit.yml`.
fn is_hook_manager_file(rest: &[String]) -> bool {
    let lefthook = |name: &str| {
        let name = name.strip_prefix('.').unwrap_or(name);
        name.split_once('.').is_some_and(|(stem, ext)| {
            matches!(stem, "lefthook" | "lefthook-local")
                && matches!(ext, "yml" | "yaml" | "json" | "jsonc" | "toml")
        })
    };
    match rest {
        [name] => {
            matches!(
                name.as_str(),
                ".pre-commit-config.yaml" | ".pre-commit-config.yml" | ".overcommit.yml"
            ) || lefthook(name)
        }
        [dir, name] => dir == ".config" && lefthook(name),
        _ => false,
    }
}

/// `$XDG_CONFIG_HOME/git/config`, when that variable is set.
fn xdg_git_config() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join("git").join("config"))
}

/// The person's home, for a `~` in git's settings.
fn user_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

/// Every folder a `core.hooksPath` names for the repository `root` is in.
///
/// Every value found, in the repository's `config` and `config.worktree`, in
/// the person's own git settings, and in any file those include, not only the
/// one git would settle on: a value that loses today wins once a file above it
/// drops its own, and a file that decides what runs is worth asking about
/// either way. A relative value is taken from the top of the working tree,
/// which is where git runs hooks from.
///
/// husky sets `core.hooksPath` to `.husky/_`, whose scripts run the ones a
/// project writes in `.husky` itself, so a folder named `_` brings its parent.
///
/// Best effort, like the rest of this: a value is read the way a person writes
/// it, not with every escape git allows. Each folder comes back as written and
/// with its symlinks followed, so either spelling of a path under it matches.
pub(crate) fn configured_hook_dirs(root: &Path) -> Vec<PathBuf> {
    let home = user_home();
    let dot_git = crate::protected::dot_git(root);
    let top = dot_git.as_deref().and_then(Path::parent);

    let mut dirs = Vec::new();
    for (_, text) in git_config_texts(root) {
        let Some(text) = text else { continue };
        for value in hooks_path_values(&text) {
            let named = if let Some(rest) = value.strip_prefix("~/").or(value.strip_prefix("~\\")) {
                match &home {
                    Some(home) => home.join(rest),
                    None => continue,
                }
            } else if Path::new(&value).is_absolute() {
                PathBuf::from(&value)
            } else {
                match top {
                    Some(top) => top.join(&value),
                    // Nowhere for a relative path to start from.
                    None => continue,
                }
            };
            let lexical = lexically_normalize(&named);
            let mut found = vec![lexical.clone()];
            if lexical.file_name().is_some_and(|name| name == "_") {
                if let Some(parent) = lexical.parent() {
                    found.push(parent.to_path_buf());
                }
            }
            for dir in found {
                // A value of `/` or `.` would make every path one; git reads
                // hooks from the folder itself, so a path of no names is not
                // a folder anything here can protect by prefix.
                if dir.components().all(|c| !matches!(c, Component::Normal(_))) {
                    continue;
                }
                if let Some(real) = canonical_where_it_can(&dir) {
                    if !dirs.contains(&real) {
                        dirs.push(real);
                    }
                }
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
        }
    }
    dirs
}

/// How deep includes are followed, the limit git itself sets.
const MAX_INCLUDE_DEPTH: usize = 10;

/// The git settings files that count for `root`, each with its text when it
/// can be read: the repository's `config` and `config.worktree`, the person's
/// own, and every file one of those includes, transitively. A file named and
/// not there yet is listed too, since writing it is what would make it count.
///
/// `include.path` and every `includeIf.<condition>.path` are followed, whatever
/// the condition says: a condition that's false today (`gitdir:`, `onbranch:`)
/// is true after a `cd` or a checkout, and the file it names is as much a
/// settings file as the one naming it. A relative path is taken from the folder
/// of the file that names it, and `~/` from the home, as git does.
fn git_config_texts(root: &Path) -> Vec<(PathBuf, Option<String>)> {
    let home = user_home();
    let mut files: Vec<PathBuf> = Vec::new();
    for dir in crate::protected::git_dirs(root) {
        files.push(dir.join("config"));
        files.push(dir.join("config.worktree"));
    }
    if let Some(home) = &home {
        files.push(home.join(".gitconfig"));
        files.push(home.join(".config").join("git").join("config"));
    }
    files.extend(xdg_git_config());

    let mut seen: Vec<PathBuf> = Vec::new();
    let mut read = Vec::new();
    let mut queue: Vec<(PathBuf, usize)> = files.into_iter().map(|file| (file, 0)).collect();
    // Front to back, so a file comes before what it includes.
    queue.reverse();
    while let Some((file, depth)) = queue.pop() {
        let key = file
            .canonicalize()
            .unwrap_or_else(|_| lexically_normalize(&file));
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let Ok(text) = std::fs::read_to_string(&file) else {
            read.push((file, None));
            continue;
        };
        if depth < MAX_INCLUDE_DEPTH {
            let base = file.parent().unwrap_or(Path::new(""));
            let mut included: Vec<(PathBuf, usize)> = include_paths(&text)
                .into_iter()
                .filter_map(|value| {
                    let named = if let Some(rest) =
                        value.strip_prefix("~/").or(value.strip_prefix("~\\"))
                    {
                        home.as_ref()?.join(rest)
                    } else {
                        base.join(&value)
                    };
                    Some((lexically_normalize(&named), depth + 1))
                })
                .collect();
            included.reverse();
            queue.extend(included);
        }
        read.push((file, Some(text)));
    }
    read
}

/// The files a git setting includes for `root`, as they'd be named: the ones
/// `include.path` and `includeIf.*.path` lead to, not the files that name them.
///
/// Each decides what runs the way `.git/config` does, wherever it is.
pub(crate) fn included_git_configs(root: &Path) -> Vec<PathBuf> {
    let mut direct: Vec<PathBuf> = crate::protected::git_dirs(root)
        .into_iter()
        .flat_map(|dir| [dir.join("config"), dir.join("config.worktree")])
        .collect();
    if let Some(home) = user_home() {
        direct.push(home.join(".gitconfig"));
        direct.push(home.join(".config").join("git").join("config"));
    }
    direct.extend(xdg_git_config());
    let mut files = Vec::new();
    for (file, _) in git_config_texts(root) {
        if direct.contains(&file) {
            continue;
        }
        if let Some(real) = canonical_where_it_can(&file) {
            if !files.contains(&real) {
                files.push(real);
            }
        }
        if !files.contains(&file) {
            files.push(file);
        }
    }
    files
}

/// The `path` values in a git settings file's `[include]` and
/// `[includeIf "..."]` sections.
fn include_paths(text: &str) -> Vec<String> {
    let mut in_include = false;
    let mut values = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[') {
            let name = header.split(']').next().unwrap_or_default().trim();
            let section = name.split([' ', '\t', '"']).next().unwrap_or_default();
            // `[include]` with no subsection, or `[includeIf "<condition>"]`.
            in_include = (section.eq_ignore_ascii_case("include") && !name.contains('"'))
                || (section.eq_ignore_ascii_case("includeif") && name.contains('"'));
            let rest = header.split_once(']').map_or("", |(_, rest)| rest.trim());
            if in_include && !rest.is_empty() {
                values.extend(setting_value(rest, "path"));
            }
            continue;
        }
        if in_include {
            values.extend(setting_value(line, "path"));
        }
    }
    values
}

/// The `hooksPath` values in a git settings file's `[core]` sections.
fn hooks_path_values(text: &str) -> Vec<String> {
    let mut in_core = false;
    let mut values = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[') {
            let name = header.split(']').next().unwrap_or_default().trim();
            // `[core]`, in any case; `[core "x"]` is a different section.
            in_core = name.eq_ignore_ascii_case("core");
            // `[core] hooksPath = x`, on the header's own line.
            let rest = header.split_once(']').map_or("", |(_, rest)| rest.trim());
            if in_core && !rest.is_empty() {
                values.extend(setting_value(rest, "hookspath"));
            }
            continue;
        }
        if in_core {
            values.extend(setting_value(line, "hookspath"));
        }
    }
    values
}

/// The value of one `key = x` line, unquoted and without a comment, when its
/// key is `key` (lowercase) in any case.
fn setting_value(line: &str, key: &str) -> Option<String> {
    let (name, value) = line.split_once('=')?;
    if !name.trim().eq_ignore_ascii_case(key) {
        return None;
    }
    let value = value.trim();
    let value = if let Some(quoted) = value.strip_prefix('"') {
        quoted.split('"').next().unwrap_or_default()
    } else {
        value.split(['#', ';']).next().unwrap_or_default().trim()
    };
    (!value.is_empty()).then(|| value.to_string())
}

/// Whether a word on a command line could name a file [`decides_what_runs`] is
/// about, as best a word can say.
///
/// Best effort, and it's only ever asking one more question: a word isn't a
/// path until a program treats it as one, and a program can build a path at run
/// time from nothing on the line. `base` is where a relative path would land.
///
/// `--target-directory=x`, `of=x` and `-ox` are each looked at past their flag.
/// The word is checked as written and with its symlinks followed, so a link made
/// by an earlier command counts while a name that doesn't exist yet still does.
pub fn word_names_what_runs(root: &Path, base: &Path, word: &str) -> bool {
    let mut forms = vec![word];
    if let Some((_, value)) = word.split_once('=') {
        forms.push(value);
    }
    if word.starts_with('-') && !word.starts_with("--") {
        forms.push(word.get(2..).unwrap_or_default());
    }
    forms
        .into_iter()
        .filter(|form| !form.is_empty())
        .any(|form| {
            if wildcard_reaches_config(form) {
                return true;
            }
            let lexical = lexically_normalize(&base.join(form));
            decides_what_runs(root, &lexical)
                || canonical_where_it_can(&lexical)
                    .is_some_and(|real| decides_what_runs(root, &real))
        })
}

/// `lexical` with its symlinks followed as far as anything exists.
pub(crate) fn canonical_where_it_can(lexical: &Path) -> Option<PathBuf> {
    let mut existing = lexical;
    let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
    loop {
        if let Ok(real) = existing.canonicalize() {
            return Some(
                tail.into_iter()
                    .rev()
                    .fold(real, |path, name| path.join(name)),
            );
        }
        tail.push(existing.file_name()?);
        existing = existing.parent()?;
    }
}

/// Whether a wildcard could expand to one of those files: `.g*/hooks/x`,
/// `.git/*/x`, `.taurus/h*`. A wildcard doesn't match a leading dot unless it's
/// written, so `*/hooks/x` and `src/*` can't.
fn wildcard_reaches_config(word: &str) -> bool {
    let has = |part: &str| part.contains(['*', '?', '[']);
    let parts: Vec<&str> = word.split(['/', '\\']).collect();
    parts.iter().enumerate().any(|(at, part)| {
        (part.starts_with('.') && has(part))
            || (matches!(fold_name(part).as_str(), ".git" | ".taurus")
                && parts[at + 1..].iter().any(|later| has(later)))
    })
}

/// One path name as a case-insensitive file system would match it.
fn fold_name(name: &str) -> String {
    // An NTFS stream (`file::$DATA`) is the file.
    let name = name.split(':').next().unwrap_or(name);
    // Windows drops these from the end of a name.
    let name = name.trim_end_matches(['.', ' ']);
    // HFS+ ignores these inside a name, which is why git refuses them as well.
    let cleaned: String = name
        .chars()
        .filter(|c| !matches!(*c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}'))
        .collect::<String>()
        .to_lowercase();
    // The short name Windows gives `.git`.
    if cleaned == "git~1" {
        return ".git".to_string();
    }
    cleaned
}

/// Whether `path` is itself a symbolic link, without following it.
fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// Removes `.` and resolves `..` textually, without touching the filesystem.
fn lexically_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(Component::ParentDir);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// An absolute path in the form a person or a child process should see it.
///
/// `canonicalize` on Windows answers with the verbatim `\\?\C:\...` form. That
/// is the right thing for the filesystem calls this module makes, and the wrong
/// thing everywhere the path travels afterwards: `cmd.exe` will not start in
/// one, the shells that will print it in the prompt for the rest of the
/// session, and the rail renders it as `?/C:/...` because the prefix is not a
/// path component anyone means.
///
/// So the verbatim form stays on the inside, where every comparison is made in
/// it — [`resolve_within`] re-canonicalizes its own root precisely so both
/// sides match — and this is applied at the edges and nowhere else: what is
/// written to config, what is sent to the UI, what is handed to a child.
///
/// A no-op off Windows, and on Windows for anything that was never verbatim or
/// that cannot lose the prefix safely — a true UNC share, a path past the
/// length the plain form allows.
pub fn plain(path: &Path) -> &Path {
    dunce::simplified(path)
}

/// Path shown in prompts and tool output: relative to the workspace when
/// possible, so the model and the user see stable, short names.
///
/// Separators are always `/`, including on Windows. This string is not merely
/// cosmetic: the model reads it and writes it straight back into the next tool
/// call, and `resolve` accepts either separator on Windows. Emitting the native
/// `\` would make every path in a transcript, a skill, and a stored session
/// platform-specific for no gain, and would collide with JSON escaping on the
/// way through.
pub fn display(root: &Path, path: &Path) -> String {
    match root.canonicalize() {
        Ok(root) => display_under(&root, path),
        Err(_) => with_forward_slashes(
            &plain(path).display().to_string(),
            std::path::MAIN_SEPARATOR,
        ),
    }
}

/// [`display`] for a caller that already holds the root in canonical form. See
/// [`HeldRoot`].
pub(crate) fn display_under(root: &Path, path: &Path) -> String {
    /*
     * Both sides through `plain` first, and this is the one call that is not
     * cosmetic.
     *
     * A path that strips down to a workspace-relative one never had a prefix
     * to lose, so on the common path this changes nothing. A path that does
     * not — a file under a readable root, on another drive — falls through to
     * `path.display()`, and on Windows that is the verbatim `\\?\C:\...`
     * form `canonicalize` answers with. Forward-slashing it produces
     * `//?/C:/...`, which is not merely ugly: `\\?\` is a prefix only when it
     * is spelled with backslashes, so `std::path` reads that string as having
     * a root and no prefix — not an absolute path — and every consumer that
     * asks is told the wrong thing. It is what the model reads and writes back
     * into the next call, what a dataset's catalogue entry is keyed by, and
     * what an engine is handed as a table path.
     *
     * So the prefix comes off here, at the edge, which is what `plain` is for.
     */
    let path = plain(path);
    let shown = path
        .strip_prefix(plain(root))
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| path.display().to_string());
    with_forward_slashes(&shown, std::path::MAIN_SEPARATOR)
}

/// Separator rewriting, with the platform's separator passed in.
///
/// A parameter rather than reading `MAIN_SEPARATOR` directly so the Windows
/// behavior is exercised by the test suite on every platform. A test that can
/// only run on the system that already works proves nothing about the one that
/// does not.
fn with_forward_slashes(shown: &str, separator: char) -> String {
    if separator == '/' {
        shown.to_string()
    } else {
        shown.replace(separator, "/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/file.txt"), "hi").unwrap();
        dir
    }

    #[test]
    fn a_path_that_was_never_verbatim_is_handed_back_untouched() {
        // The guarantee the edges rely on: `plain` is only ever subtractive, so
        // calling it on a path that has nothing to lose cannot change what the
        // UI shows or where a child process starts.
        //
        // A canonicalized path is not one of those on Windows. `canonicalize`
        // returns the verbatim form, which is precisely what `plain` is for, so
        // asserting it comes back unchanged asserts the function does nothing —
        // true everywhere it has nothing to do, and false on the one platform
        // it exists for. What has nothing to lose is `plain`'s own output, and
        // running that through again is what says it stops there.
        let ws = workspace();
        let canonical = ws.path().canonicalize().unwrap();
        let already_plain = plain(&canonical).to_path_buf();
        assert_eq!(plain(&already_plain), already_plain.as_path());
        assert_eq!(plain(Path::new("relative/bit")), Path::new("relative/bit"));
    }

    /// Windows only, because off it `plain` has nothing to do and the strip
    /// cannot be observed — `dunce` compiles to a passthrough. CI runs the
    /// suite on Linux, so this is here for whoever runs it on the platform the
    /// function exists for.
    #[cfg(windows)]
    #[test]
    fn the_verbatim_prefix_is_dropped() {
        assert_eq!(
            plain(Path::new(r"\\?\C:\Users\me\project")),
            Path::new(r"C:\Users\me\project")
        );
    }

    /// Windows only, for the same reason as the test above: off it there is no
    /// prefix to leak, and `dunce` compiles to a passthrough.
    ///
    /// The failure it guards is quiet. A file under a readable root does not
    /// strip down to a workspace-relative name, so it falls through to the
    /// absolute form — verbatim, from `canonicalize` — and forward-slashing
    /// that gives `//?/C:/...`. `\\?\` is a prefix only in backslashes, so
    /// `std::path` then reads the result as rooted-but-prefixless: not
    /// absolute, not resolvable, and handed straight to the model as the name
    /// of a dataset it is meant to be able to ask about again.
    #[cfg(windows)]
    #[test]
    fn a_path_outside_the_workspace_is_shown_in_a_form_that_resolves_again() {
        let ws = workspace();
        let other = workspace();
        let target = other.path().join("sub/file.txt").canonicalize().unwrap();

        let shown = display(ws.path(), &target);
        assert!(
            !shown.starts_with("//"),
            "a verbatim prefix reached the outside as {shown}"
        );
        // The round trip is the point: what is shown has to be something the
        // next call can hand back.
        let allowed = vec![other.path().to_path_buf()];
        assert!(
            resolve_within(ws.path(), &allowed, &shown).is_ok(),
            "{shown}"
        );
    }

    #[test]
    fn accepts_a_path_under_an_allowed_root() {
        let ws = workspace();
        let skill = workspace();
        let target = skill.path().join("sub/file.txt");

        // Refused without the allowance, permitted with it. Both halves matter:
        // the first is the boundary still doing its job.
        let candidate = target.to_str().unwrap();
        assert!(matches!(
            resolve(ws.path(), candidate),
            Err(ToolError::OutsideWorkspace { .. })
        ));
        let allowed = vec![skill.path().to_path_buf()];
        assert!(resolve_within(ws.path(), &allowed, candidate).is_ok());
    }

    #[test]
    fn an_allowed_root_does_not_open_its_neighbours() {
        let ws = workspace();
        let skill = workspace();
        let other = workspace();
        let allowed = vec![skill.path().to_path_buf()];

        let outside = other.path().join("sub/file.txt");
        assert!(matches!(
            resolve_within(ws.path(), &allowed, outside.to_str().unwrap()),
            Err(ToolError::OutsideWorkspace { .. })
        ));
    }

    #[test]
    fn a_relative_path_still_means_the_workspace() {
        let ws = workspace();
        let skill = workspace();
        let allowed = vec![skill.path().to_path_buf()];

        // Both roots contain `sub/file.txt`. Which one a bare relative path
        // means must not depend on what happens to be allowlisted.
        let resolved = resolve_within(ws.path(), &allowed, "sub/file.txt").unwrap();
        assert!(resolved.starts_with(ws.path().canonicalize().unwrap()));
    }

    #[test]
    fn accepts_a_relative_path_inside_the_workspace() {
        let ws = workspace();
        let p = resolve(ws.path(), "sub/file.txt").unwrap();
        assert!(p.ends_with("sub/file.txt"));
    }

    #[test]
    fn accepts_a_path_that_does_not_exist_yet() {
        let ws = workspace();
        let p = resolve(ws.path(), "sub/new/deep.txt").unwrap();
        assert!(p.ends_with("sub/new/deep.txt"));
    }

    #[test]
    fn rejects_parent_traversal() {
        let ws = workspace();
        let err = resolve(ws.path(), "../../etc/passwd").unwrap_err();
        assert!(matches!(err, ToolError::OutsideWorkspace { .. }));
    }

    #[test]
    fn rejects_traversal_disguised_by_a_real_subdirectory() {
        let ws = workspace();
        let err = resolve(ws.path(), "sub/../../outside.txt").unwrap_err();
        assert!(matches!(err, ToolError::OutsideWorkspace { .. }));
    }

    #[test]
    fn rejects_an_absolute_path_outside_the_workspace() {
        let ws = workspace();
        let err = resolve(ws.path(), "/etc/passwd").unwrap_err();
        assert!(matches!(err, ToolError::OutsideWorkspace { .. }));
    }

    #[test]
    fn accepts_an_absolute_path_inside_the_workspace() {
        let ws = workspace();
        let inside = ws.path().join("sub/file.txt");
        assert!(resolve(ws.path(), inside.to_str().unwrap()).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_symlink_pointing_outside() {
        // The case a purely lexical check cannot catch.
        let ws = workspace();
        std::os::unix::fs::symlink("/etc", ws.path().join("escape")).unwrap();
        let err = resolve(ws.path(), "escape/passwd").unwrap_err();
        assert!(matches!(err, ToolError::OutsideWorkspace { .. }));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_symlink_whose_target_does_not_exist() {
        // `canonicalize` fails on a link to nothing exactly as it does on a
        // name that is not there. Treating the two alike pops the link, passes
        // the check on its resolved parent, and lets `write_file` go through it
        // and create the target outside the workspace.
        let ws = workspace();
        let outside = workspace();
        let target = outside.path().join("made-by-the-write.txt");
        std::os::unix::fs::symlink(&target, ws.path().join("link")).unwrap();

        for candidate in ["link", "link/below.txt"] {
            let err = resolve(ws.path(), candidate).unwrap_err();
            assert!(matches!(err, ToolError::Rejected(_)), "{candidate}: {err}");
            assert!(err.to_string().contains("symbolic link"), "{err}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_symlink_loop() {
        let ws = workspace();
        std::os::unix::fs::symlink(ws.path().join("b"), ws.path().join("a")).unwrap();
        std::os::unix::fs::symlink(ws.path().join("a"), ws.path().join("b")).unwrap();
        assert!(matches!(
            resolve(ws.path(), "a/file.txt"),
            Err(ToolError::Rejected(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn follows_a_symlink_that_stays_inside() {
        let ws = workspace();
        std::os::unix::fs::symlink(ws.path().join("sub"), ws.path().join("alias")).unwrap();
        assert!(resolve(ws.path(), "alias/file.txt").is_ok());
    }

    #[test]
    fn a_vanished_workspace_explains_itself() {
        let ws = workspace();
        let root = ws.path().to_path_buf();
        drop(ws);
        let err = resolve(&root, ".").unwrap_err();
        let message = err.to_string();
        assert!(message.contains("no longer exists"), "{message}");
        assert!(message.contains("Choose another workspace"), "{message}");
    }

    #[test]
    fn a_held_root_still_notices_the_workspace_going() {
        // What the `stat` in `HeldRoot::resolve` is for. Without it a turn
        // whose workspace was deleted would go on handing out paths under a
        // directory that is not there, and the tool after would fail with a
        // bare errno instead of this sentence.
        let ws = workspace();
        let root = ws.path().to_path_buf();
        let held = HeldRoot::default();
        held.resolve(&root).expect("held while it stands");
        drop(ws);
        let message = held.resolve(&root).unwrap_err().to_string();
        assert!(message.contains("no longer exists"), "{message}");
    }

    #[test]
    fn a_held_root_answers_only_for_the_workspace_it_was_resolved_from() {
        let (a, b) = (workspace(), workspace());
        let held = HeldRoot::default();
        let first = held.resolve(a.path()).unwrap();
        assert_eq!(
            held.resolve(b.path()).unwrap(),
            b.path().canonicalize().unwrap()
        );
        assert_eq!(held.resolve(a.path()).unwrap(), first);
    }

    #[test]
    fn shown_paths_use_forward_slashes_on_every_platform() {
        // The model reads these and writes them back into the next tool call,
        // so a nested path must look the same on Windows as anywhere else.
        let ws = workspace();
        let nested = resolve(ws.path(), "sub/file.txt").unwrap();
        assert_eq!(display(ws.path(), &nested), "sub/file.txt");
        assert!(
            !display(ws.path(), &nested).contains('\\'),
            "a native separator leaked into model-facing output"
        );
    }

    #[test]
    fn a_path_outside_the_workspace_is_still_normalized() {
        // Falls back to the absolute path; it should not switch separator
        // style halfway through a transcript.
        let ws = workspace();
        let outside = std::env::temp_dir().join("a").join("b");
        assert!(!display(ws.path(), &outside).contains('\\'));
    }

    #[test]
    fn windows_separators_are_rewritten_even_when_the_tests_run_elsewhere() {
        // The actual regression, reproduced on any platform: `glob` returned
        // `src\main.rs` on Windows, which the model then echoed back into the
        // next tool call.
        assert_eq!(with_forward_slashes(r"src\main.rs", '\\'), "src/main.rs");
        assert_eq!(
            with_forward_slashes(r"C:\Users\me\project\a.txt", '\\'),
            "C:/Users/me/project/a.txt"
        );
        // A POSIX path is untouched, including one with a backslash in a
        // filename -- legal on Unix, and not a separator there.
        assert_eq!(with_forward_slashes("src/main.rs", '/'), "src/main.rs");
        assert_eq!(with_forward_slashes(r"odd\name.txt", '/'), r"odd\name.txt");
    }

    #[test]
    fn rejects_an_empty_path() {
        let ws = workspace();
        assert!(matches!(
            resolve(ws.path(), "  ").unwrap_err(),
            ToolError::InvalidInput(_)
        ));
    }

    #[test]
    fn the_files_that_decide_what_runs_are_recognized() {
        let ws = workspace();
        let root = ws.path().canonicalize().unwrap();
        for candidate in [
            ".taurus/permissions.json",
            ".taurus/hooks.json",
            ".taurus/mcp.json",
            ".taurus/providers.json",
            ".taurus/search.json",
            ".taurus/settings.json",
            ".taurus/plugins/x/plugin.json",
            ".git/hooks/pre-commit",
            ".git/hooks",
            ".git/config",
            ".git/modules/sub/hooks/post-merge",
            ".git/modules/sub/config",
            "sub/.git",
            "sub/.git/hooks/pre-push",
            // However the file system would have it spelled.
            ".TAURUS/Permissions.JSON",
            ".GIT/HOOKS/pre-commit",
            ".git./hooks/pre-commit",
            ".git::$INDEX_ALLOCATION/hooks/x",
            "git~1/hooks/x",
            ".g\u{200c}it/hooks/x",
            "sub/../.git/hooks/x",
            // Moves config and hooks to wherever it names.
            ".git/commondir",
            ".GIT/CommonDir",
            ".git/worktrees/w/commondir",
            "./.taurus/hooks.json",
            // git's own settings beside `~/.gitconfig`, however `~` was read.
            "~/.config/git/config",
            ".CONFIG/Git/config",
        ] {
            let path = resolve(&root, candidate).unwrap();
            assert!(decides_what_runs(&root, &path), "{candidate}");
        }
        for candidate in [
            "src/main.rs",
            ".gitignore",
            ".github/workflows/ci.yml",
            "hooks/pre-commit",
            "config",
            "git/hooks/x",
            ".taurus/notes/a.md",
            ".taurus/skills/x/SKILL.md",
            "permissions.json",
            "sub/hooks.json",
            "git/config",
            ".config/gitx/config",
        ] {
            let path = resolve(&root, candidate).unwrap();
            assert!(!decides_what_runs(&root, &path), "{candidate}");
        }
    }

    #[test]
    fn a_hooks_path_is_read_the_way_people_write_it() {
        let text = "[user]\n\thooksPath = not/this\n\
                    [core \"x\"]\n\thooksPath = nor/this\n\
                    [Core]\n\tHooksPath = .husky/_ # husky\n\
                    [core] hookspath = \"with space\"\n";
        assert_eq!(hooks_path_values(text), [".husky/_", "with space"]);
        assert!(hooks_path_values("[core]\n\thooksPath =\n").is_empty());
    }

    #[test]
    fn a_configured_hooks_folder_decides_what_runs() {
        let ws = workspace();
        let root = ws.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join(".husky/_")).unwrap();
        std::fs::create_dir_all(root.join("tools/githooks")).unwrap();
        std::fs::write(root.join(".git/config"), "[core]\n\thooksPath = .husky/_\n").unwrap();
        std::fs::write(
            root.join(".git/config.worktree"),
            "[core]\n\thooksPath = tools/githooks\n",
        )
        .unwrap();
        // From a folder inside the repository, as a workspace can be opened.
        std::fs::create_dir_all(root.join("packages/app")).unwrap();
        let app = root.join("packages/app");
        for (base, candidate) in [
            (&root, ".husky/_/pre-commit"),
            // husky's `_` runs what's written beside it.
            (&root, ".husky/pre-commit"),
            (&root, ".HUSKY/pre-commit"),
            (&root, "tools/githooks/pre-push"),
            (&app, "../../.husky/pre-commit"),
        ] {
            let path = lexically_normalize(&base.join(candidate));
            assert!(decides_what_runs(base, &path), "{candidate}");
        }
        for candidate in [".huskyx/pre-commit", "tools/x", "src/main.rs"] {
            let path = resolve(&root, candidate).unwrap();
            assert!(!decides_what_runs(&root, &path), "{candidate}");
        }
        // And a command naming one is asked about like `.git/hooks` is.
        assert!(word_names_what_runs(&root, &root, ".husky/pre-commit"));
        assert!(word_names_what_runs(
            &root,
            &root.join(".husky"),
            "pre-commit"
        ));
    }

    #[test]
    fn includes_are_read_the_way_people_write_them() {
        let text = "[include]\n\tpath = shared.gitconfig\n\
                    [includeIf \"gitdir:~/work/\"]\n\tpath = ~/.gitconfig-work ; work\n\
                    [include \"x\"]\n\tpath = not/this\n\
                    [includeif] path = nor/this\n\
                    [core]\n\tpath = nor/this\n\
                    [Include] Path = \"with space\"\n";
        assert_eq!(
            include_paths(text),
            ["shared.gitconfig", "~/.gitconfig-work", "with space"]
        );
    }

    #[test]
    fn a_hooks_path_an_included_file_sets_decides_what_runs() {
        let ws = workspace();
        let root = ws.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("tools/githooks")).unwrap();
        std::fs::create_dir_all(root.join("shared")).unwrap();
        // Relative to the including file, which is `.git/config`.
        std::fs::write(
            root.join(".git/config"),
            "[include]\n\tpath = ../shared/one.gitconfig\n\
             [includeIf \"onbranch:release\"]\n\tpath = ../shared/release.gitconfig\n",
        )
        .unwrap();
        // And on from there: relative to `shared/`, and around a loop.
        std::fs::write(
            root.join("shared/one.gitconfig"),
            "[include]\n\tpath = two.gitconfig\n",
        )
        .unwrap();
        std::fs::write(
            root.join("shared/two.gitconfig"),
            "[core]\n\thooksPath = tools/githooks\n\
             [include]\n\tpath = one.gitconfig\n\tpath = missing-yet.gitconfig\n",
        )
        .unwrap();
        // A condition that's false today still counts.
        std::fs::write(
            root.join("shared/release.gitconfig"),
            "[core]\n\thooksPath = .husky/_\n",
        )
        .unwrap();
        for candidate in [
            "tools/githooks/pre-push",
            ".husky/pre-commit",
            // The included files themselves are settings git reads.
            "shared/one.gitconfig",
            "shared/two.gitconfig",
            "shared/release.gitconfig",
            "shared/missing-yet.gitconfig",
        ] {
            let path = lexically_normalize(&root.join(candidate));
            assert!(decides_what_runs(&root, &path), "{candidate}");
        }
        assert!(!decides_what_runs(&root, &root.join("shared/other.txt")));
        assert!(word_names_what_runs(&root, &root, "shared/two.gitconfig"));
    }

    #[test]
    fn a_hook_managers_file_decides_what_runs() {
        let ws = workspace();
        let root = ws.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("packages/app")).unwrap();
        let app = root.join("packages/app");
        for (base, candidate) in [
            (&root, ".pre-commit-config.yaml"),
            (&root, ".PRE-COMMIT-CONFIG.YAML"),
            (&root, "lefthook.yml"),
            (&root, ".lefthook.toml"),
            (&root, "lefthook-local.yaml"),
            (&root, ".config/lefthook.json"),
            (&root, ".overcommit.yml"),
            // From a folder inside the repository, it's still the top's file.
            (&app, "../../lefthook.yml"),
        ] {
            let path = lexically_normalize(&base.join(candidate));
            assert!(decides_what_runs(base, &path), "{candidate}");
        }
        for candidate in [
            // Only at the top of the working tree is it read.
            "sub/.pre-commit-config.yaml",
            "packages/app/lefthook.yml",
            "lefthook.md",
            "lefthookish.yml",
            ".config/.pre-commit-config.yaml",
        ] {
            let path = lexically_normalize(&root.join(candidate));
            assert!(!decides_what_runs(&root, &path), "{candidate}");
        }
        // And a command naming one is asked about like `.git/hooks` is.
        assert!(word_names_what_runs(&root, &root, "lefthook.yml"));
    }

    #[test]
    fn without_a_repository_a_hook_managers_file_is_ordinary() {
        let ws = workspace();
        let root = ws.path().canonicalize().unwrap();
        let path = lexically_normalize(&root.join(".pre-commit-config.yaml"));
        assert!(!decides_what_runs(&root, &path));
    }

    #[test]
    fn a_hooks_path_of_no_names_protects_nothing_by_prefix() {
        let ws = workspace();
        let root = ws.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        // `/` has no names in it, and nothing should read as "every path".
        std::fs::write(root.join(".git/config"), "[core]\n\thooksPath = /\n").unwrap();
        let path = resolve(&root, "src/main.rs").unwrap();
        assert!(!decides_what_runs(&root, &path));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_judged_by_where_it_leads() {
        let ws = workspace();
        let root = ws.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
        std::fs::create_dir_all(root.join(".taurus")).unwrap();
        std::fs::write(root.join(".taurus/permissions.json"), "{}").unwrap();
        std::os::unix::fs::symlink(root.join(".git/hooks"), root.join("innocent")).unwrap();
        std::os::unix::fs::symlink(root.join(".taurus/permissions.json"), root.join("list"))
            .unwrap();
        for candidate in ["innocent/pre-commit", "list"] {
            let path = resolve(&root, candidate).unwrap();
            assert!(decides_what_runs(&root, &path), "{candidate}");
        }
    }

    #[test]
    fn a_workspace_that_is_the_config_home_still_holds_its_grants() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".taurus");
        std::fs::create_dir_all(root.join("plugins/mine")).unwrap();
        let root = root.canonicalize().unwrap();
        let path = resolve(&root, "permissions.json").unwrap();
        assert!(decides_what_runs(&root, &path));
        // Writing a plugin from inside its own folder is ordinary work.
        let plugin = root.join("plugins/mine");
        let path = resolve(&plugin, "plugin.json").unwrap();
        assert!(!decides_what_runs(&plugin, &path));
    }

    #[test]
    fn a_word_on_a_command_line_is_judged_the_same_way() {
        let ws = workspace();
        let root = ws.path().canonicalize().unwrap();
        let hits = |base: &Path, word: &str| word_names_what_runs(&root, base, word);
        for word in [
            ".git/hooks/y",
            ".GIT/Hooks/y",
            ".taurus/hooks.json",
            "./.taurus/permissions.json",
            "sub/../.git/config",
            "--target-directory=.git/hooks",
            "of=.taurus/mcp.json",
            "-o.git/hooks/x",
            ".g*/hooks/x",
            ".git/*/x",
            ".taurus/h*",
            "~/.gitconfig",
            "$HOME/.git/hooks/x",
        ] {
            assert!(hits(&root, word), "{word}");
        }
        for word in [
            "src/main.rs",
            "*/hooks/x",
            "src/*",
            ".",
            "--all",
            "-la",
            "hooks",
            ".gitignore",
        ] {
            assert!(!hits(&root, word), "{word}");
        }
        // Where the command runs counts.
        let hooks = root.join(".git/hooks");
        assert!(hits(&hooks, "pre-commit"));
        assert!(hits(&hooks, "."));
        assert!(hits(&root.join(".taurus"), "hooks.json"));
        assert!(!hits(&root.join("sub"), "hooks.json"));
    }

    #[cfg(unix)]
    #[test]
    fn a_word_is_judged_through_a_symlink_too() {
        let ws = workspace();
        let root = ws.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
        std::os::unix::fs::symlink(root.join(".git/hooks"), root.join("innocent")).unwrap();
        assert!(word_names_what_runs(&root, &root, "innocent/x"));
    }
}
