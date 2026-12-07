//! Native complete-line follow reuses the domain framer and provider context.
use super::super::source::{LineEvents, NativeContext, normalize_line};
use super::*;

#[derive(Debug)]
pub struct NativeStream {
    file: File,
    framer: PhysicalFramer,
    context: NativeContext,
}
impl NativeStream {
    pub fn new(file: File, from: u64, format: NativeFormat, path: &str) -> Self {
        Self {
            file,
            framer: PhysicalFramer::new(from),
            context: NativeContext::new(format, &format.session_id_from_path(path)),
        }
    }
    pub fn advance(&mut self, deadline: Option<Instant>) -> Result<Vec<LineEvents>, SourceError> {
        let end = file::length(&self.file)?;
        let start = self.framer.read_end_byte();
        let mut lines = Vec::new();
        if end > start {
            file::read_chunks(&self.file, start, end, deadline, |bytes| {
                self.framer.push(bytes, deadline, |line| {
                    lines.push(normalize_line(line, &mut self.context)?);
                    Ok(())
                })
            })?;
        }
        Ok(lines)
    }
}
