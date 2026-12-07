//! The CI places of the m15 guard: the files whose change holds a run's push for the owner.

/// The CI places of the m15 guard: what a CI service that builds a pushed branch reads from the
/// repo root. A folder matches with any path in it, with its own path (a link or a submodule
/// there), and with a folder that holds it, such as `.github`; a file matches by its whole
/// path. Both compare without case. GitHub's CODEOWNERS and issue templates are no CI.
const CI_FOLDERS: [&str; 10] = [
    ".github/workflows",
    ".github/actions",
    ".gitea/workflows",
    ".forgejo/workflows",
    ".gitlab",
    ".circleci",
    ".buildkite",
    ".azure-pipelines",
    ".woodpecker",
    ".semaphore",
];
const CI_FILES: [&str; 15] = [
    ".gitlab-ci.yml",
    "bitbucket-pipelines.yml",
    "azure-pipelines.yml",
    "jenkinsfile",
    ".drone.yml",
    ".travis.yml",
    "appveyor.yml",
    ".appveyor.yml",
    ".cirrus.yml",
    ".cirrus.star",
    ".woodpecker.yml",
    ".woodpecker.yaml",
    "buildkite.yml",
    "buildkite.yaml",
    "cloudbuild.yaml",
];

/// Whether a run's change to `path` changes what CI runs (owner decision m15).
pub(crate) fn is_ci_file(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let path = path.trim_end_matches('/');
    CI_FILES.contains(&path)
        || CI_FOLDERS.iter().any(|folder| {
            let inside = |outer: &str, inner: &str| {
                inner
                    .strip_prefix(outer)
                    .is_some_and(|rest| rest.starts_with('/'))
            };
            path == *folder || inside(folder, path) || inside(path, folder)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ci_places_match_where_a_ci_service_reads_them() {
        for (path, ci) in [
            (".github/workflows/ci.yml", true),
            (".GitHub/Workflows/ci.yml", true),
            // A link or a submodule in the place of a CI folder, or of a folder that holds one.
            (".github", true),
            (".github/workflows", true),
            (".github/actions", true),
            (".circleci", true),
            (".gitlab/ci/build.yml", true),
            (".gitlab-ci.yml", true),
            ("bitbucket-pipelines.yml", true),
            ("azure-pipelines.yml", true),
            (".azure-pipelines/build.yml", true),
            ("Jenkinsfile", true),
            (".drone.yml", true),
            (".travis.yml", true),
            ("appveyor.yml", true),
            (".cirrus.yml", true),
            (".woodpecker/build.yml", true),
            (".woodpecker.yml", true),
            (".gitea/workflows/ci.yml", true),
            (".github/CODEOWNERS", false),
            (".github/ISSUE_TEMPLATE/bug.md", false),
            ("docs/.travis.yml", false),
            ("src/Jenkinsfile", false),
            (".githubx/workflows/ci.yml", false),
            ("scripts/test.sh", false),
        ] {
            assert_eq!(is_ci_file(path), ci, "{path}");
        }
    }
}
