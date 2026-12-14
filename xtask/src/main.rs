//! Generate files with `cargo xtask gen`. Run `cargo xtask check` to verify them and check workspace files.
//! Use `cargo xtask guard` for the workspace checks alone.

mod d2gs;
mod expr;
mod guard;
mod out;
mod schema;

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().expect("workspace root").to_path_buf();
    let check = match mode.as_str() {
        "gen" => false,
        "check" => true,
        "guard" => {
            return match guard::check(&root) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        _ => {
            eprintln!("usage: cargo xtask gen|check|guard");
            return ExitCode::from(2);
        }
    };
    let mut out = out::Outputs::new(root.clone(), check);
    if let Err(e) = d2gs::generate(&root, &mut out).and_then(|()| schema::generate(&root, &mut out)) {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    let code = out.finish();
    if check {
        if let Err(e) = guard::check(&root) {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    }
    code
}
