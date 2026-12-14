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
        if self.detached {
            self.pr_meta.clone().map(Checkout::Pr)
        } else {
            self.branch.clone().map(Checkout::Branch)
        }
    }
}
