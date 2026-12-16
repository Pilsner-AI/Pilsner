use crate::output::Output;
use std::fmt::Arguments;

#[derive(Clone, Copy)]
pub(super) struct Reporter(pub Output, pub bool);

impl Reporter {
    pub fn progress(self, message: Arguments<'_>) {
        if matches!(self.0, Output::Table) && !self.1 {
            eprintln!("{message}");
        }
    }
}
