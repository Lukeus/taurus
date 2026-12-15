//! Model backends: building them, their keys, and which model a session is on.

use super::*;

impl Host {
    /// The provider configured under `id`, built on first use and kept.
    ///
    /// Kept rather than built per call, because building one reads its API key
    /// and that is a call into the OS credential store — see [`Self::built`].
    /// An edited base URL or a new key still takes effect without a restart:
    /// everything that changes either forgets what was built from the old one.
    pub async fn provider(&self, id: &str) -> Result<Arc<dyn Provider>, String> {
        let generation = {
            let built = self.built();
            if let Some(provider) = built.providers.get(id) {
                return Ok(provider.clone());
            }
            built.generation
        };

        let config = self
            .provider_config(id)
            .await
            .ok_or_else(|| format!("no provider configured with id '{id}'"))?;
        build_and_keep(&self.built, generation, config).await
    }

    /// [`Self::provider`], for the start of a turn: config edited by hand since
    /// the last one is read first, so a `providers.json` changed in an editor
    /// (the canvas among them) reaches the very message sent after it.
    ///
    /// Only where a turn begins. [`Self::provider`] is also called from inside
    /// one, for a sub-agent's model route, and a reload there would change what
    /// a running turn started with.
    pub async fn provider_for_turn(&self, id: &str) -> Result<Arc<dyn Provider>, String> {
        self.refresh_for_turn().await;
        self.provider(id).await
    }

    /// Puts `provider` under `id`, as though it had been configured and built.
    ///
    /// For tests that drive turns through [`Self::run_turn`] against a
    /// scripted provider, here and in the frontends. Config is settled first:
    /// a host's first turn reloads the provider list, and that would drop a
    /// provider put in before it.
    #[cfg(any(test, feature = "testing"))]
    pub async fn use_provider(&self, id: &str, provider: Arc<dyn Provider>) {
        self.refresh_for_turn().await;
        self.built().providers.insert(id.to_string(), provider);
    }

    /// The provider configured under `id`, built the first time it is used
    /// rather than now.
    ///
    /// For what a reload wires in and a turn may never call: the embedding and
    /// reranking backends behind `search_code`. Building one reads its API key,
    /// a reload is what a window waits on before it can draw, and a keychain
    /// that has not been told to trust this build answers that read with a
    /// dialog. [`Self::provider`] is the right call from anything a person is
    /// already waiting on; this is for everything else.
    ///
    /// `None` when nothing is configured under `id`, the one thing that can be
    /// known without the key.
    pub(super) async fn deferred_provider(&self, id: &str) -> Option<Arc<dyn Provider>> {
        let config = self.provider_config(id).await?;
        Some(Arc::new(DeferredProvider {
            config,
            built: tokio::sync::OnceCell::new(),
        }))
    }

    /// Forgets every provider built so far, so the next call builds afresh.
    ///
    /// Called wherever what they were built from can change: the provider
    /// list, and any provider's key.
    pub(super) fn forget_providers(&self) {
        let mut built = self.built();
        built.generation += 1;
        built.providers.clear();
    }

