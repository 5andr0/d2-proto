//! Writing (or comparing) generated files.

use std::path::PathBuf;
use std::process::ExitCode;

pub struct Outputs {
    root: PathBuf,
    check: bool,
    changed: Vec<String>,
}

impl Outputs {
    pub fn new(root: PathBuf, check: bool) -> Self {
        Self { root, check, changed: Vec::new() }
    }

    /// Writes `text` to the workspace-relative `path` (LF line ends), or records a difference in check mode.
    pub fn write(&mut self, path: &str, text: &str) {
        let full = self.root.join(path);
        let old = std::fs::read_to_string(&full).ok().map(|s| s.replace("\r\n", "\n"));
        if old.as_deref() == Some(text) {
            return;
        }
        self.changed.push(path.to_string());
        if !self.check {
            if let Some(dir) = full.parent() {
                std::fs::create_dir_all(dir).expect("create output directory");
            }
            std::fs::write(&full, text).expect("write output");
        }
    }

    pub fn finish(self) -> ExitCode {
        if self.changed.is_empty() {
            return ExitCode::SUCCESS;
        }
        println!("{} {}", if self.check { "differs:" } else { "wrote:" }, self.changed.join(" "));
        if self.check { ExitCode::FAILURE } else { ExitCode::SUCCESS }
    }
}
