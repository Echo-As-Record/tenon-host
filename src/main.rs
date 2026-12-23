use std::{env, process::ExitCode};
use tenon_host::{deployment::Root, management};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if args == ["--version"] {
        println!("tenon {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let ["--root", dir, cmd @ ..] = args.as_slice() else {
        return usage();
    };
    if cmd.is_empty() {
        return usage();
    }
    let result = match Root::open(dir) {
        Ok(root) => management::execute(root, cmd).await,
        Err(e) => Err(e),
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
    eprintln!("usage: tenon --version | tenon --root DIR COMMAND");
    ExitCode::from(2)
}
