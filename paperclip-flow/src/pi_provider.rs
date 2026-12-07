// The provider of a pi 1.6 run, as pi's main.js buildSessionOptions and model-resolver.js
// resolveCliModel and findInitialModel choose it. swarm's launch and paperclip-flow's login copy
// both include this one rule.

/// What a pi 1.6 run uses as its provider.
#[derive(Debug, PartialEq, Eq)]
pub enum PiProvider {
    /// The provider that `--provider`, the `provider/` prefix of `--model`, or the settings'
    /// default names.
    Named(String),
    /// pi searches its model list and its logins for the provider: for a `--model` with no
    /// `provider/` prefix, a model scope (`--models`, else the settings' `enabledModels`), or
    /// settings that do not name both a default provider and a default model.
    Searched,
}

/// The provider of a pi run with these `--provider`, `--model` and `--models` values. `settings`
/// gives pi's settings, which only a run with no `--model` reads. pi matches a model's prefix
/// against the providers that it knows, whose names may hold a `/`; this rule takes the text
/// before the first `/`.
pub fn pi_provider<E>(
    provider: Option<&str>,
    model: Option<&str>,
    models: Option<&str>,
    settings: impl FnOnce() -> Result<serde_json::Value, E>,
) -> Result<PiProvider, E> {
    if let Some(model) = model {
        let named = provider.or_else(|| model.split_once('/').map(|(provider, _)| provider));
        return Ok(named.map_or(PiProvider::Searched, |provider| {
            PiProvider::Named(provider.to_owned())
        }));
    }

    let settings = settings()?;
    let scoped = match models {
        Some(models) => models.split(',').any(|pattern| !pattern.trim().is_empty()),
        None => settings["enabledModels"]
            .as_array()
            .is_some_and(|patterns| !patterns.is_empty()),
    };
    match (
        settings["defaultProvider"].as_str(),
        settings["defaultModel"].as_str(),
    ) {
        (Some(provider), Some(_)) if !scoped => Ok(PiProvider::Named(provider.to_owned())),
        _ => Ok(PiProvider::Searched),
    }
}
