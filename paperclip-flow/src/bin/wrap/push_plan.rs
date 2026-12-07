//! The fixed push's plan: the publish profile, the push's start environment, and the GitHub
//! login that the push and gh use, outside the box.

use super::*;

/// The fixed push: `sandbox-exec` with the publish profile, in the trusted clone.
pub(crate) struct Push {
    /// The trusted clone, where the bundle is fetched and the push runs.
    pub(crate) work: PathBuf,
    pub(crate) sandbox: Vec<OsString>,
    /// The push's whole start environment. It holds no token and no proxy login.
    pub(crate) env: Vec<(OsString, OsString)>,
    /// The push's own temp folder, which the agent profile does not reach.
    pub(crate) tmp: PathBuf,
    /// The name of a proxy setting that holds a user or password, which refuses the push.
    pub(crate) proxy_login: Option<String>,
    /// The publish names, from which the token is read.
    publish_env: PublishEnv,
}

impl Push {
    /// The GitHub token for a push to `url`, read once for the access check and the push: a
    /// GH_TOKEN or GITHUB_TOKEN that is not empty, else the one that `gh auth token` prints, read
    /// outside the box. None for a remote that is not on github.com, and none for a token with a
    /// character that no GitHub token has, which could break the login line that git reads.
    pub(crate) fn github_token(&self, url: &str, deadline: Instant) -> Option<String> {
        git::github_repo(url)?;
        let from_env = [GH_TOKEN, GITHUB_TOKEN].into_iter().find_map(|name| {
            let (_, token) = self.publish_env.iter().find(|(key, _)| key == name)?;
            token.to_str().filter(|token| !token.is_empty())
        });

        let token = match from_env {
            Some(token) => Some(token.to_owned()),
            None => git::gh_token(&gh_env(), deadline.min(Instant::now() + LOGIN_READ_TIMEOUT)),
        };
        token.filter(|token| {
            token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte))
        })
    }

    /// gh's environment for a call that reaches GitHub for this push: gh_env and the push's own
    /// proxy names. A proxy with a login refuses the push before any such call.
    pub(crate) fn gh_env(&self) -> Vec<(&'static str, OsString)> {
        let mut env = gh_env();
        env.extend(GH_NETWORK.iter().filter_map(|name| {
            let (_, value) = self.env.iter().find(|(key, _)| key == name)?;
            Some((*name, value.clone()))
        }));
        env
    }
}

/// Whether a proxy URL holds a user or password: `user:password@` before its host.
fn proxy_has_login(url: &OsStr) -> bool {
    let url = url.to_string_lossy();
    let rest = url.split_once("://").map_or(&*url, |(_, rest)| rest);
    rest.split('/')
        .next()
        .is_some_and(|host| host.contains('@'))
}

/// The fixed push in the trusted clone, under the publish profile with `tmp` as its temp folder:
/// for a run, and for an owner's later approval.
pub(crate) fn push_plan(
    places: &Places,
    paperclip: u16,
    publish_port: Option<u16>,
    publish_env: &PublishEnv,
    tmp: &Path,
) -> Push {
    let ssh_auth = places.ssh_auth.clone().unwrap_or_default();
    let push = publish_port
        .map(|port| format!("localhost:{port}"))
        .unwrap_or_default();

    let mut params = params(
        places,
        paperclip,
        vec![
            ("WORK", places.work.clone().into()),
            ("PUSH", push.into()),
            ("TMP", tmp.into()),
            ("SSH_AUTH", ssh_auth.into()),
        ],
    );

    // A read rule for each file that ssh reads, which differ per owner. The rules come before
    // publish.sb, so its denies still come last.
    let ssh_files = places.ssh_files.iter().enumerate();
    params.extend(define(
        ssh_files
            .clone()
            .map(|(index, file)| (format!("SSH_{index}"), file.clone().into()))
            .collect(),
    ));

    let mut profile = BASE_PROFILE.to_owned();
    for (index, _) in ssh_files {
        profile.push_str(&format!(
            "(allow file-read* (literal (param \"SSH_{index}\")))\n"
        ));
    }
    profile.push_str(PUBLISH_PART);

    // A proxy login would be readable in the push's start environment (KERN_PROCARGS2), so
    // it is not put there, and the push is refused.
    let is_proxy_login = |(name, url): &&(OsString, OsString)| {
        PROXIES.iter().any(|proxy| name == proxy) && proxy_has_login(url)
    };
    let proxy_login = publish_env
        .iter()
        .find(is_proxy_login)
        .map(|(name, _)| name.to_string_lossy().into_owned());

    let inherited = PUSH_INHERITED
        .iter()
        .filter_map(|name| Some((OsString::from(name), env::var_os(name)?)));
    let names = publish_env
        .iter()
        .filter(|pair| pair.0 != GH_TOKEN && pair.0 != GITHUB_TOKEN && !is_proxy_login(pair))
        .cloned();
    let env = inherited
        .chain([(TMPDIR.into(), tmp.into())])
        .chain(names)
        .collect();

    Push {
        work: places.work.clone(),
        sandbox: sandboxed(&profile, params),
        env,
        tmp: tmp.to_owned(),
        proxy_login,
        publish_env: publish_env.clone(),
    }
}
