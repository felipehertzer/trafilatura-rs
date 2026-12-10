//! The `trafilatura` command: see `trafilatura --help`.

fn main() {
    let argv: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let console = trafilatura::cli::Console::standard();
    std::process::exit(trafilatura::cli::run(&argv, &console));
}
