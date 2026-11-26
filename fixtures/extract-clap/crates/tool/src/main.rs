fn main() {
    if let Err(e) = tool::cli::run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
