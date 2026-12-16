use super::Workspace;
use crate::view::pr_meta::PrWorktreeMeta;

/// Identity for checkout-specific reads. A PR's display branch need not be a local ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checkout {
    Branch(String),
    ReviewBranch { branch: String, repo: String },
    Pr(PrWorktreeMeta),
}

impl Checkout {
    pub(in crate::view) fn branch(branch: &str, meta: Option<&PrWorktreeMeta>) -> Self {
        match meta {
            Some(meta) if meta.local_branch() == Some(branch) => Self::ReviewBranch {
                branch: branch.into(),
                repo: meta.repo.clone(),
            },
            _ => Self::Branch(branch.into()),
        }
    }

    pub(in crate::view) fn bound_repo(&self) -> Option<&str> {
        match self {
            Self::Branch(_) => None,
            Self::ReviewBranch { repo, .. } => Some(repo),
            Self::Pr(meta) => Some(&meta.repo),
        }
    }
}

impl Workspace {
    pub fn checkout(&self) -> Option<Checkout> {
        if self.detached {
            self.pr_meta.clone().map(Checkout::Pr)
        } else {
            self.branch
                .as_deref()
                .map(|branch| Checkout::branch(branch, self.pr_meta.as_ref()))
        }
    }
}
