use super::Workspace;
use crate::view::pr_meta::PrWorktreeMeta;

/// Identity for checkout-specific reads. A PR's display branch need not be a local ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checkout {
    Branch(String),
    Pr(PrWorktreeMeta),
}

impl Workspace {
    pub fn checkout(&self) -> Option<Checkout> {
        if let Some(meta) = &self.pr_meta {
            Some(Checkout::Pr(meta.clone()))
        } else if self.detached {
            None
        } else {
            self.branch.clone().map(Checkout::Branch)
        }
    }
}
