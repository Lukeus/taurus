//! Memory notes, the notebook, and documents on the canvas.

use super::*;

/// What earlier conversations in this workspace wrote down for the next one.
///
/// Shown for the same reason the standing brief is: this is part of what is in
/// the model's context before a conversation starts, and context the user
/// cannot see is behaviour they cannot explain. Unlike the brief, they can also
/// take a line out of it.
#[tauri::command]
pub async fn list_notes(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<Note>> {
    Ok(state.host.notes().await)
}

/// Every note and sketch somebody has written here, in both scopes.
///
/// Not the same thing as `list_notes` above, and the difference is worth keeping
/// straight: those are the model's, capped and read into the next conversation's
/// prompt. These are the person's, and they are Markdown files in
/// `.taurus/notes/` that get committed with the project.
#[tauri::command]
pub async fn list_pages(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<PageRef>> {
    Ok(state.host.notebook().await)
}

/// The notes and sketches that mention `query`, for the Notes pane's search
/// box, with the line each was found on.
///
/// The list itself still carries no text: this reads the files when asked, and
/// answers with where the words are rather than with the notes.
#[tauri::command]
pub async fn search_pages(
    state: State<'_, Arc<AppState>>,
    query: String,
) -> CmdResult<Vec<PageHit>> {
    Ok(state.host.search_pages(&query).await)
}

/// The sketch editor's library, as `~/.taurus/sketch-library.excalidrawlib`
/// holds it, or `None` before a shape has been added. See
/// `Host::sketch_library`.
#[tauri::command]
pub async fn read_sketch_library(state: State<'_, Arc<AppState>>) -> CmdResult<Option<String>> {
    state.host.sketch_library().await
}

/// Replaces the sketch library. Refused unless it's an Excalidraw library.
#[tauri::command]
pub async fn save_sketch_library(state: State<'_, Arc<AppState>>, text: String) -> CmdResult<()> {
    state.host.save_sketch_library(&text).await
}

/// One note, read off disk.
///
/// Called when a note is opened and again when the pane comes back to it. The
/// list carries no text, for the reason a `show_table` card carries no rows: a
/// remembered copy is confidently wrong the moment anything else writes the
/// file.
#[tauri::command]
pub async fn read_page(
    state: State<'_, Arc<AppState>>,
    scope: Scope,
    kind: PageKind,
    name: String,
) -> CmdResult<Page> {
    state.host.read_page(scope, kind, &name).await
}

/// Writes what the editor holds back to the note.
///
/// `fingerprint` is the one the editor was handed when it read, and the whole of
/// the guarantee — the same one the canvas has, and the same code. A save that
/// does not match what is on disk writes nothing and comes back as
/// `PageSaved::Stale` carrying the other version, which is not an error.
#[tauri::command]
pub async fn save_page(
    state: State<'_, Arc<AppState>>,
    scope: Scope,
    kind: PageKind,
    name: String,
    text: String,
    fingerprint: String,
) -> CmdResult<PageSaved> {
    state
        .host
        .save_page(scope, kind, &name, &text, &fingerprint)
        .await
}

/// Starts a note, refusing a name that is taken or cannot be a filename.
#[tauri::command]
pub async fn create_page(
    state: State<'_, Arc<AppState>>,
    scope: Scope,
    kind: PageKind,
    name: String,
) -> CmdResult<(Page, Vec<PageRef>)> {
    let page = state.host.create_page(scope, kind, &name).await?;
    // With the list it now belongs to, so the pane redraws from one answer
    // rather than asking for the list again — the bargain `forget_page` makes.
    Ok((page, state.host.notebook().await))
}

/// Renames a note, which moves its file: the name *is* the filename. Answers
/// with the list as well, for the reason `create_page` does.
#[tauri::command]
pub async fn rename_page(
    state: State<'_, Arc<AppState>>,
    scope: Scope,
    kind: PageKind,
    name: String,
    to: String,
) -> CmdResult<(Page, Vec<PageRef>)> {
    let page = state.host.rename_page(scope, kind, &name, &to).await?;
    Ok((page, state.host.notebook().await))
}

/// Deletes a note and gives back what is left, so the pane can redraw from the
/// answer rather than asking again.
#[tauri::command]
pub async fn forget_page(
    state: State<'_, Arc<AppState>>,
    scope: Scope,
    kind: PageKind,
    name: String,
) -> CmdResult<Vec<PageRef>> {
    state.host.forget_page(scope, kind, &name).await
}

/// Every file in the workspace, for the file finder.
#[tauri::command]
pub async fn workspace_files(state: State<'_, Arc<AppState>>) -> CmdResult<WorkspaceFiles> {
    state.host.workspace_files().await
}

/// One text file, read for the canvas.
///
/// Called when a document is opened and again whenever it has to be re-read —
/// the model rewrote it, the window came back into focus. Cheap enough to be
/// the answer to both: a file small enough for an editor is one `read`.
///
/// Not the tool's job to supply this, deliberately. See `taurus_host::document`
/// for why a card carries a path and never a copy of the file.
#[tauri::command]
pub async fn open_document(state: State<'_, Arc<AppState>>, path: String) -> CmdResult<Document> {
    state.host.open_document(&path).await
}

/// Writes what the canvas holds back to the file.
///
/// `fingerprint` is the one the editor was handed when it read, and the whole
/// of the guarantee: a save that does not match what is on disk writes nothing
/// and comes back as `Saved::Stale` carrying the other version. That is not an
/// error — see `taurus_host::document`.
#[tauri::command]
pub async fn save_document(
    state: State<'_, Arc<AppState>>,
    path: String,
    text: String,
    fingerprint: String,
) -> CmdResult<Saved> {
    state.host.save_document(&path, &text, &fingerprint).await
}

/// Watches a file the canvas has open, under an id the canvas picked, until
/// [`unwatch_document`] lets go of that id. A change sends
/// `taurus://document-changed` with `path` as given. See `canvas_watch`.
///
/// Never an error to the window. A file that can't be watched is still open,
/// and the canvas still looks again on focus and the rest, as it did before
/// there was a watch to fail.
#[tauri::command]
pub async fn watch_document(
    state: State<'_, Arc<AppState>>,
    id: String,
    path: String,
) -> CmdResult<()> {
    let file = match state.host.document_path(&path).await {
        Ok(file) => file,
        Err(e) => {
            tracing::debug!(%path, error = %e, "not watching a canvas file");
            return Ok(());
        }
    };
    // Off the runtime: starting a watcher and adding a folder to it are system
    // calls, and FSEvents restarts its stream for each folder.
    let held = state.inner().clone();
    let watched = off_runtime(move || Ok(held.canvas_watch.watch(id, path, file))).await?;
    if let Err(e) = watched {
        tracing::info!(error = %e, "not watching a canvas file");
    }
    Ok(())
}

/// Lets go of what [`watch_document`] held under `id`.
#[tauri::command]
pub async fn unwatch_document(state: State<'_, Arc<AppState>>, id: String) -> CmdResult<()> {
    let held = state.inner().clone();
    off_runtime(move || {
        held.canvas_watch.unwatch(&id);
        Ok(())
    })
    .await
}

/// Drops one note and answers with what is left, so the drawer redraws from the
/// file rather than from its own guess about what the file now says.
#[tauri::command]
pub async fn forget_note(state: State<'_, Arc<AppState>>, id: String) -> CmdResult<Vec<Note>> {
    let left = state.host.forget_note(&id).await?;
    // The drawer is handed the remaining notes directly; this is for the count
    // on the rail behind it.
    emit_status(&state).await;
    Ok(left)
}

/// Writes a note of your own, carried into every later conversation here.
/// Answers with every note, newest first, as [`forget_note`] does.
#[tauri::command]
pub async fn add_note(state: State<'_, Arc<AppState>>, text: String) -> CmdResult<Vec<Note>> {
    let notes = state.host.add_note(&text).await?;
    emit_status(&state).await;
    Ok(notes)
}

/// Changes one note's text. Answers with every note, newest first.
#[tauri::command]
pub async fn edit_note(
    state: State<'_, Arc<AppState>>,
    id: String,
    text: String,
) -> CmdResult<Vec<Note>> {
    state.host.edit_note(&id, &text).await
}