    pub(super) fn built(&self) -> std::sync::MutexGuard<'_, BuiltProviders> {
        lock_built(&self.built)
    }

    /// The cache [`Self::provider`] keeps, for something that resolves
    /// providers on the host's behalf after the call that made it has
    /// returned: a delegation that names its own model.
    pub(super) fn built_cache(&self) -> Arc<std::sync::Mutex<BuiltProviders>> {
        self.built.clone()
    }

    /// What [`Self::provider`] builds, from a config and the key it resolved.
    pub(super) fn build_provider(config: ProviderConfig, key: Option<String>) -> Arc<dyn Provider> {
        match config.kind {
            ProviderKind::Ollama => Arc::new(
                OllamaProvider::new(config.base_url)
                    .with_id(config.id)
                    .with_context_limit(config.context_length)
                    .with_api_key(key)
                    .with_models(
                        config
                            .models
                            .iter()
                            .map(|m| taurus_provider::ModelInfo {
                                id: m.id.clone(),
                                display_name: m
                                    .display_name
                                    .clone()
                                    .unwrap_or_else(|| m.id.clone()),
                                context_length: None,
                            })
                            .collect(),
                    ),
            ),
            ProviderKind::OpenAiCompatible => {
                let defaults = OpenAiCapabilities::default();
                Arc::new(
                    OpenAiProvider::new(
                        config.id.clone(),
                        config.base_url.clone(),
                        key,
                        OpenAiCapabilities {
                            native_tools: config.native_tools.unwrap_or(defaults.native_tools),
                            vision: config.vision.unwrap_or(defaults.vision),
                            context_length: config
                                .context_length
                                .unwrap_or(defaults.context_length),
                        },
                    )
                    .with_api_prefix(config.api_prefix.clone())
                    .with_api_key_header(config.api_key_header.clone())
                    .with_api(match config.wire_api.unwrap_or_default() {
                        WireApi::ChatCompletions => OpenAiApi::ChatCompletions,
                        WireApi::Responses => OpenAiApi::Responses,
                    })
                    .with_reasoning_effort(config.reasoning_effort.as_deref())
                    .with_prompt_cache_key(
                        config.prompt_cache_key.unwrap_or_else(|| {
                            taurus_provider_openai::caches_by_key(&config.base_url)
                        }),
                    )
                    .with_models(
                        config
                            .models
                            .iter()
                            .map(|m| ModelSpec {
                                id: m.id.clone(),
                                display_name: m.display_name.clone(),
                                context_length: m.context_length,
                                native_tools: m.native_tools,
                                vision: m.vision,
                            })
                            .collect(),
                    ),
                )
            }

            // Neither of the next two takes `native_tools`: both back model
            // families that call tools natively, and a prompted fallback there
            // would be a worse implementation of something that works. Both
            // take `context_length` only as a fallback — each can ask its own
            // backend, and a configured value that disagrees with the model is
            // how a conversation compacts at the wrong moment.
            ProviderKind::Anthropic => Arc::new(
                AnthropicProvider::new(config.id.clone(), config.base_url.clone(), key)
                    // Both of these were read from config and handed only to the
                    // OpenAI adapter, which made this API unusable through a
                    // gateway: the subscription key had nowhere to ride but
                    // `x-api-key`, and the path was forced to `/v1` whatever the
                    // route was published under. The fields always parsed, so
                    // setting them was silently ignored rather than refused.
                    .with_api_prefix(config.api_prefix.clone())
                    .with_api_key_header(config.api_key_header.clone())
                    .with_thinking(
                        config
                            .thinking
                            .as_deref()
                            .map(AnthropicThinking::parse)
                            .unwrap_or_default(),
                    )
                    .with_cache_ttl(match config.cache_ttl.unwrap_or_default() {
                        PromptCacheTtl::FiveMinutes => AnthropicCacheTtl::FiveMinutes,
                        PromptCacheTtl::OneHour => AnthropicCacheTtl::OneHour,
                    })
                    .with_fallback_capabilities(AnthropicCapabilities {
                        vision: AnthropicCapabilities::default().vision,
                        context_length: config
                            .context_length
                            .unwrap_or(AnthropicCapabilities::default().context_length),
                    })
                    .with_models(config.models.iter().map(|m| m.id.clone()).collect()),
            ),

            ProviderKind::Gemini => Arc::new(
                GeminiProvider::new(config.id.clone(), config.base_url.clone(), key)
                    .with_fallback_capabilities(GeminiCapabilities {
                        vision: GeminiCapabilities::default().vision,
                        context_length: config
                            .context_length
                            .unwrap_or(GeminiCapabilities::default().context_length),
                    })
                    .with_models(config.models.iter().map(|m| m.id.clone()).collect()),
            ),
        }
    }

    pub async fn providers(&self) -> Vec<ProviderConfig> {
        self.providers.read().await.clone()
    }

    /// The global provider layer alone, as an editor must see it.
    ///
    /// [`Self::providers`] returns the effective list with this workspace's
    /// overrides already applied. Editing that and saving it would write every
    /// inherited and overridden value into the global file, so a setting made
    /// for one project would silently follow the user into all the others.
    pub async fn global_providers(&self) -> Vec<ProviderConfig> {
        off_runtime_or_default(|| config::load_providers(None).0).await
    }

    pub async fn provider_config(&self, id: &str) -> Option<ProviderConfig> {
        self.providers
            .read()
            .await
            .iter()
            .find(|p| p.id == id)
            .cloned()
    }

    /// Persists an edited provider list to the global layer.
    ///
    /// The effective list is then re-resolved rather than assumed to equal what
    /// was passed in: if this workspace overrides one of these providers, the
    /// override still wins, and the UI must show what will actually be used.
    ///
    /// A refused write is returned and changes nothing in memory, so the list
    /// in use stays the one on disk.
    ///
    /// Applied through the same local reload a hand edit gets. Swapping the
    /// list alone left everything resolved *from* it stale until the next
    /// reload: a sub-agent's `provider:`, `search_code`'s embedding provider,
    /// and the Providers, Routes and Agents problems. A provider deleted here
    /// went on being called by the agents that named it, and the route that
    /// named it showed no problem. The reload records the fingerprint too, so
    /// the next turn doesn't read this write again.
    pub async fn set_providers(&self, providers: Vec<ProviderConfig>) -> Result<(), String> {
        config::save_providers(&providers)?;
        self.reload_local().await;
        // Unconditionally, as before: `reload_local` forgets only when the
        // effective list moved, and a workspace override can leave it equal
        // while the global entry underneath it changed.
        self.forget_providers();
        Ok(())
    }

    /// Stores a provider's API key in the OS credential store.
    ///
    /// Takes the id rather than a whole config because the secret is not part
    /// of the config: `providers.json` is written on every settings save, and a
    /// key that travelled with it would eventually be written into it.
    pub async fn set_provider_key(&self, provider_id: &str, key: &str) -> Result<(), String> {
        if !self
            .providers
            .read()
            .await
            .iter()
            .any(|p| p.id == provider_id)
        {
            return Err(format!("no provider configured with id '{provider_id}'"));
        }
        let (id, key) = (provider_id.to_string(), key.to_string());
        off_runtime("saving the key", move || secrets::store(&id, &key)).await?;
        // The provider built with the old key would go on sending it.
        self.forget_providers();
        Ok(())
    }

    pub async fn clear_provider_key(&self, provider_id: &str) -> Result<(), String> {
        let id = provider_id.to_string();
        off_runtime("removing the key", move || secrets::clear(&id)).await?;
        self.forget_providers();
        Ok(())
    }

    /// Where each configured provider's key is coming from.
    ///
    /// Returned for the whole list at once because that is how the settings
    /// screen draws it, and asking per provider would mean one credential-store
    /// round trip per row.
    pub async fn key_statuses(&self) -> Vec<(String, secrets::KeyStatus)> {
        let providers = self.providers.read().await.clone();
        let statuses = |providers: &[ProviderConfig]| -> Vec<(String, secrets::KeyStatus)> {
            providers
                .iter()
                .map(|p| (p.id.clone(), p.key_status()))
                .collect()
        };
        // On a blocking thread: each status is a read of the OS keychain, which
        // with a locked keychain waits on its dialog.
        let asked = providers.clone();
        tokio::task::spawn_blocking(move || statuses(&asked))
            .await
            .unwrap_or_else(|_| statuses(&providers))
    }

    /// Whether this machine can store keys at all, so a frontend can offer the
    /// field or explain its absence instead of failing on save.
    pub fn keychain_available() -> bool {
        secrets::available()
    }

    /// Refuses a provider somebody named that isn't configured.
    ///
    /// [`Self::resolve_model`] falls back past an unknown id on purpose: the
    /// app reopens conversations whose backend has since been removed, and
    /// those should open on what is configured now. A provider a person typed
    /// is different. Swapped silently for the first one configured, a typo in
    /// `-p` sent the work, and its bill, to a backend nobody chose.
    pub async fn require_provider(&self, id: Option<&str>) -> Result<(), String> {
        let Some(id) = id else { return Ok(()) };
        let providers = self.providers().await;
        if providers.iter().any(|p| p.id == id) {
            return Ok(());
        }
        let known: Vec<&str> = providers.iter().map(|p| p.id.as_str()).collect();
        Err(if known.is_empty() {
            format!("provider '{id}' isn't configured, and no providers are")
        } else {
            format!(
                "provider '{id}' isn't configured. Configured: {}",
                known.join(", ")
            )
        })
    }

    /// The window a turn on `model` from `provider_id` would work in: the
    /// model's own, held to the context limit in Settings.
    ///
    /// `None` when the backend can't be reached to say. Asking means building
    /// the provider, which reads its key, and on Ollama one request to the
    /// server, so it's for a question somebody asked rather than a refresh.
    pub async fn working_window(&self, provider_id: &str, model: &str) -> Option<u32> {
        let provider = self.provider(provider_id).await.ok()?;
        let caps = provider.capabilities(model).await.ok()?;
        let limit = self.settings.read().await.context_limit;
        Some(taurus_core::working_window(
            caps.context_length,
            (limit > 0).then_some(limit),
        ))
    }

    /// Picks a provider and model, preferring the caller's choice, then what
    /// was used last, then whatever the backend offers first.
    pub async fn resolve_model(
        &self,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> Result<(String, String), String> {
        let providers = self.providers().await;
        let settings = self.settings().await;

        let chosen = provider_id
            .map(str::to_string)
            .or(settings.last_provider)
            .filter(|id| providers.iter().any(|p| &p.id == id))
            .or_else(|| providers.first().map(|p| p.id.clone()))
            .ok_or_else(|| "no providers are configured".to_string())?;

        if let Some(model) = model {
            return Ok((chosen, model.to_string()));
        }

        let configured = providers
            .iter()
            .find(|p| p.id == chosen)
            .and_then(|p| p.default_model.clone())
            .filter(|m| !m.trim().is_empty());

        let provider = self.provider(&chosen).await?;
        let available = match provider.models().await {
            Ok(available) => available,
            // A listing is not something every backend has. An Azure APIM
            // route often exposes the chat endpoint and nothing else, and that
            // is no reason to be unusable when the config already says which
            // model to talk to.
            Err(e) => {
                let Some(default) = configured else {
                    return Err(format!(
                        "could not list models from '{chosen}': {e}. If this backend has no \
                         model listing, give it a `default_model` in providers.json or name \
                         one with --model."
                    ));
                };
                return Ok((chosen, default));
            }
        };

        let preferred = settings
            .last_model
            .filter(|m| available.iter().any(|a| &a.id == m))
            // Ahead of "whatever came first" but behind the model this
            // workspace was last worked in, which is a decision the user made
            // more recently than the config file.
            .or(configured)
            .or_else(|| available.first().map(|m| m.id.clone()))
            .ok_or_else(|| format!("provider '{chosen}' has no models available"))?;

        Ok((chosen, preferred))
    }
}

