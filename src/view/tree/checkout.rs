use super::Workspace;
use crate::view::pr_meta::PrWorktreeMeta;

/// Identity for checkout-specific reads. A PR's display branch need not be a local ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checkout {
    Branch(String),
    Detached(PrWorktreeMeta),
}

impl Workspace {
    pub fn checkout(&self) -> Option<Checkout> {
        let branch = self.branch.clone()?;
        if self.detached {
            Some(Checkout::Detached(PrWorktreeMeta {
                pr: self.pr_number?,
                head_ref_name: branch,
                is_cross_repository: self.pr_cross_repo,
            }))
        } else {
            Some(Checkout::Branch(branch))
        }
    }
}
