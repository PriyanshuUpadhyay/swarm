//! A physical Codex line is parsed once and projected with each reader's context.

pub(crate) use super::codex_context::ReaderContext;
pub(crate) use super::codex_facts::Fact;

pub(in crate::view::transcript) mod rows;

pub(crate) fn parse_fact<'a>(line: &'a [u8]) -> Fact<'a> {
    super::codex_facts::parse(line)
}
