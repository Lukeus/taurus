//! The embedding models Taurus runs itself: which one a download means, the
//! download, and what is on disk.
//!
//! Here rather than in either frontend so the app's Download button and
//! `taurus embeddings download` put the same files in the same place and
//! leave the host in the same state afterwards.

use super::*;

use taurus_embed::{EmbedError, Spec};

/// One built-in model, as a list of them shows it.
pub struct BuiltinEmbeddingModel {
    pub spec: &'static Spec,
    /// Every file is on disk at its pinned size.
    pub installed: bool,
    /// Semantic search is set to run this one.
    pub chosen: bool,
}

impl Host {
    /// Every model Taurus can run itself, whether it's downloaded, and
    /// whether search is set to it. Stat calls only, one per file.
    pub async fn builtin_embedding_models(&self) -> Vec<BuiltinEmbeddingModel> {
        let settings = self.settings.read().await;
        let chosen = builtin_model_in(&settings.embedding_provider, &settings.embedding_model)
            .map(str::to_string);
        drop(settings);
        taurus_embed::MODELS
            .iter()
            .map(|spec| BuiltinEmbeddingModel {
                spec,
                installed: self.local_embeddings.files().installed(spec),
                chosen: chosen.as_deref() == Some(spec.id),
            })
            .collect()
    }

    /// The model a download with no name means, or the one named.
    ///
    /// No name means the one search is set to run here, if it is, and the
    /// default otherwise. That's the model Settings › Search offers to
    /// download, so a bare `taurus embeddings download` fetches what the app
    /// would.
    pub async fn builtin_embedding_model(
        &self,
        named: Option<&str>,
    ) -> Result<&'static Spec, EmbedError> {
        let settings = self.settings.read().await;
        let id = choose_builtin_model(
            named,
            &settings.embedding_provider,
            &settings.embedding_model,
        );
        taurus_embed::spec(id).ok_or_else(|| EmbedError::UnknownModel {
            name: id.trim().to_string(),
        })
    }

    /// Downloads `spec`'s files, checks each, and reloads.
    ///
    /// The reload is because `search_code` is registered only once its model
    /// is ready: without it, search set to the model being downloaded would
    /// stay off until the next workspace change.
    pub async fn download_embedding_model(
        &self,
        spec: &'static Spec,
        cancel: &CancellationToken,
        progress: impl Fn(u64, u64),
    ) -> Result<(), EmbedError> {
        info!(model = spec.id, "downloading an embedding model");
        let result = self
            .local_embeddings
            .files()
            .download(spec, cancel, progress)
            .await;
        match &result {
            Ok(()) => {
                info!(model = spec.id, "embedding model downloaded and verified");
                self.reload_local().await;
            }
            Err(EmbedError::Canceled) => {}
            Err(e) => {
                tracing::error!(model = spec.id, error = %e, "embedding model download failed");
            }
        }
        result
    }

    /// Deletes `spec`'s files, and reloads so search set to it goes off and
    /// says why rather than failing at its next query.
    pub async fn delete_embedding_model(&self, spec: &'static Spec) -> Result<(), String> {
        let local = Arc::clone(&self.local_embeddings);
        // A folder removal, which on a slow or network disk can take a while.
        tokio::task::spawn_blocking(move || local.files().delete(spec))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        info!(model = spec.id, "embedding model deleted");
        self.reload_local().await;
        Ok(())
    }

    /// Sets semantic search to run `spec` here. Doesn't reload: the caller
    /// does that when it has a session to reload.
    pub async fn use_builtin_embedding_model(&self, spec: &'static Spec) -> Result<(), String> {
        self.set_embedding_model(spec.id, taurus_embed::PROVIDER_ID)
            .await
    }
}

/// The built-in model search is set to, if it is set to one.
fn builtin_model_in<'a>(provider: &str, model: &'a str) -> Option<&'a str> {
    let model = model.trim();
    (provider.trim() == taurus_embed::PROVIDER_ID && !model.is_empty()).then_some(model)
}

/// See [`Host::builtin_embedding_model`]. Apart so it can be tested without a
/// settings file.
fn choose_builtin_model<'a>(named: Option<&'a str>, provider: &str, model: &'a str) -> &'a str {
    named
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .or_else(|| builtin_model_in(provider, model))
        .unwrap_or(taurus_embed::DEFAULT_MODEL)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUILTIN: &str = taurus_embed::PROVIDER_ID;

    #[test]
    fn a_named_model_wins() {
        assert_eq!(
            choose_builtin_model(Some(" nomic-embed-text-v1.5 "), BUILTIN, "CodeRankEmbed"),
            "nomic-embed-text-v1.5"
        );
    }

    #[test]
    fn no_name_means_the_built_in_model_search_is_set_to() {
        assert_eq!(
            choose_builtin_model(None, BUILTIN, "nomic-embed-text-v1.5"),
            "nomic-embed-text-v1.5"
        );
        assert_eq!(
            choose_builtin_model(Some("  "), BUILTIN, "nomic-embed-text-v1.5"),
            "nomic-embed-text-v1.5"
        );
    }

    #[test]
    fn a_model_on_a_server_is_not_one_to_download() {
        // `nomic-embed-text` on Ollama is a name for that server, not a
        // built-in model, so a bare download fetches the default.
        assert_eq!(
            choose_builtin_model(None, "ollama", "nomic-embed-text"),
            taurus_embed::DEFAULT_MODEL
        );
        assert_eq!(
            choose_builtin_model(None, "", ""),
            taurus_embed::DEFAULT_MODEL
        );
        assert_eq!(
            choose_builtin_model(None, BUILTIN, ""),
            taurus_embed::DEFAULT_MODEL
        );
    }
}