/// A provider that reads its key and builds itself on first use.
///
/// Kept apart from [`Host::provider`]'s cache rather than filling it, because
/// nothing here holds the host. The cost is one extra key read per reload for
/// a backend that both a turn and `search_code` use — once, off the runtime,
/// at a moment somebody asked for something — against a reload that reads no
/// key at all. See [`Host::deferred_provider`].
struct DeferredProvider {
    config: ProviderConfig,
    built: tokio::sync::OnceCell<Arc<dyn Provider>>,
}

impl DeferredProvider {
    async fn get(&self) -> taurus_provider::Result<&Arc<dyn Provider>> {
        self.built
            .get_or_try_init(|| async {
                // Off the runtime, as `Host::provider` does it: with a keychain
                // dialog open this blocks for as long as it stays open.
                let lookup = self.config.clone();
                let key = tokio::task::spawn_blocking(move || lookup.api_key())
                    .await
                    .map_err(|e| {
                        taurus_provider::ProviderError::Protocol(format!(
                            "reading the API key for '{}' failed: {e}",
                            self.config.id
                        ))
                    })?;
                Ok(Host::build_provider(self.config.clone(), key))
            })
            .await
    }
}

#[async_trait::async_trait]
impl Provider for DeferredProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn models(&self) -> taurus_provider::Result<Vec<taurus_provider::ModelInfo>> {
        self.get().await?.models().await
    }

    async fn capabilities(
        &self,
        model: &str,
    ) -> taurus_provider::Result<taurus_provider::Capabilities> {
        self.get().await?.capabilities(model).await
    }

    async fn stream(
        &self,
        request: taurus_provider::ChatRequest,
        tx: tokio::sync::mpsc::Sender<taurus_provider::StreamEvent>,
        cancel: CancellationToken,
    ) -> taurus_provider::Result<taurus_provider::StopReason> {
        self.get().await?.stream(request, tx, cancel).await
    }

    async fn embed(
        &self,
        model: &str,
        inputs: &[String],
    ) -> taurus_provider::Result<Vec<Vec<f32>>> {
        self.get().await?.embed(model, inputs).await
    }

    async fn rerank(
        &self,
        model: &str,
        query: &str,
        documents: &[String],
    ) -> taurus_provider::Result<Vec<taurus_provider::RerankScore>> {
        self.get().await?.rerank(model, query, documents).await
    }
}

