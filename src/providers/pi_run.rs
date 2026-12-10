//! The provider of a pi 1.6 run, as pi's main.js buildSessionOptions and model-resolver.js
//! resolveCliModel and findInitialModel choose it.

/// What a pi 1.6 run uses as its provider.
#[derive(Debug, PartialEq, Eq)]
pub enum PiProvider {
    /// The provider that the `provider/` prefix of `--model`, or the settings' default, names.
    Named(String),
    /// pi searches its model list and its logins for the provider: for a `--model` with no
    /// `provider/` prefix, a model scope (`enabledModels`), or settings that do not name both a
    /// default provider and a default model.
    Searched,
}

/// The provider of a pi run for `model`.
///
/// Pi matches a model's prefix against the providers it knows, whose names may hold a `/`; this
/// rule takes the text before the first `/`.
pub fn pi_provider(
    model: Option<&str>,
    settings: impl FnOnce() -> Option<serde_json::Value>,
) -> Option<PiProvider> {
    if let Some(model) = model {
        let named = model.split_once('/').map(|(provider, _)| provider);
        return Some(named.map_or(PiProvider::Searched, |provider| {
            PiProvider::Named(provider.to_owned())
        }));
    }

    let settings = settings()?;
    let scoped = settings["enabledModels"]
        .as_array()
        .is_some_and(|patterns| !patterns.is_empty());

    match (
        settings["defaultProvider"].as_str(),
        settings["defaultModel"].as_str(),
    ) {
        (Some(provider), Some(_)) if !scoped => Some(PiProvider::Named(provider.to_owned())),
        _ => Some(PiProvider::Searched),
    }
}
