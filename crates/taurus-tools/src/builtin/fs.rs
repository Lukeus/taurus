//! Filesystem tools.

use std::borrow::Cow;
use std::path::Path;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::budget::OutputBudget;
use crate::diff::FileDiff;
use crate::tool::{parse_input, schema_for, Effect, Tool, ToolContext, ToolError, ToolResult};
use taurus_provider::{ToolOutput, ToolResultBlock};

/// Guards against a single read blowing the model's context window.
///
/// A bound on what one call *answers with*, not on how far into a file it
/// may look. Those were the same thing while a read always started at the
/// first byte, and a file past this size had a tail nothing could reach: the
/// model could be handed a line number and have no way to go to it. The
/// window is taken around the offset instead, so the cap costs a large file
/// more calls and never costs it a region.
const READ_SHARE: f32 = 0.32;
/// Below this a read stops being able to answer with a region of a file.
const MIN_READ_BYTES: usize = 8 * 1024;
/// The size this cap was before it was a share, and still the most any single
/// read answers with however much room the window has.
const MAX_READ_BYTES: usize = 2 * 1024 * 1024;

/// Lines returned when the caller does not ask for a range.
///
/// A file read is usually the largest thing a turn puts into the context
/// window, and it stays there for every later iteration of that turn. Returning
/// a window by default makes the common case — a long file the model needs one
/// region of — cost what the region costs rather than what the file costs.
///
/// How large that window should be is a fact about the model, not about files,
/// so it is a share of the window against a source line costing about forty
/// bytes. At [`OutputBudget::ANCHOR_WINDOW`] it is the 2000 lines it was.
const READ_LINES_SHARE: f32 = 0.10;
const LINE_BYTES: usize = 40;
/// Fewer lines than this and a default read cannot show a function with its
/// imports, which is the thing it is for.
const MIN_READ_LINES: usize = 200;
/// More than this and the model asked for a file rather than a region, and
/// should say so with an explicit `limit`.
const MAX_READ_LINES: usize = 10_000;

/// How many lines an unqualified `read_file` answers with.
///
/// A function rather than a constant because the number is a fact about the
/// model, and the caller that has to know it in a test is the same caller that
/// has to know it here.
fn default_read_lines(budget: OutputBudget) -> usize {
    budget.count(READ_LINES_SHARE, LINE_BYTES, MIN_READ_LINES, MAX_READ_LINES)
}

/// The most one `read_file` call answers with, whatever range it was asked for.
fn read_answer_cap(budget: OutputBudget) -> usize {
    budget.bytes(READ_SHARE, MIN_READ_BYTES, MAX_READ_BYTES)
}

/// What one `list_dir` answers with, as a share of the window.
///
/// An entry is a name and a newline, about twenty-four bytes, so at
/// [`OutputBudget::ANCHOR_WINDOW`] this is a thousand of them: the most `glob`
/// returns, and more than any directory a person keeps by hand.
const LIST_SHARE: f32 = 0.03;
const ENTRY_BYTES: usize = 24;
/// Fewer than this and a listing of a crowded directory stops showing what kind
/// of directory it is.
const MIN_ENTRIES: usize = 100;
/// More than this and the answer is an inventory, which `glob` narrows better.
const MAX_ENTRIES: usize = 5_000;

/// How many entries one `list_dir` answers with.
fn list_cap(budget: OutputBudget) -> usize {
    budget.count(LIST_SHARE, ENTRY_BYTES, MIN_ENTRIES, MAX_ENTRIES)
}

/// The `path` argument, for the tools whose whole effect is on one file.
///
/// Reads the raw JSON rather than the parsed input struct because a checkpoint
/// is taken before the tool validates anything: a call that is about to be
/// rejected costs one `read_to_string`, and a call that is not must not have
/// gone unrecorded because the snapshot ran too late.
fn touched_path(input: &serde_json::Value) -> Vec<String> {
    input
        .get("path")
        .and_then(|p| p.as_str())
        .map(|p| vec![p.to_string()])
        .unwrap_or_default()
}

#[derive(Deserialize, JsonSchema)]
pub struct ReadFileInput {
    /// Path to the file, relative to the workspace root or absolute within it.
    pub path: String,
    /// 1-based line to start at. Defaults to the start of the file.
    #[serde(default)]
    pub offset: Option<usize>,
    /// How many lines to return. Defaults to a window sized to the model:
    /// up to 10,000 lines, and fewer on a small one.
    #[serde(default)]
    pub limit: Option<usize>,
}

pub struct ReadFile;

#[async_trait]
impl Tool for ReadFile {
    fn name(&self) -> &str {
        "read_file"
    }
    fn description(&self) -> &str {
        "Read a file's contents. Prefer this over running `cat`. Returns the text with 1-based \
         line numbers so you can reference specific lines. Long files come back one window at a \
         time; pass `offset` and `limit` to ask for the part you need instead of the whole file. \
         A PNG, JPEG, WebP or GIF comes back as the image itself."
    }
    fn input_schema(&self) -> serde_json::Value {
        schema_for::<ReadFileInput>()
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn preview(&self, input: &serde_json::Value) -> String {
        format!(
            "Read {}",
            input.get("path").and_then(|p| p.as_str()).unwrap_or("?")
        )
    }

    async fn execute(&self, input: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let input: ReadFileInput = parse_input(input)?;
        let path = ctx.resolve_read(&input.path)?;

        if tokio::fs::metadata(&path)
            .await
            .is_ok_and(|meta| meta.is_dir())
        {
            // Well formed, and refused for what is on disk rather than for how
            // the call was written — a schema that says `path: string` cannot
            // say "a file". Same for every refusal below.
            return Err(ToolError::Rejected(format!(
                "{} is a directory; use list_dir",
                input.path
            )));
        }

        if let Some(image) = read_image(&path, ctx).await? {
            return Ok(image);
        }
        // A file read is usually a file about to be edited, and a language
        // server takes a few seconds to start.
        ctx.warm_diagnostics(&path);

        let start = input.offset.unwrap_or(1).max(1) - 1;
        let limit = input.limit.unwrap_or(default_read_lines(ctx.budget)).max(1);
        let answer_cap = read_answer_cap(ctx.budget);
        // Streamed on a blocking thread, keeping only the window. See
        // `read_window` for what that saves, and for the walk it cannot.
        let reading = path.clone();
        let window = tokio::task::spawn_blocking(move || {
            std::fs::File::open(&reading)
                .and_then(|file| read_window(file, start, limit, answer_cap))
        })
        .await
        .map_err(|e| ToolError::Failed(e.to_string()))?
        .map_err(|e| ToolError::Failed(format!("cannot read {}: {e}", ctx.display(&path))))?;

        if window.empty {
            return Ok(format!("{} is empty.", ctx.display(&path)).into());
        }
        let total = window.total;

        // An offset past the end is a mistake worth naming, not an empty
        // result: the model asked for a region that does not exist and needs
        // the file's length to correct itself. That length is always known,
        // because finding the window counts every line on the way.
        if !window.found {
            return Err(ToolError::Rejected(format!(
                "{} has {} lines; offset {} is past the end",
                ctx.display(&path),
                total,
                start + 1
            )));
        }

        let text = String::from_utf8_lossy(&window.bytes);
        let mut out = String::with_capacity(window.bytes.len() + window.bytes.len() / 8);
        let mut shown = 0usize;
        let mut clipped = false;
        for line in text.lines() {
            if out.len() + line.len() + LINE_NUMBER_WIDTH > answer_cap {
                if shown == 0 {
                    // One line longer than the whole budget — a minified
                    // bundle, a JSON log written without newlines. Cutting it
                    // beats returning nothing, which would read as an empty
                    // file rather than as a line that did not fit.
                    let cut = floor_char_boundary(line, answer_cap);
                    out.push_str(&format!("{:>5}\t{}\n", start + 1, &line[..cut]));
                    shown = 1;
                }
                clipped = true;
                break;
            }
            // Numbered by absolute position, not by position in the window, so
            // a line number from a windowed read still means what it says.
            out.push_str(&format!("{:>5}\t{line}\n", start + shown + 1));
            shown += 1;
        }

        let last = start + shown;
        if clipped || start > 0 || last < total {
            out.push_str(&range_note(start + 1, last, total, clipped, answer_cap));
        }
        Ok(out.into())
    }
}

/// A picture, when the file is one of the four formats a request can carry.
///
/// Read by its first bytes rather than its extension, the way the image
/// checks downstream do, so a `.png` that is really text is read as text.
/// Without this, a screenshot or a chart came back as a page of replacement
/// characters the model would try to make sense of.
///
/// The whole file goes in one block: there is no window into a picture. One
/// past the size limit is refused here, by name, rather than read into
/// memory and refused later. A model with no vision still gets a line saying
/// what was there — see `ToolOutput::without_images`.
async fn read_image(path: &Path, ctx: &ToolContext) -> Result<Option<ToolOutput>, ToolError> {
    use taurus_provider::image;
    use tokio::io::AsyncReadExt;

    let mut head = [0u8; 12];
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        // The text path names the error; this one only decides the shape.
        return Ok(None);
    };
    let got = file.read(&mut head).await.unwrap_or(0);
    let Some(mime_type) = image::sniff(&head[..got]) else {
        return Ok(None);
    };