fn lock_built(
    built: &std::sync::Mutex<BuiltProviders>,
) -> std::sync::MutexGuard<'_, BuiltProviders> {
    // A panic while this was held leaves a map, not a broken invariant.
    built
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The provider `config` describes, from `built` when it's there and built
/// and kept there when not. [`Host::provider`]'s work, shared with what
/// resolves a delegation's model so both reuse one connection and one
/// keychain read per provider.
///
/// `generation` is the cache's as the caller found it: a provider built from
/// a config a reload has replaced since must not outlive it.
pub(super) async fn build_and_keep(
    built: &std::sync::Mutex<BuiltProviders>,
    generation: u64,
    config: ProviderConfig,
) -> Result<Arc<dyn Provider>, String> {
    let id = config.id.clone();
    if let Some(provider) = lock_built(built).providers.get(&id) {
        return Ok(provider.clone());
    }
    // The keychain read itself, and so off the runtime: it blocks for as
    // long as the OS takes to answer, which with a locked keychain is as
    // long as its dialog stays open.
    let lookup = config.clone();
    let key = tokio::task::spawn_blocking(move || lookup.api_key())
        .await
        .map_err(|e| format!("reading the API key for '{id}' failed: {e}"))?;
    let provider = Host::build_provider(config, key);
    let mut held = lock_built(built);
    if held.generation == generation {
        held.providers.insert(id, provider.clone());
    }
    Ok(provider)
}

/// The cache's generation now. See [`build_and_keep`].
pub(super) fn generation_of(built: &std::sync::Mutex<BuiltProviders>) -> u64 {
    lock_built(built).generation
}
