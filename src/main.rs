use std::{env, path::Path, process::ExitCode};
use tenon_host::{deployment::Root, management};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if args == ["--version"] {
        println!("tenon {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let (dir, cmd) = match args.as_slice() {
        ["--root", dir, cmd @ ..] if !dir.is_empty() => (Path::new(dir), cmd),
        cmd => (Path::new("."), cmd),
    };
    let result = match cmd {
        ["help" | "-h" | "--help"] => management::help(None),
        [name, "-h" | "--help"] | ["help", name] => management::help(Some(name)),
        ["help", ..] => return usage(),
        ["init"] => management::init(dir),
        [] | ["init", ..] => return usage(),
        [name, ..] if name.starts_with('-') => return usage(),
        _ => match Root::open_initialized(dir) {
            Ok(root) => management::execute(root, cmd).await,
            Err(e) => Err(e),
        },
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tenon: {e}");
            ExitCode::FAILURE
        }
    }
}
fn usage() -> ExitCode {
    eprintln!("usage: tenon --version | tenon help [COMMAND] | tenon [--root DIR] COMMAND");
    ExitCode::from(2)
}