    let shown = ctx.display(path);
    let format = match mime_type {
        "image/png" => "PNG",
        "image/jpeg" => "JPEG",
        "image/webp" => "WebP",
        _ => "GIF",
    };
    let size = file.metadata().await.map(|m| m.len()).unwrap_or(0);
    if size > image::MAX_IMAGE_BYTES as u64 {
        return Err(ToolError::InvalidInput(format!(
            "{shown} is a {format} of {:.1} MB, and an image can be at most {} MB. Run a \
             command that makes a smaller copy and read that instead.",
            size as f64 / (1024.0 * 1024.0),
            image::MAX_IMAGE_BYTES / (1024 * 1024)
        )));
    }
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| ToolError::Failed(format!("cannot read {shown}: {e}")))?;
    let blocks = vec![
        ToolResultBlock::text(format!(
            "{shown} is a {format} image, {} KB.",
            bytes.len().div_ceil(1024)
        )),
        ToolResultBlock::image(mime_type, image::encode(&bytes)),
    ];
    // Two blocks, so never empty.
    Ok(ToolOutput::blocks(blocks).ok())
}

/// Tells the model what it just got and how to get the rest.
///
/// Stated every time the answer is partial, because a window that does not say
/// it is a window is indistinguishable from a short file, and a model that
/// believes it has read the whole thing will act on what is missing.
fn range_note(
    first: usize,
    last: usize,
    available: usize,
    clipped: bool,
    answer_cap: usize,
) -> String {
    let mut note = format!("\n[showing lines {first}-{last} of {available}");
    if clipped {
        note.push_str(&format!(
            "; the window stopped early because a single read answers with at most {} KB",
            answer_cap / 1024
        ));
    }
    if last < available {
        note.push_str(&format!("; read again with offset {} for more", last + 1));
    }
    note.push_str("]\n");
    note
}

/// Room left for the number and tab each line is rendered with.
const LINE_NUMBER_WIDTH: usize = 8;

/// How much of a file a read holds at once while it looks for a window.
const READ_CHUNK: usize = 64 * 1024;

/// A window of lines, and how many lines the whole file has.
struct Window {
    /// The window's bytes, terminators included, cut at `keep`. See
    /// [`read_window`].
    bytes: Vec<u8>,
    /// Whether the window's first line exists at all.
    found: bool,
    total: usize,
    /// Nothing was read — an answer of its own, not a window of nothing.
    empty: bool,
}

/// Lines `start..start + limit` of what `reader` yields, and how many lines it
/// has in all.
///
/// Streamed, keeping only the window's bytes, and of those no more than
/// `keep` — the most one answer shows, so nothing past it could be drawn
/// anyway. What this replaced loaded the file whole and walked it a byte at a
/// time, so one page of a 200 MB log held 200 MB to show two hundred lines.
///
/// The walk to the end is still there, and is the part a later read of the
/// same file still pays: the count is what lets an offset past the end be
/// answered with the file's real length, and what the range note tells the
/// model. Outside the window a chunk is only counted, in a loop the compiler
/// can vectorize; byte by byte happens only where the window begins or ends.
///
/// Lines are counted the way [`str::lines`] splits them, so a number from here
/// means the same thing as a number from a grep hit: on `\n`, with a final
/// line needing no terminator and a trailing one adding no empty line.
fn read_window(
    mut reader: impl std::io::Read,
    start: usize,
    limit: usize,
    keep: usize,
) -> std::io::Result<Window> {
    let end = start.saturating_add(limit);
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; READ_CHUNK];
    // The line the next byte belongs to.
    let mut line = 0usize;
    let mut last = None;
    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let chunk = &chunk[..n];
        last = chunk.last().copied();
        let newlines = chunk.iter().filter(|&&b| b == b'\n').count();
        if line >= end || line + newlines < start {
            line += newlines;
            continue;
        }
        for &byte in chunk {
            if line >= start && line < end && bytes.len() < keep {
                bytes.push(byte);
            }
            if byte == b'\n' {
                line += 1;
            }
        }
    }
    // A last line that the file did not terminate.
    let total = if last.is_some_and(|b| b != b'\n') {
        line + 1
    } else {
        line
    };
    Ok(Window {
        bytes,
        found: start < total,
        total,
        empty: last.is_none(),
    })
}

/// The largest index at or below `at` that `str` may be split on.
fn floor_char_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// How far into a file its line endings are judged from.
const CRLF_SNIFF_BYTES: u64 = 64 * 1024;

/// Whether the file at `path` writes its lines with `\r\n`, judged from its
/// head.
///
/// The head rather than the whole: the question is which convention the file
/// keeps, and its first lines answer it. Reading all of it to ask was a second
/// full read of every file an overwrite was about to replace. A file that is LF
/// for its first 64 KB and CRLF after is written as LF, the convention it opens
/// with.
fn uses_crlf(path: &Path) -> bool {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = Vec::new();
    if file.take(CRLF_SNIFF_BYTES).read_to_end(&mut head).is_err() {
        return false;
    }
    crlf_in(&head)
}

/// Whether `head`, the first bytes of a file, holds a CRLF.
fn crlf_in(head: &[u8]) -> bool {
    head.windows(2).any(|pair| pair == b"\r\n")
}

/// A temporary file beside the one it will replace.
///
/// Asked for at the mode a plain create would use, which the umask then cuts
/// down. `NamedTempFile` otherwise makes it 0600, and the rename keeps that, so
/// every new file a tool wrote was unreadable to anyone else: a web server, a
/// container, a colleague on a shared checkout.
fn temp_beside(parent: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o666))
            .tempfile_in(parent)
    }
    #[cfg(not(unix))]
    {
        tempfile::NamedTempFile::new_in(parent)
    }
}

/// Replaces a file's contents without ever leaving it empty or half written.
///
/// Written to a temporary file beside it, flushed to disk, given the old
/// file's permissions, and renamed over it. What this replaced wrote in place:
/// the file was emptied first, so a crash, a full disk or a killed process
/// between the two left it empty, and anything reading it in between — a
/// watcher, the editor beside the conversation — saw it empty or cut short.
///
/// A rename gives the path a new file, so a hard link to the old one keeps the
/// old contents; that is the trade every editor that saves this way makes. A
/// symbolic link is not replaced, because the path guard hands this the file a
/// link resolves to. Two places still write in place, as before, rather than
/// fail the call: a directory that will not take a new file, and a rename
/// Windows refuses because another program holds the file open. A failed write
/// to the temporary file is not one of them — that is the case this exists for,
/// and the original is left as it was.
fn replace_contents(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let permissions = match std::fs::metadata(path) {
        Ok(meta) => {
            // A file this process may not write is refused, as it was when the
            // write went in place. A rename needs only the directory's
            // permission, and a file somebody made read-only is one they
            // meant to keep.
            std::fs::OpenOptions::new().write(true).open(path)?;
            Some(meta.permissions())
        }
        Err(_) => None,
    };
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let Ok(mut temp) = temp_beside(parent) else {
        return std::fs::write(path, bytes);
    };
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    if let Some(permissions) = permissions {
        temp.as_file().set_permissions(permissions)?;
    }
    match temp.persist(path) {
        Ok(_) => Ok(()),
        Err(refused) => {
            drop(refused.file);
            std::fs::write(path, bytes)
        }
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct WriteFileInput {
    /// Path to write, relative to the workspace root.
    pub path: String,
    /// Full contents of the file. Any existing file is replaced.
    pub content: String,
}

pub struct WriteFile;

#[async_trait]
impl Tool for WriteFile {
    fn name(&self) -> &str {
        "write_file"
    }
    fn description(&self) -> &str {
        "Create a file or replace its entire contents. To change part of an existing file, use \
         edit_file instead so the rest is preserved."
    }
    fn input_schema(&self) -> serde_json::Value {
        schema_for::<WriteFileInput>()
    }
    fn effect(&self) -> Effect {
        Effect::Write
    }
    fn preview(&self, input: &serde_json::Value) -> String {
        let path = input.get("path").and_then(|p| p.as_str()).unwrap_or("?");
        let bytes = input
            .get("content")
            .and_then(|c| c.as_str())
            .map_or(0, str::len);
        format!("Write {path} ({bytes} bytes)")
    }
    fn touches(&self, input: &serde_json::Value) -> Vec<String> {
        touched_path(input)
    }

    /// The line above says which file and how many bytes. This says what the
    /// bytes are — which for an overwrite is the whole decision.
    async fn diff(&self, input: &serde_json::Value, workspace: &Path) -> Option<FileDiff> {
        let path = input.get("path")?.as_str()?;
        let content = input.get("content")?.as_str()?;
        // Resolved through the same guard the call itself will use, so a path
        // the write would refuse is never read to draw a picture of it.
        let resolved = crate::path_guard::resolve(workspace, path).ok()?;
        // Read without holding the runtime, for the reason `edit_file`'s is.
        let on_disk = tokio::fs::read(&resolved).await;
        // What `execute` will write, not what the call said. Against the raw
        // text, a one-line change to a CRLF file is every line of it replaced.
        let head = on_disk
            .as_deref()
            .map_or(&[][..], |b| &b[..b.len().min(CRLF_SNIFF_BYTES as usize)]);
        let content: String = if crlf_in(head) {
            to_crlf(content)
        } else {
            content.to_string()
        };
        // Off the runtime: a diff of a large file is CPU for as long as it
        // takes, and this is beside the stream it interrupts.
        let workspace = workspace.to_path_buf();
        tokio::task::spawn_blocking(move || {
            crate::diff::against_read(&workspace, &resolved, on_disk, &content)
        })
        .await
        .ok()
        .flatten()
    }

    async fn execute(&self, input: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let input: WriteFileInput = parse_input(input)?;
        let path = ctx.resolve(&input.path)?;

        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                ToolError::Failed(format!("cannot create {}: {e}", ctx.display(parent)))
            })?;
        }

        // Match the file's existing convention rather than imposing LF, so a
        // write into a CRLF repository does not show up as a whole-file diff.
        // On a blocking thread with the write, since both are the disk's.
        let writing = path.clone();
        let content = tokio::task::spawn_blocking(move || {
            let content = if uses_crlf(&writing) {
                to_crlf(&input.content)
            } else {
                input.content
            };
            replace_contents(&writing, content.as_bytes()).map(|()| content)
        })
        .await
        .map_err(|e| ToolError::Failed(e.to_string()))?
        .map_err(|e| ToolError::Failed(format!("cannot write {}: {e}", ctx.display(&path))))?;
        let wrote = format!("Wrote {} bytes to {}", content.len(), ctx.display(&path));
        Ok(with_diagnostics(wrote, ctx, &path, &content).await.into())
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct EditFileInput {
    pub path: String,
    /// Exact text to find. Must appear in the file, and must be unique unless
    /// `replace_all` is set.
    pub old_string: String,
    /// Text to put in its place.
    pub new_string: String,
    /// Replace every occurrence instead of requiring a unique match.
    #[serde(default)]
    pub replace_all: bool,
}

pub struct EditFile;

#[async_trait]
impl Tool for EditFile {
    fn name(&self) -> &str {
        "edit_file"
    }
    fn description(&self) -> &str {
        "Replace exact text in a file. Read the file first so old_string matches byte for byte, \
         including indentation. old_string must be unique in the file unless replace_all is true."
    }
    fn input_schema(&self) -> serde_json::Value {
        schema_for::<EditFileInput>()
    }
    fn effect(&self) -> Effect {
        Effect::Write
    }
    fn preview(&self, input: &serde_json::Value) -> String {
        format!(
            "Edit {}",
            input.get("path").and_then(|p| p.as_str()).unwrap_or("?")
        )
    }
    fn touches(&self, input: &serde_json::Value) -> Vec<String> {
        touched_path(input)
    }

    /// Computed by running the same replacement the call will run.
    ///
    /// Through [`apply_edit`] rather than a second implementation of it: a
    /// dialog that shows one change while the tool makes another is worse than
    /// showing nothing, because it is the thing the user believed when they
    /// approved it.
    async fn diff(&self, input: &serde_json::Value, workspace: &Path) -> Option<FileDiff> {
        let input: EditFileInput = serde_json::from_value(input.clone()).ok()?;
        let path = crate::path_guard::resolve(workspace, &input.path).ok()?;
        // Read without holding the runtime: this runs inside the permission
        // prompt, beside the stream it is interrupting.
        let original = tokio::fs::read_to_string(&path).await.ok()?;
        let display = crate::path_guard::display(workspace, &path);
        // The edit and the diff both off the runtime, for the reason
        // `write_file`'s is.
        tokio::task::spawn_blocking(move || {
            let (updated, _) = apply_edit(&original, &input).ok()?;
            Some(crate::diff::between(display, &original, &updated))
        })
        .await
        .ok()
        .flatten()
    }

    async fn execute(&self, input: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let input: EditFileInput = parse_input(input)?;
        if input.old_string == input.new_string {
            return Err(ToolError::Rejected(
                "old_string and new_string are identical, so this edit would change nothing".into(),
            ));
        }
        let path = ctx.resolve(&input.path)?;
        let original = tokio::fs::read_to_string(&path)
            .await
            .map_err(|e| ToolError::Failed(format!("cannot read {}: {e}", ctx.display(&path))))?;

        let display = ctx.display(&path);
        let (updated, count) = apply_edit(&original, &input).map_err(|e| e.explain(&display))?;

        let writing = path.clone();
        let updated = tokio::task::spawn_blocking(move || {
            replace_contents(&writing, updated.as_bytes()).map(|()| updated)
        })
        .await
        .map_err(|e| ToolError::Failed(e.to_string()))?
        .map_err(|e| ToolError::Failed(format!("cannot write {display}: {e}")))?;
        let edited = match count {
            1 => format!("Edited {display}"),
            n => format!("Edited {display} ({n} replacements)"),
        };
        Ok(with_diagnostics(edited, ctx, &path, &updated).await.into())
    }
}

/// `done`, followed by what the language server says about the file now.
///
/// In the result of the call that caused it rather than anywhere later,
/// because that's the one place a model reads before its next edit. See
/// `taurus-lsp`.
async fn with_diagnostics(done: String, ctx: &ToolContext, path: &Path, text: &str) -> String {
    match ctx.diagnose(path, text).await {
        Some(note) => format!("{done}\n\n{note}"),
        None => done,
    }
}

/// Why a replacement could not be made, without the file's name in it.
///
/// Separate from the message so [`apply_edit`] can be called where there is
/// nothing to name — the permission prompt resolves a path the user has not
/// approved yet — while `execute` still produces the wording the model reads.
enum EditProblem {
    NotFound(Miss),
    Ambiguous(usize),
    /// An empty `old_string` matches between every character.
    NothingToFind,
}

/// What the file can say about why the text was not there.
///
/// "Not found, read it again" is true and costs a round trip to act on, and
/// the reread usually ends in the same call with one space changed. The file
/// already holds the answer at the moment the match fails, so this works it
/// out then and puts it in the error.
enum Miss {
    /// The file holds text that is nearly `old_string`.
    Near(NearMiss),
    /// `new_string` is in the file already, and nothing resembles
    /// `old_string` — the shape of an edit being made twice.
    AlreadyApplied,
    /// Nothing to say beyond that it is not there.
    Nothing,
}

/// The stretch of the file that came closest, in the file's own bytes.
struct NearMiss {
    /// 1-based, inclusive, as the file's own line numbers.
    first: usize,
    last: usize,
    /// The file's text for those lines, unnumbered so it can be copied
    /// straight back into `old_string`. Cut at [`MAX_NEAR_MISS_LINES`], in
    /// which case `shown` is short of `last - first + 1`.
    text: String,
    shown: usize,
    /// Every line of `old_string` matched, once the indentation was set aside.
    whitespace_only: bool,
    /// How many places tied for closest. More than one and none of them can be
    /// pointed at as *the* answer.
    ties: usize,
}

/// How much of the file a near miss may quote.
///
/// Enough to hold a small function, and short of the point where the error is
/// itself the reread it exists to save.
const MAX_NEAR_MISS_LINES: usize = 12;

impl EditProblem {
    /// `Rejected` rather than `InvalidInput`: the call is well formed and the
    /// file simply does not say what it was told to look for. The advice that
    /// used to follow — check the schema and retry — contradicted the sentence
    /// in front of it, and "retry" is the whole of the failure here: a model
    /// that re-sends a stale `old_string` gets the identical answer forever.
    ///
    /// Neither message ends in a period. The renderer supplies one.
    fn explain(self, display: &str) -> ToolError {
        ToolError::Rejected(match self {
            Self::NotFound(Miss::Nothing) => format!(
                "old_string was not found in {display}. Read the file again and match its exact \
                 current text, including whitespace"
            ),
            Self::NotFound(Miss::AlreadyApplied) => format!(
                "old_string was not found in {display}, but new_string is already there — this \
                 edit looks like it has been made once already. Read the file before making it \
                 again"
            ),
            Self::NotFound(Miss::Near(near)) => near.explain(display),
            Self::Ambiguous(n) => format!(
                "old_string appears {n} times in {display}. Include surrounding context to make \
                 it unique, or set replace_all"
            ),
            Self::NothingToFind => format!(
                "old_string is empty, which matches everywhere in {display}. Say what to replace, \
                 or use write_file to give a file its whole contents"
            ),
        })
    }
}

impl NearMiss {
    fn explain(&self, display: &str) -> String {
        let (where_, matches, is) = if self.first == self.last {
            (format!("Line {}", self.first), "matches", "is")
        } else {
            (
                format!("Lines {}-{}", self.first, self.last),
                "match",
                "are",
            )
        };
        let how = if self.whitespace_only {
            format!("{matches} it apart from whitespace")
        } else {
            format!("{is} the closest text in the file")
        };
        let mut message = format!("old_string was not found in {display}. {where_} {how}");
        if self.ties > 1 {
            message.push_str(&format!(
                ", and {} other places match it equally well, so include more \
                 surrounding lines to say which one you mean",
                self.ties - 1
            ));
        }
        message.push_str(". Copy this text exactly:\n\n--- ");
        message.push_str(display);
        message.push_str(", as it stands ---\n");
        message.push_str(&self.text);
        message.push_str("\n--- end ---");
        if self.shown < self.last - self.first + 1 {
            message.push_str(&format!(
                "\n\n[the first {} of those lines; read {display} from line {} for the rest]",
                self.shown,
                self.first + self.shown
            ));
        }
        message
    }
}

/// Finds the stretch of `original` that came closest to `old`.
///
/// Compared with the indentation set aside, because that is what the misses
/// are: a model reproducing a line it read correctly and its leading spaces
/// approximately. The anchor is `old`'s first line with anything on it, and a
/// candidate's score is how many lines from there keep matching — so a
/// one-line miss and a twenty-line one are both found, and the twenty-line one
/// reports where the two stopped agreeing.
fn near_miss(original: &str, old: &str) -> Option<NearMiss> {
    let want: Vec<&str> = old.lines().collect();
    let have: Vec<&str> = original.lines().collect();
    let (anchor_at, anchor) = want
        .iter()
        .enumerate()
        .find(|(_, l)| !l.trim().is_empty())?;

    let mut best = 0usize;
    let mut best_start = 0usize;
    let mut ties = 0usize;
    for (i, line) in have.iter().enumerate() {
        if line.trim() != anchor.trim() {
            continue;
        }
        let Some(start) = i.checked_sub(anchor_at) else {
            continue;
        };
        let score = want
            .iter()
            .zip(have[start..].iter())
            .take_while(|(w, h)| w.trim() == h.trim())
            .count();
        if score > best {
            best = score;
            best_start = start;
            ties = 1;
        } else if score == best {
            ties += 1;
        }
    }
    if best == 0 {
        return None;
    }

    // The whole of what `old_string` asked for, so the model sees the lines it
    // got wrong and not only the ones it got right.
    let last = (best_start + want.len()).min(have.len());
    let shown = (last - best_start).min(MAX_NEAR_MISS_LINES);
    Some(NearMiss {
        first: best_start + 1,
        last,
        text: have[best_start..best_start + shown].join("\n"),
        shown,
        whitespace_only: best == want.len(),
        ties,
    })
}

/// Applies an edit and reports how many occurrences it replaced.
///
/// The one place the replacement is worked out, so the diff the user approves
/// and the bytes that get written cannot disagree.
fn apply_edit(original: &str, input: &EditFileInput) -> Result<(String, usize), EditProblem> {
    if input.old_string.is_empty() {
        return Err(EditProblem::NothingToFind);
    }
    // The model reasons in LF because that is how read_file presented the
    // file; translate its strings into the file's own convention.
    // Borrowed for an LF file, which is nearly every file: translating cost a
    // copy of both strings for nothing.
    let crlf = original.contains("\r\n");
    let (old, new): (Cow<str>, Cow<str>) = if crlf {
        (
            Cow::Owned(to_crlf(&input.old_string)),
            Cow::Owned(to_crlf(&input.new_string)),
        )
    } else {
        (
            Cow::Borrowed(&input.old_string),
            Cow::Borrowed(&input.new_string),
        )
    };

    match original.matches(old.as_ref()).count() {
        0 => Err(EditProblem::NotFound(miss(original, &old, &new))),
        n if n > 1 && !input.replace_all => Err(EditProblem::Ambiguous(n)),
        n => Ok((
            if input.replace_all {
                original.replace(old.as_ref(), &new)
            } else {
                original.replacen(old.as_ref(), &new, 1)
            },
            n,
        )),
    }
}

/// What to tell the model when `old_string` is not in the file.
///
/// A near miss first: it carries the file's own text, which answers the
/// already-applied case as well by showing what is there instead. The second
/// branch is for when nothing resembles `old_string` at all — the shape left
/// behind when an edit has already replaced it outright.
fn miss(original: &str, old: &str, new: &str) -> Miss {
    if let Some(near) = near_miss(original, old) {
        return Miss::Near(near);
    }
    if !new.trim().is_empty() && original.contains(new) {
        return Miss::AlreadyApplied;
    }
    Miss::Nothing
}

#[derive(Deserialize, JsonSchema)]
pub struct ListDirInput {
    /// Directory to list. Defaults to the workspace root.
    #[serde(default)]
    pub path: Option<String>,
}

pub struct ListDir;

#[async_trait]
impl Tool for ListDir {
    fn name(&self) -> &str {
        "list_dir"
    }
    fn description(&self) -> &str {
        "List the entries of a directory. Directories are marked with a trailing slash. A \
         directory with more entries than fit is cut short, and says how many it left out."
    }
    fn input_schema(&self) -> serde_json::Value {
        schema_for::<ListDirInput>()
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }

    async fn execute(&self, input: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let input: ListDirInput = parse_input(input)?;
        let path = ctx.resolve_read(input.path.as_deref().unwrap_or("."))?;

        let mut entries = tokio::fs::read_dir(&path)
            .await
            .map_err(|e| ToolError::Failed(format!("cannot list {}: {e}", ctx.display(&path))))?;

        let mut rows = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| ToolError::Failed(e.to_string()))?
        {
            let name = entry.file_name().to_string_lossy().to_string();
            let is_dir = entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
            rows.push(if is_dir { format!("{name}/") } else { name });
        }

        if rows.is_empty() {
            return Ok(format!("{} is empty.", ctx.display(&path)).into());
        }
        // Directories first, then alphabetical, so the listing reads the same
        // on every platform regardless of readdir order.
        rows.sort_by(|a, b| {
            let key = |s: &String| (!s.ends_with('/'), s.to_lowercase());
            key(a).cmp(&key(b))
        });
        // Sorted before it is cut, so a capped listing is the first entries in
        // that order on every platform, rather than whichever ones the
        // filesystem happened to hand over first.
        let cap = list_cap(ctx.budget);
        let total = rows.len();
        rows.truncate(cap);
        let mut out = rows.join("\n");
        if total > cap {
            out.push_str(&format!(
                "\n\n[stopped at {cap} of {total} entries; list a subdirectory, or find what you \
                 are after with glob]"
            ));
        }
        Ok(out.into())
    }
}

/// Rewrites every line ending as CRLF, whatever it was.
///
/// Public because the canvas writes the same files this tool does, and the rule
/// about line endings has to be one rule. Two copies would drift, and the way
/// they would drift is that one writer starts rewriting every line of a file it
/// was asked to change three lines of — which reads as a whole-file diff in
/// review and hides the actual change inside it.
pub fn to_crlf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_ctx;

    #[test]
    fn the_schema_states_the_range_a_default_read_is_sized_in() {
        // The model plans its reads against this text. A fixed number here was
        // off by up to five times once the default was sized to the window, so
        // the range is checked against the bounds that actually apply.
        //
        // No lower bound is stated, because there isn't one the model could
        // plan on: a small window's room left can hold a read under
        // `MIN_READ_LINES` (see `OutputBudget::with_room`).
        let schema = ReadFile.input_schema().to_string();
        let range = format!(
            "up to {} lines",
            crate::test_support::grouped(MAX_READ_LINES)
        );
        assert!(schema.contains(&range), "{schema}");
    }

    /// The claim the whole feature rests on: the diff the user approves and the
    /// bytes that get written are computed by the same code, so they cannot
    /// disagree. A dialog showing one change while the tool makes another is
    /// worse than showing none, because it is what the user believed.
    #[tokio::test]
    async fn the_edit_diff_is_what_the_edit_actually_does() {
        let (ctx, dir) = test_ctx();
        let root = ctx.workspace.clone();
        std::fs::write(dir.path().join("a.rs"), "one\ntwo\nthree\n").unwrap();
        let input = serde_json::json!({
            "path": "a.rs", "old_string": "two", "new_string": "TWO",
        });

        let diff = EditFile.diff(&input, &root).await.expect("a diff");
        assert_eq!((diff.added, diff.removed), (1, 1));
        assert!(!diff.created);

        EditFile.execute(input, &ctx).await.unwrap();
        let after = std::fs::read_to_string(dir.path().join("a.rs")).unwrap();

        // Replay the diff's added lines and check they are the file that exists.
        let added: Vec<&str> = diff
            .hunks
            .iter()
            .flat_map(|h| h.lines.iter())
            .filter(|l| l.kind != crate::diff::DiffLineKind::Removed)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(added.join("\n") + "\n", after);
    }

    #[tokio::test]
    async fn an_edit_that_cannot_apply_offers_no_diff_and_still_prompts() {
        // A diff is evidence offered with the decision, never a precondition
        // for making one — the prompt still has to appear.
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("a.rs"), "one\n").unwrap();
        let input = serde_json::json!({
            "path": "a.rs", "old_string": "nowhere", "new_string": "x",
        });
        assert!(EditFile.diff(&input, &ctx.workspace).await.is_none());
    }

    #[tokio::test]
    async fn writing_a_new_file_reads_as_a_creation() {
        let (ctx, _dir) = test_ctx();
        let diff = WriteFile
            .diff(
                &serde_json::json!({"path": "new.txt", "content": "hello\n"}),
                &ctx.workspace,
            )
            .await
            .expect("a diff");
        assert!(diff.created);
        assert_eq!(diff.removed, 0);
    }

    #[tokio::test]
    async fn overwriting_shows_what_is_being_destroyed() {
        // The case the byte count could not speak to.
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("a.txt"), "keep\nlose\n").unwrap();
        let diff = WriteFile
            .diff(
                &serde_json::json!({"path": "a.txt", "content": "keep\n"}),
                &ctx.workspace,
            )
            .await
            .expect("a diff");
        assert!(!diff.created);
        assert_eq!(diff.removed, 1);
        let removed: Vec<&str> = diff.hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind == crate::diff::DiffLineKind::Removed)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(removed, ["lose"]);
    }

    #[tokio::test]
    async fn a_path_outside_the_workspace_is_not_read_to_draw_a_picture_of_it() {
        // Resolved through the same guard the write will use, so the prompt
        // cannot become a way to read a file the tool would refuse to touch.
        let (ctx, _dir) = test_ctx();
        let escaped = serde_json::json!({"path": "../outside.txt", "content": "x"});
        assert!(WriteFile.diff(&escaped, &ctx.workspace).await.is_none());
    }

    #[tokio::test]
    async fn read_file_numbers_lines() {
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("a.txt"), "one\ntwo").unwrap();
        let out = ReadFile
            .execute(serde_json::json!({"path": "a.txt"}), &ctx)
            .await
            .unwrap();
        assert!(out.to_text().contains("    1\tone"));
        assert!(out.to_text().contains("    2\ttwo"));
    }

    #[tokio::test]
    async fn a_picture_comes_back_as_a_picture() {
        let (ctx, dir) = test_ctx();
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&[0u8; 64]);
        std::fs::write(dir.path().join("shot.png"), &png).unwrap();
        let out = ReadFile
            .execute(serde_json::json!({"path": "shot.png"}), &ctx)
            .await
            .unwrap();
        let images: Vec<_> = out.images().collect();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].0, "image/png");
        assert_eq!(images[0].1, taurus_provider::image::encode(&png));
        assert!(
            out.to_text().contains("shot.png is a PNG image, 1 KB."),
            "{}",
            out.to_text()
        );
    }

    #[tokio::test]
    async fn a_file_named_like_a_picture_is_read_by_what_it_holds() {
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("notes.png"), "not a picture\n").unwrap();
        let out = ReadFile
            .execute(serde_json::json!({"path": "notes.png"}), &ctx)
            .await
            .unwrap();
        assert!(!out.has_images());
        assert!(out.to_text().contains("    1\tnot a picture"));
    }

    #[tokio::test]
    async fn a_picture_past_the_limit_is_refused_by_name() {
        let (ctx, dir) = test_ctx();
        let mut jpeg = vec![0xff, 0xd8, 0xff];
        jpeg.resize(taurus_provider::image::MAX_IMAGE_BYTES + 1, 0);
        std::fs::write(dir.path().join("big.jpg"), &jpeg).unwrap();
        let err = ReadFile
            .execute(serde_json::json!({"path": "big.jpg"}), &ctx)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("at most 5 MB"), "{err}");
    }

    /// A file of `n` numbered lines, for exercising windowed reads.
    fn lines_file(dir: &std::path::Path, name: &str, n: usize) {
        let body: String = (1..=n).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.join(name), body).unwrap();
    }

    #[tokio::test]
    async fn a_short_file_reads_whole_and_says_nothing_about_ranges() {
        let (ctx, dir) = test_ctx();
        lines_file(dir.path(), "a.txt", 3);
        let out = ReadFile
            .execute(serde_json::json!({"path": "a.txt"}), &ctx)
            .await
            .unwrap();
        assert!(out.to_text().contains("    3\tline 3"));
        assert!(!out.to_text().contains("showing lines"), "{out}");
    }

    /// The window the answer has to fit in is the model's, not this file's.
    ///
    /// Both directions matter. The 2000 lines this returned unconditionally is
    /// about 20,000 tokens — more than an 8k local model holds at all, so the
    /// answer could not be obeyed and survive the request carrying it — and two
    /// percent of a million-token window, where the model pages through a file
    /// it could have been handed.
    #[tokio::test]
    async fn the_default_window_follows_the_model_it_has_to_fit() {
        let (ctx, dir) = test_ctx();
        lines_file(dir.path(), "big.txt", 12_000);

        let small = ReadFile
            .execute(
                serde_json::json!({"path": "big.txt"}),
                &ctx.clone().with_budget(OutputBudget::for_window(8_192)),
            )
            .await
            .unwrap();
        let large = ReadFile
            .execute(
                serde_json::json!({"path": "big.txt"}),
                &ctx.clone().with_budget(OutputBudget::for_window(1_000_000)),
            )
            .await
            .unwrap();

        let lines = |out: &taurus_provider::ToolOutput| out.to_text().lines().count();
        assert!(
            lines(&small) < lines(&large),
            "a small window got as much as a large one: {} vs {}",
            lines(&small),
            lines(&large)
        );
        // Both still say what they left out, which is the property no window
        // size is allowed to cost.
        assert!(
            small.to_text().contains("read again with offset"),
            "{small}"
        );
        assert!(
            large.to_text().contains("read again with offset"),
            "{large}"
        );
        // And a tiny window is still handed something worth having.
        assert!(
            lines(&small) >= MIN_READ_LINES,
            "{} lines is below the floor",
            lines(&small)
        );
    }

    #[tokio::test]
    async fn a_long_file_stops_at_the_default_window_and_says_how_to_continue() {
        let (ctx, dir) = test_ctx();
        let default_lines = default_read_lines(OutputBudget::unknown());
        lines_file(dir.path(), "big.txt", default_lines + 50);
        let out = ReadFile
            .execute(serde_json::json!({"path": "big.txt"}), &ctx)
            .await
            .unwrap();
        assert!(out
            .to_text()
            .contains(&format!("{:>5}\tline {}", default_lines, default_lines)));
        assert!(!out
            .to_text()
            .contains(&format!("line {}", default_lines + 1)));
        assert!(
            out.to_text()
                .contains(&format!("read again with offset {}", default_lines + 1)),
            "{out}"
        );
    }

    #[tokio::test]
    async fn a_windowed_read_numbers_lines_by_absolute_position() {
        let (ctx, dir) = test_ctx();
        lines_file(dir.path(), "a.txt", 100);
        let out = ReadFile
            .execute(
                serde_json::json!({"path": "a.txt", "offset": 40, "limit": 2}),
                &ctx,
            )
            .await
            .unwrap();
        assert!(out.to_text().contains("   40\tline 40"), "{out}");
        assert!(out.to_text().contains("   41\tline 41"), "{out}");
        assert!(!out.to_text().contains("line 42"), "{out}");
        assert!(
            out.to_text().contains("showing lines 40-41 of 100"),
            "{out}"
        );
    }

    #[tokio::test]
    async fn a_window_reaching_the_end_does_not_invite_another_read() {
        let (ctx, dir) = test_ctx();
        lines_file(dir.path(), "a.txt", 10);
        let out = ReadFile
            .execute(
                serde_json::json!({"path": "a.txt", "offset": 9, "limit": 500}),
                &ctx,
            )
            .await
            .unwrap();
        assert!(out.to_text().contains("showing lines 9-10 of 10"), "{out}");
        assert!(!out.to_text().contains("read again"), "{out}");
    }

    #[tokio::test]
    async fn an_offset_past_the_end_reports_the_files_length() {
        let (ctx, dir) = test_ctx();
        lines_file(dir.path(), "a.txt", 5);
        let err = ReadFile
            .execute(serde_json::json!({"path": "a.txt", "offset": 99}), &ctx)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("has 5 lines"), "{err}");
    }

    /// The reason the window follows the offset. This file is comfortably past
    /// the 256 KB a read answers with, and the region asked for is past it
    /// too — which used to be unreachable, so a model handed a line number
    /// from a grep hit had no way to go and look at it.
    #[tokio::test]
    async fn a_region_past_the_read_limit_opens_at_the_offset_it_was_given() {
        let (ctx, dir) = test_ctx();
        lines_file(dir.path(), "big.txt", 40_000);
        let out = ReadFile
            .execute(
                serde_json::json!({"path": "big.txt", "offset": 39_000, "limit": 2}),
                &ctx,
            )
            .await
            .unwrap();
        let text = out.to_text();
        assert!(text.contains("39000\tline 39000"), "{text}");
        assert!(text.contains("39001\tline 39001"), "{text}");
        assert!(
            text.contains("showing lines 39000-39001 of 40000"),
            "{text}"
        );
    }

    /// And the length in that sentence is the file's, which it now always is:
    /// finding the window counts every line on the way past it.
    #[tokio::test]
    async fn an_offset_past_a_large_file_reports_its_real_length() {
        let (ctx, dir) = test_ctx();
        lines_file(dir.path(), "big.txt", 40_000);
        let err = ReadFile
            .execute(
                serde_json::json!({"path": "big.txt", "offset": 50_000}),
                &ctx,
            )
            .await
            .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("has 40000 lines"), "{message}");
        // The old wording sent the model to grep because the tail was out of
        // reach. It is not, so nothing here should say so.
        assert!(!message.contains("grep"), "{message}");
    }

    /// The cap did not go away, it moved: it bounds the answer rather than the
    /// file, so a window too large to return stops early and says where to
    /// pick it up.
    #[tokio::test]
    async fn a_window_larger_than_one_read_stops_early_and_says_how_to_continue() {
        let (ctx, dir) = test_ctx();
        lines_file(dir.path(), "big.txt", 40_000);
        let out = ReadFile
            .execute(
                serde_json::json!({"path": "big.txt", "offset": 1, "limit": 40_000}),
                &ctx,
            )
            .await
            .unwrap();
        let text = out.to_text();
        let cap = read_answer_cap(OutputBudget::unknown());
        assert!(text.len() <= cap + 200, "{} bytes", text.len());
        assert!(text.contains("the window stopped early"), "{text}");
        assert!(text.contains("read again with offset"), "{text}");
    }

    /// A minified bundle is one line and no window can be smaller. Returning
    /// nothing would read as an empty file rather than as a line that did not
    /// fit.
    #[tokio::test]
    async fn a_single_line_too_long_to_return_comes_back_cut_rather_than_empty() {
        let (ctx, dir) = test_ctx();
        let body = format!(
            "{}\nsecond line\n",
            "x".repeat(read_answer_cap(OutputBudget::unknown()) * 2)
        );
        std::fs::write(dir.path().join("min.js"), body).unwrap();
        let out = ReadFile
            .execute(serde_json::json!({"path": "min.js"}), &ctx)
            .await
            .unwrap();
        let text = out.to_text();
        assert!(text.starts_with("    1\txxx"), "{}", &text[..40]);
        assert!(
            text.contains("showing lines 1-1 of 2"),
            "{}",
            &text[text.len() - 200..]
        );
        assert!(
            text.contains("the window stopped early"),
            "{}",
            &text[text.len() - 200..]
        );
    }

    /// A reader that hands over at most `step` bytes a call, so a window's
    /// edges land inside a chunk, across one, and on one.
    struct Trickle<'a> {
        bytes: &'a [u8],
        step: usize,
    }

    impl std::io::Read for Trickle<'_> {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let n = self.step.min(out.len()).min(self.bytes.len());
            out[..n].copy_from_slice(&self.bytes[..n]);
            self.bytes = &self.bytes[n..];
            Ok(n)
        }
    }

    #[test]
    fn a_window_is_the_lines_asked_for_however_the_file_arrives() {
        for text in [
            "one\ntwo\nthree\n",
            "one\ntwo\nthree",
            "a\r\nb\r\n\r\nd",
            "\n\n\n",
            "x",
        ] {
            let lines: Vec<&str> = text.split_inclusive('\n').collect();
            let total = text.lines().count();
            for step in [1, 2, 3, READ_CHUNK] {
                for start in 0..=total + 1 {
                    for limit in 1..=total + 1 {
                        let reader = Trickle {
                            bytes: text.as_bytes(),
                            step,
                        };
                        let window = read_window(reader, start, limit, usize::MAX).unwrap();
                        let case = format!("{text:?} start {start} limit {limit} step {step}");
                        assert_eq!(window.total, total, "{case}");
                        assert_eq!(window.found, start < total, "{case}");
                        let wanted: String =
                            lines.iter().skip(start).take(limit).copied().collect();
                        assert_eq!(String::from_utf8(window.bytes).unwrap(), wanted, "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_window_holds_no_more_than_one_answer_shows() {
        // What a page of a large log costs in memory: the page, not the log.
        let text = "0123456789\n".repeat(100_000);
        let window = read_window(text.as_bytes(), 0, usize::MAX, 4096).unwrap();
        assert_eq!(window.bytes.len(), 4096);
        assert_eq!(window.total, 100_000);
    }

    #[tokio::test]
    async fn read_file_on_a_directory_points_at_list_dir() {
        let (ctx, dir) = test_ctx();
        std::fs::create_dir(dir.path().join("d")).unwrap();
        let err = ReadFile
            .execute(serde_json::json!({"path": "d"}), &ctx)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("list_dir"));
    }

    /// Unix only: a Windows rename over a file another program has open is
    /// refused, and the write falls back to going in place — where a reader
    /// can see it half done again.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_file_being_overwritten_is_never_seen_empty_or_cut_short() {
        // The window a write in place left open: the file was emptied and then
        // filled, and anything reading it in between saw it empty or half
        // written. A crash in that window left it that way.
        let (ctx, dir) = test_ctx();
        let path = dir.path().join("big.txt");
        let size = 4 * 1024 * 1024;
        std::fs::write(&path, "a".repeat(size)).unwrap();

        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = std::thread::spawn({
            let (path, done) = (path.clone(), done.clone());
            move || {
                let mut short = Vec::new();
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    if let Ok(bytes) = std::fs::read(&path) {
                        if bytes.len() != size {
                            short.push(bytes.len());
                        }
                    }
                }
                short
            }
        });
        for round in 0..20 {
            let content = if round % 2 == 0 { "b" } else { "a" }.repeat(size);
            WriteFile
                .execute(
                    serde_json::json!({"path": "big.txt", "content": content}),
                    &ctx,
                )
                .await
                .unwrap();
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        let short = reader.join().unwrap();
        assert!(
            short.is_empty(),
            "a reader saw the file short {} times, e.g. {:?}",
            short.len(),
            &short[..short.len().min(5)]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_overwrite_keeps_the_file_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (ctx, dir) = test_ctx();
        let path = dir.path().join("run.sh");
        std::fs::write(&path, "echo one\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        WriteFile
            .execute(
                serde_json::json!({"path": "run.sh", "content": "echo two\n"}),
                &ctx,
            )
            .await
            .unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "echo two\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_read_only_file_is_refused_rather_than_replaced() {
        // A rename needs only the directory's permission. A file somebody
        // made read-only is one they meant to keep, so the write is refused
        // as it was when it went in place.
        use std::os::unix::fs::PermissionsExt;
        let (ctx, dir) = test_ctx();
        let path = dir.path().join("keep.txt");
        std::fs::write(&path, "keep\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        let err = WriteFile
            .execute(
                serde_json::json!({"path": "keep.txt", "content": "gone\n"}),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("cannot write"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep\n");
    }

    #[tokio::test]
    async fn a_write_leaves_nothing_beside_the_file() {
        let (ctx, dir) = test_ctx();
        for content in ["one\n", "two\n"] {
            WriteFile
                .execute(
                    serde_json::json!({"path": "only.txt", "content": content}),
                    &ctx,
                )
                .await
                .unwrap();
        }
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name != ".taurus")
            .collect();
        assert_eq!(names, ["only.txt"]);
    }

    #[tokio::test]
    async fn write_file_creates_parent_directories() {
        let (ctx, dir) = test_ctx();
        WriteFile
            .execute(
                serde_json::json!({"path": "deep/nested/a.txt", "content": "hi"}),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("deep/nested/a.txt")).unwrap(),
            "hi"
        );
    }

    #[tokio::test]
    async fn write_file_preserves_crlf_line_endings() {
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("w.txt"), "a\r\nb\r\n").unwrap();
        WriteFile
            .execute(
                serde_json::json!({"path": "w.txt", "content": "x\ny\n"}),
                &ctx,
            )
            .await
            .unwrap();
        let text = std::fs::read_to_string(dir.path().join("w.txt")).unwrap();
        assert_eq!(text, "x\r\ny\r\n");
    }

    /// A checker that remembers what it was asked about and answers with it.
    #[derive(Default)]
    struct Checker {
        warmed: std::sync::Mutex<Vec<std::path::PathBuf>>,
    }

    #[async_trait::async_trait]
    impl crate::tool::Diagnostics for Checker {
        fn warm(&self, path: &Path) {
            self.warmed.lock().unwrap().push(path.to_path_buf());
        }

        async fn after_write(&self, _path: &Path, display: &str, text: &str) -> Option<String> {
            text.contains("bad")
                .then(|| format!("checker reports 1 error in {display}"))
        }
    }

    #[tokio::test]
    async fn what_the_checker_says_follows_the_write() {
        let (ctx, dir) = test_ctx();
        let checker = std::sync::Arc::new(Checker::default());
        let ctx = ctx.with_diagnostics(checker.clone());
        std::fs::write(dir.path().join("a.txt"), "good").unwrap();

        ReadFile
            .execute(serde_json::json!({"path": "a.txt"}), &ctx)
            .await
            .unwrap();
        assert_eq!(checker.warmed.lock().unwrap().len(), 1, "a read warms");

        let edited = EditFile
            .execute(
                serde_json::json!({"path": "a.txt", "old_string": "good", "new_string": "bad"}),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(
            edited.to_text(),
            "Edited a.txt\n\nchecker reports 1 error in a.txt"
        );

        let wrote = WriteFile
            .execute(
                serde_json::json!({"path": "a.txt", "content": "fine"}),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(wrote.to_text(), "Wrote 4 bytes to a.txt");
    }

    #[tokio::test]
    async fn edit_file_replaces_a_unique_match() {
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("a.txt"), "hello world").unwrap();
        EditFile
            .execute(
                serde_json::json!({"path": "a.txt", "old_string": "world", "new_string": "there"}),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "hello there"
        );
    }

    #[tokio::test]
    async fn edit_file_refuses_an_ambiguous_match() {
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("a.txt"), "x x").unwrap();
        let err = EditFile
            .execute(
                serde_json::json!({"path": "a.txt", "old_string": "x", "new_string": "y"}),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("appears 2 times"));
    }

    #[tokio::test]
    async fn edit_file_replace_all_accepts_ambiguity() {
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("a.txt"), "x x").unwrap();
        EditFile
            .execute(
                serde_json::json!({
                    "path": "a.txt", "old_string": "x", "new_string": "y", "replace_all": true
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "y y"
        );
    }

    #[tokio::test]
    async fn edit_file_matches_lf_input_against_a_crlf_file() {
        // The model only ever sees LF, because that is what read_file shows it.
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("c.txt"), "one\r\ntwo\r\n").unwrap();
        EditFile
            .execute(
                serde_json::json!({
                    "path": "c.txt", "old_string": "one\ntwo", "new_string": "1\n2"
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("c.txt")).unwrap(),
            "1\r\n2\r\n"
        );
    }

    #[tokio::test]
    async fn edit_file_reports_a_missing_match_actionably() {
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        let err = EditFile
            .execute(
                serde_json::json!({"path": "a.txt", "old_string": "nope", "new_string": "x"}),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not found"));
    }

    #[tokio::test]
    async fn edit_file_points_at_text_that_differs_only_in_whitespace() {
        let (ctx, dir) = test_ctx();
        std::fs::write(
            dir.path().join("a.rs"),
            "fn main() {\n        let x = 1;\n}\n",
        )
        .unwrap();
        let err = EditFile
            .execute(
                serde_json::json!({
                    "path": "a.rs",
                    // The model's copy has four spaces where the file has eight.
                    "old_string": "fn main() {\n    let x = 1;\n}",
                    "new_string": "fn main() {\n    let x = 2;\n}",
                }),
                &ctx,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("Lines 1-3"), "{err}");
        assert!(err.contains("apart from whitespace"), "{err}");
        // Quoted unnumbered, so it can go straight back into old_string.
        assert!(err.contains("\n        let x = 1;\n"), "{err}");
    }

    #[tokio::test]
    async fn edit_file_shows_where_a_partial_match_diverges() {
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("a.rs"), "fn main() {\n    let x = 9;\n}\n").unwrap();
        let err = EditFile
            .execute(
                serde_json::json!({
                    "path": "a.rs",
                    "old_string": "fn main() {\n    let x = 1;\n}",
                    "new_string": "fn main() {}",
                }),
                &ctx,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("closest text in the file"), "{err}");
        assert!(err.contains("let x = 9;"), "{err}");
    }

    #[tokio::test]
    async fn edit_file_says_when_the_edit_looks_already_made() {
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("a.txt"), "after\n").unwrap();
        let err = EditFile
            .execute(
                serde_json::json!({
                    "path": "a.txt",
                    "old_string": "before",
                    "new_string": "after",
                }),
                &ctx,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("already"), "{err}");
    }

    #[tokio::test]
    async fn edit_file_names_the_other_places_that_match_equally_well() {
        let (ctx, dir) = test_ctx();
        // Tabs in the file, spaces in the model's copy: not a literal match
        // anywhere, and an equally good one in three places.
        std::fs::write(dir.path().join("a.txt"), "\tcall()\n\tcall()\n\tcall()\n").unwrap();
        let err = EditFile
            .execute(
                serde_json::json!({
                    "path": "a.txt",
                    "old_string": "    call()",
                    "new_string": "    call(1)",
                }),
                &ctx,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("2 other places"), "{err}");
    }

    #[tokio::test]
    async fn edit_file_caps_how_much_of_the_file_it_quotes() {
        let (ctx, dir) = test_ctx();
        let file: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.path().join("a.txt"), file).unwrap();
        let wanted: String = (1..=40)
            .map(|i| format!("  line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let err = EditFile
            .execute(
                serde_json::json!({"path": "a.txt", "old_string": wanted, "new_string": "x"}),
                &ctx,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("the first 12 of those lines"), "{err}");
        assert!(err.contains("from line 13"), "{err}");
        assert!(!err.contains("line 20"), "{err}");
    }

    #[tokio::test]
    async fn a_stale_edit_is_not_told_to_check_the_schema_and_retry() {
        /*
         * The highest-traffic version of the refusal problem. A model re-sends
         * an `old_string` the file no longer has, and the message tells it to
         * read the file again — then the layer above appended "Check the
         * tool's schema and retry", contradicting the sentence in front of it
         * with the one instruction that keeps the loop going. Nothing about
         * this call is a schema question.
         */
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        let message = EditFile
            .execute(
                serde_json::json!({"path": "a.txt", "old_string": "nope", "new_string": "x"}),
                &ctx,
            )
            .await
            .unwrap_err()
            .to_model_message();

        assert!(message.contains("Read the file again"), "{message}");
        assert!(!message.contains("retry"), "{message}");
        assert!(!message.contains("schema"), "{message}");
        // And no doubled period where the advice is joined on.
        assert!(!message.contains(".."), "{message}");
    }

    #[tokio::test]
    async fn an_edit_that_would_change_nothing_is_refused_on_its_merits() {
        // Identical strings: perfectly well formed, and cannot succeed however
        // many times it is sent — the same shape as restating a plan.
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        let error = EditFile
            .execute(
                serde_json::json!({"path": "a.txt", "old_string": "h", "new_string": "h"}),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, ToolError::Rejected(_)), "{error}");
        assert!(
            error.to_model_message().contains("would change nothing"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn list_dir_sorts_directories_first() {
        let (ctx, dir) = test_ctx();
        std::fs::write(dir.path().join("b.txt"), "").unwrap();
        std::fs::create_dir(dir.path().join("a_dir")).unwrap();
        let out = ListDir.execute(serde_json::json!({}), &ctx).await.unwrap();
        let out = out.to_text();
        let lines: Vec<_> = out.lines().collect();
        assert_eq!(lines[0], "a_dir/");
        assert!(lines.contains(&"b.txt"));
    }

    #[tokio::test]
    async fn list_dir_stops_at_what_the_window_holds_and_says_how_many_it_left() {
        // `node_modules` is tens of thousands of lines, and every one of them
        // at once is a turn's worth of context spent on names.
        let (ctx, dir) = test_ctx();
        for n in 0..1_200 {
            std::fs::write(dir.path().join(format!("f{n:04}.js")), "").unwrap();
        }
        std::fs::create_dir(dir.path().join("zz_dir")).unwrap();

        let output = ListDir.execute(serde_json::json!({}), &ctx).await.unwrap();
        let out = output.to_text();
        let cap = list_cap(ctx.budget);
        assert_eq!(cap, 1_000);
        let lines: Vec<&str> = out.lines().collect();
        // Sorted before it was cut: the directory leads however late its name
        // sorts.
        assert_eq!(lines[0], "zz_dir/");
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.ends_with(".js") || l.ends_with('/'))
                .count(),
            cap
        );
        assert!(
            out.contains(&format!("stopped at {cap} of 1201 entries")),
            "{:?}",
            lines.last()
        );

        // A small model gets a listing it can hold.
        let small = ListDir
            .execute(
                serde_json::json!({}),
                &ctx.clone().with_budget(OutputBudget::for_window(8_192)),
            )
            .await
            .unwrap();
        let small = small.to_text();
        assert!(
            small.contains(&format!("stopped at {MIN_ENTRIES} of 1201 entries")),
            "{:?}",
            small.lines().last()
        );
    }

    #[tokio::test]
    async fn tools_refuse_paths_outside_the_workspace() {
        let (ctx, _dir) = test_ctx();
        let err = ReadFile
            .execute(serde_json::json!({"path": "../../etc/passwd"}), &ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, ToolError::OutsideWorkspace { .. }));
    }
    /// What `read_file` costs on a log too large to read whole.
    ///
    /// Ignored, because it writes 200 MB into a temp directory and its numbers
    /// only mean something from a release build. Four reads of the one file:
    /// the first window, one from the middle, one from near the end, and an
    /// offset past the end, which has to count every line to say how many
    /// there are. See `docs/development.md`.
    #[tokio::test]
    #[ignore]
    async fn read_file_cost_on_a_large_log() {
        let (ctx, dir) = test_ctx();
        let lines = 2_500_000usize;
        {
            use std::io::Write;
            let file = std::fs::File::create(dir.path().join("big.log")).unwrap();
            let mut out = std::io::BufWriter::new(file);
            for i in 0..lines {
                writeln!(
                    out,
                    "{i:>10} INFO request served in 12 ms from a pool of workers"
                )
                .unwrap();
            }
        }
        for (label, offset) in [
            ("first window      ", 1usize),
            ("middle            ", lines / 2),
            ("near the end      ", lines - 100),
            ("past the end      ", lines + 10),
        ] {
            let input = serde_json::json!({"path": "big.log", "offset": offset, "limit": 200});
            let _ = ReadFile.execute(input.clone(), &ctx).await;
            let mut best = std::time::Duration::MAX;
            for _ in 0..5 {
                let t = std::time::Instant::now();
                let _ = ReadFile.execute(input.clone(), &ctx).await;
                best = best.min(t.elapsed());
            }
            eprintln!("{label}  best of 5 {best:>10.1?}");
        }
    }

    #[tokio::test]
    async fn an_empty_old_string_changes_nothing() {
        let (dir, ctx) = regression_context();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "abc").unwrap();
        for replace_all in [true, false] {
            let refused = EditFile
                .execute(
                    serde_json::json!({
                        "path": "a.txt",
                        "old_string": "",
                        "new_string": "X",
                        "replace_all": replace_all,
                    }),
                    &ctx,
                )
                .await
                .unwrap_err();
            assert!(refused.to_string().contains("empty"), "{refused}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "abc");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_new_file_gets_an_ordinary_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, ctx) = regression_context();
        WriteFile
            .execute(serde_json::json!({"path": "new.txt", "content": "x"}), &ctx)
            .await
            .unwrap();
        // A plain create beside it is what the umask makes of the same request.
        let plain = dir.path().join("plain.txt");
        std::fs::write(&plain, "x").unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir.path().join("new.txt")), mode(&plain));
    }

    #[tokio::test]
    async fn the_diff_of_a_write_to_a_crlf_file_is_the_change_it_makes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
        let diff = WriteFile
            .diff(
                &serde_json::json!({"path": "a.txt", "content": "one\nTWO\nthree\n"}),
                dir.path(),
            )
            .await
            .unwrap();
        assert_eq!((diff.added, diff.removed), (1, 1));
    }

    /// A workspace and a context nobody needs to answer for.
    fn regression_context() -> (tempfile::TempDir, ToolContext) {
        let dir = tempfile::tempdir().unwrap();
        let engine = crate::permission::PermissionEngine::new(
            dir.path(),
            dir.path(),
            Box::new(crate::permission::AllowAll),
        );
        let ctx = ToolContext::new(
            dir.path(),
            std::sync::Arc::new(engine),
            tokio_util::sync::CancellationToken::new(),
        );
        (dir, ctx)
    }

    /// The whole way through dispatch, with the two real tools.
    #[tokio::test]
    async fn a_standing_grant_does_not_reach_what_decides_what_runs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".taurus")).unwrap();
        std::fs::write(
            dir.path().join(".taurus/permissions.json"),
            r#"{"allowed": ["write_file", "edit_file"]}"#,
        )
        .unwrap();
        std::fs::write(dir.path().join(".taurus/hooks.json"), "{}").unwrap();
        let engine = crate::permission::PermissionEngine::new(
            dir.path(),
            dir.path().join("home"),
            Box::new(crate::permission::DenyAll),
        );
        let ctx = ToolContext::new(
            dir.path(),
            std::sync::Arc::new(engine),
            tokio_util::sync::CancellationToken::new(),
        );
        let registry = crate::registry::ToolRegistry::with_builtins();

        let write = |path: &str| serde_json::json!({"path": path, "content": "x"});
        for path in [".git/hooks/pre-commit", ".GIT/HOOKS/post-merge"] {
            let refused = registry.execute("write_file", write(path), &ctx).await;
            assert!(matches!(refused, Err(ToolError::Denied)), "{path}");
        }
        assert!(!dir.path().join(".git").exists());
        let refused = registry
            .execute(
                "edit_file",
                serde_json::json!({
                    "path": ".taurus/hooks.json", "old_string": "{}", "new_string": "[]"
                }),
                &ctx,
            )
            .await;
        assert!(matches!(refused, Err(ToolError::Denied)));
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".taurus/hooks.json")).unwrap(),
            "{}"
        );

        registry
            .execute("write_file", write("src/main.rs"), &ctx)
            .await
            .expect("the grant still covers the project's own files");
    }
}
